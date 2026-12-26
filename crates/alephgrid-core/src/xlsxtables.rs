//! How a Table looks, in an `.xlsx` file: the formats of its columns as cell styles, its colour
//! rules as conditional formatting over its records, and its totals as a row of formulas under
//! them. The record sheet (`xlsx.rs`) keeps the look as the workbook has it, so that a Table
//! imported again looks as it did.

use anyhow::Result;
use ironcalc::base::types::{Alignment, Color, HorizontalAlignment, Style, VerticalAlignment};
use std::collections::HashMap;

use crate::analysis::{DisplayFormat, DisplayKind};
use crate::sheets::column_name;
use crate::tablelook::{ColumnColorRule, ColumnCondition, TotalKind};
use crate::xlsx::{row_formula, TableRecord};
use crate::xlsxparts::{area_ref, argb, esc, number, write_colors};
use crate::{CellArea, Presentation, SheetColorRule, Workbook};

/// The number format code of a column's display format.
pub(crate) fn code_of(f: &DisplayFormat) -> Option<String> {
    let decimals = if f.decimals > 0 { format!(".{}", "0".repeat(f.decimals.min(15) as usize)) } else { String::new() };
    let whole = if f.plain { "0" } else { "#,##0" };
    Some(match f.kind {
        DisplayKind::General => return None,
        DisplayKind::Number => format!("{whole}{decimals}"),
        DisplayKind::Percent => format!("0{decimals}%"),
        DisplayKind::Currency => format!("\"{}\"{whole}{decimals}", f.symbol.as_deref().unwrap_or("$").replace('"', "")),
        DisplayKind::Date => "yyyy-mm-dd".into(),
        DisplayKind::Datetime => "yyyy-mm-dd hh:mm".into(),
    })
}

/// The style of the cells of a column, when it has one of its own.
pub(crate) fn style_of(p: &Presentation, column: &str, first: bool, plain: &Style) -> Option<Style> {
    let mut s = plain.clone();
    if let Some(code) = p.formats.get(column).and_then(code_of) { s.num_fmt = code; }
    if let Some(c) = p.styles.get(column) {
        (s.font.b, s.font.i, s.font.u, s.font.strike) = (c.b, c.i, c.u, c.s);
        if let Some(c) = &c.color { s.font.color = Color::Rgb(c.to_uppercase()); }
        if let Some(c) = &c.fill { s.fill.color = Color::Rgb(c.to_uppercase()); }
        let horizontal = match c.h.as_deref() { Some("left") => HorizontalAlignment::Left, Some("center") => HorizontalAlignment::Center, Some("right") => HorizontalAlignment::Right, _ => HorizontalAlignment::General };
        let vertical = match c.v.as_deref() { Some("top") => VerticalAlignment::Top, Some("center") => VerticalAlignment::Center, _ => VerticalAlignment::Bottom };
        if c.wrap || horizontal != HorizontalAlignment::General || vertical != VerticalAlignment::Bottom {
            s.alignment = Some(Alignment { horizontal, vertical, wrap_text: c.wrap });
        }
    }
    s.font.b |= first && p.bold_first;
    (s != *plain).then_some(s)
}

/// The formula of a total over the records in rows 2 to `last` of the file. Rows that a filter
/// hides do not count, as in the workbook.
pub(crate) fn total_formula(kind: TotalKind, column: u32, last: u64) -> String {
    let how = match kind { TotalKind::Average => 101, TotalKind::Count => 103, TotalKind::Max => 104, TotalKind::Min => 105, TotalKind::Sum => 109 };
    format!("=SUBTOTAL({how},{0}2:{0}{last})", column_name(column))
}

/// The colour rules of a Table as conditional formatting over its records.
pub(crate) fn write_rules(p: &Presentation, columns: &[String], dates: &[String], kept: u64, dxfs: &mut Vec<String>) -> String {
    let positions: HashMap<String, u32> = columns.iter().enumerate().map(|(i, c)| (c.to_lowercase(), i as u32)).collect();
    let mut out = String::new();
    // Of two rules here the later one counts; in the file the one of the lower number does.
    for (n, r) in p.colors.iter().rev().enumerate() {
        let Some(column) = positions.get(&r.column.to_lowercase()) else { continue };
        let area = CellArea { row: 1, column: *column, rows: kept.max(1) as u32, columns: 1 };
        // The file holds a date as a number, so the rule compares with one.
        let dated = dates.iter().any(|d| d.eq_ignore_ascii_case(&r.column));
        let as_number = |t: &str| crate::xlsx::serial_of(t.trim()).map_or_else(|| t.to_string(), |n| n.to_string());
        let r = &if dated && r.condition != ColumnCondition::Contains { ColumnColorRule { value: as_number(&r.value), and: r.and.as_deref().map(as_number), ..r.clone() } } else { r.clone() };
        let mut xml = rule_xml(r, area, &positions, n + 1, dxfs);
        if dated && r.condition == ColumnCondition::Contains {
            // Words are looked for in the date as it is written.
            let first = format!("{}2", column_name(*column));
            xml = xml.replace(&format!(r#"type="containsText" operator="containsText" text="{}""#, esc(&r.value)), r#"type="expression""#)
                .replace(&format!(",{first})))"), &format!(",TEXT({first},\"yyyy-mm-dd hh:mm:ss\"))))"));
        }
        out += &xml;
    }
    out
}

fn rule_xml(r: &ColumnColorRule, area: CellArea, positions: &HashMap<String, u32>, priority: usize, dxfs: &mut Vec<String>) -> String {
    use ColumnCondition::*;
    let at = area_ref(&area);
    let simple = match r.condition { Greater => "greater", Less => "less", Equal => "equal", Contains => "contains", Empty => "empty", NotEmpty => "not_empty", Scale => "scale", Bar => "bar", _ => "" };
    if !simple.is_empty() {
        let same = SheetColorRule { area, condition: simple.into(), value: r.value.clone(), color: r.color.clone(), scale: r.scale.clone(), bar: r.bar.clone() };
        return write_colors(&[same], dxfs).replacen(r#"priority="1""#, &format!(r#"priority="{priority}""#), 1);
    }
    let value = |t: &str| number(Some(t)).map_or_else(|| esc(&format!("\"{}\"", t.replace('"', "\"\""))), |n| n.to_string());
    let (kind, formula) = match r.condition {
        Between => (r#"type="cellIs" operator="between""#.to_string(), format!("<formula>{}</formula><formula>{}</formula>", value(&r.value), value(r.and.as_deref().unwrap_or("")))),
        Duplicate => (r#"type="duplicateValues""#.into(), String::new()),
        Unique => (r#"type="uniqueValues""#.into(), String::new()),
        Top | Bottom => {
            let percent = r.value.trim().ends_with('%');
            let count = r.value.trim().trim_end_matches('%').trim().parse::<f64>().unwrap_or(10.0).clamp(1.0, if percent { 100.0 } else { 1000.0 }) as u32;
            (format!(r#"type="top10"{}{} rank="{count}""#, if percent { r#" percent="1""# } else { "" }, if r.condition == Bottom { r#" bottom="1""# } else { "" }), String::new())
        }
        AboveAverage => (r#"type="aboveAverage""#.into(), String::new()),
        BelowAverage => (r#"type="aboveAverage" aboveAverage="0""#.into(), String::new()),
        // Read for the first record; the program moves it down for the others.
        Formula => match row_formula(&r.value, positions, 2) {
            Some(f) => (r#"type="expression""#.into(), format!("<formula>{}</formula>", esc(f.trim_start_matches('=')))),
            None => return String::new(),
        },
        _ => return String::new(),
    };
    dxfs.push(format!(r#"<dxf><fill><patternFill patternType="solid"><fgColor rgb="{0}"/><bgColor rgb="{0}"/></patternFill></fill></dxf>"#, argb(&r.color)));
    format!(r#"<conditionalFormatting sqref="{at}"><cfRule {kind} dxfId="@{}" priority="{priority}">{formula}</cfRule></conditionalFormatting>"#, dxfs.len() - 1)
}

/// The rules that no formula of the file can say.
pub(crate) fn left_out(p: &Presentation, columns: &[String]) -> usize {
    let positions: HashMap<String, u32> = columns.iter().enumerate().map(|(i, c)| (c.to_lowercase(), i as u32)).collect();
    p.colors.iter().filter(|r| r.condition == ColumnCondition::Formula && row_formula(&r.value, &positions, 2).is_none()).count()
}

impl Workbook {
    /// Take the row of totals off a sheet that becomes a Table again.
    pub(crate) fn drop_totals_row(&mut self, sheet: u32) -> Result<()> {
        let info = self.sheets().info(sheet)?;
        let Some(last) = info.rows.checked_sub(1) else { return Ok(()) };
        let totals = {
            let s = self.sheets();
            (0..info.columns).any(|c| s.typed(sheet, last, c).is_ok_and(|t| t.to_uppercase().starts_with("=SUBTOTAL(")))
        };
        if totals { self.with_sheets(|s| s.delete_rows(sheet, last, 1))?; }
        Ok(())
    }

    /// Give a Table made from a record the look it had.
    pub(crate) fn restore_look(&mut self, table: &str, r: &TableRecord) -> Result<()> {
        if let Some(look) = &r.look {
            self.save_presentation(table, look.clone())?;
        }
        Ok(())
    }
}
