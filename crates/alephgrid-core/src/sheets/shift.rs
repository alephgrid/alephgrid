//! Insert and delete cells in the sheet engine (see `crate::cellshift`): the block of cells is
//! read, cleared and written where it goes, and every formula and name that refers to it is
//! rewritten, reference by reference, with the rest of its text as it was typed.

use anyhow::{anyhow, bail, Result};
use ironcalc::base::expressions::lexer::util::get_tokens;
use ironcalc::base::expressions::token::TokenType;
use ironcalc::base::expressions::types::ParsedReference;
use ironcalc::base::types::{ArrayKind, Cell, Style};

use super::{column_name, CellArea, SheetInput, Sheets, MAX_BULK_CELLS, MAX_COLUMNS, MAX_ROWS};
use crate::cellshift::Block;

const GONE: &str = "#REF!";

/// Why a formula cannot follow: it fills a fixed block of cells.
const FIXED_ARRAY: &str = "is part of an array formula entered over a fixed block of cells; cells under it cannot be moved";

fn cell_text(row: u32, column: u32, absolute_row: bool, absolute_column: bool) -> String {
    let mark = |on: bool| if on { "$" } else { "" };
    format!("{}{}{}{}", mark(absolute_column), column_name(column), mark(absolute_row), row + 1)
}

/// `formula` (with its `=`), standing on sheet `home`, after `block` moved cells of `sheet`;
/// `None` when it reads none of them.
fn formula_after(formula: &str, home: &str, sheet: &str, block: &Block) -> Option<String> {
    let body = formula.strip_prefix('=')?;
    let chars: Vec<char> = body.chars().collect();
    let tokens = get_tokens(body);
    let here = |named: &Option<String>| named.as_deref().unwrap_or(home).to_lowercase() == sheet.to_lowercase();
    let mut out = String::from("=");
    let (mut copied, mut changed) = (0, false);
    for (i, t) in tokens.iter().enumerate() {
        let next = match &t.token {
            // `LOG10(` is a function, not column LOG.
            TokenType::Reference { sheet: named, row, column, absolute_row, absolute_column }
                if here(named) && !tokens.get(i + 1).is_some_and(|n| n.token == TokenType::LeftParenthesis) =>
            {
                let (r, c) = (*row as u32 - 1, *column as u32 - 1);
                match block.cell_after(r, c) {
                    Some(to) if to == (r, c) => continue,
                    Some((r, c)) => cell_text(r, c, *absolute_row, *absolute_column),
                    None => GONE.to_string(),
                }
            }
            TokenType::Range { sheet: named, left, right } if here(named) => match range_after(left, right, block) {
                Some(text) => text,
                None => continue,
            },
            _ => continue,
        };
        let (start, end) = ((t.start.max(0) as usize).min(chars.len()), (t.end.max(0) as usize).min(chars.len()));
        // What stands before the reference stays: spaces and the name of the sheet.
        let head = chars[start..end].iter().rposition(|c| *c == '!').map_or_else(|| chars[start..end].iter().take_while(|c| c.is_whitespace()).count(), |p| p + 1);
        let keep = if next == GONE { chars[start..end].iter().take_while(|c| c.is_whitespace()).count() } else { head };
        out.extend(&chars[copied..start + keep]);
        out.push_str(&next);
        copied = end;
        changed = true;
    }
    if !changed {
        return None;
    }
    out.extend(&chars[copied..]);
    Some(out)
}

/// A range as it reads afterwards; `None` when it stays as it is.
fn range_after(left: &ParsedReference, right: &ParsedReference, block: &Block) -> Option<String> {
    let at = |n: i32| n.max(1) as u32 - 1;
    let (r0, r1) = (at(left.row.min(right.row)), at(left.row.max(right.row)));
    let (c0, c1) = (at(left.column.min(right.column)), at(left.column.max(right.column)));
    // `A:C` and `2:5` name whole lines, which stay whole.
    let lines = r0 == 0 && r1 >= MAX_ROWS - 1 || c0 == 0 && c1 >= MAX_COLUMNS - 1;
    let was = CellArea { row: r0, column: c0, rows: r1 - r0 + 1, columns: c1 - c0 + 1 };
    if lines {
        return None;
    }
    let Some(to) = block.area_after(&was) else { return Some(GONE.to_string()) };
    if to == was {
        return None;
    }
    // Each corner keeps its dollar signs, also when the range was written backwards.
    let ends = |first: u32, n: u32, forwards: bool| if forwards { (first, first + n - 1) } else { (first + n - 1, first) };
    let (rows, columns) = (ends(to.row, to.rows, left.row <= right.row), ends(to.column, to.columns, left.column <= right.column));
    let corner = |p: &ParsedReference, row: u32, column: u32| cell_text(row, column, p.absolute_row, p.absolute_column);
    Some(format!("{}:{}", corner(left, rows.0, columns.0), corner(right, rows.1, columns.1)))
}

impl Sheets {
    /// Move the cells of `block` on sheet `index`, as one undo step. The caller has checked
    /// Tables and locks, and moves what is kept beside the cells.
    pub(crate) fn shift_cells(&mut self, index: u32, block: &Block) -> Result<()> {
        self.check_index(index)?;
        let (at, count, band) = (block.at(), block.count(), block.band());
        let max = if block.rows() { MAX_ROWS } else { MAX_COLUMNS };
        let place = |along: u32, across: u32| if block.rows() { (along, across) } else { (across, along) };
        let merges = self.layout(index)?.merged;
        if let Some(m) = merges.iter().find(|m| block.cuts(m) && block.area_after(m) == Some(**m)) {
            bail!("the merged cells {} reach beside the cells that would move: unmerge them first", crate::xlsxparts::area_ref(m));
        }

        // The last line of the band that holds something.
        let m = self.model()?;
        let ws = m.get_model().workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        let mut last: Option<u32> = None;
        for (row, column, cell) in ws.sheet_data.cells() {
            let (along, across) = block.axes(row as u32 - 1, column as u32 - 1);
            if along < at || across < band.0 || across >= band.1 {
                continue;
            }
            if matches!(cell.as_ref(), Cell::ArrayFormula { kind: ArrayKind::Cse, .. }) {
                bail!("{}{} {FIXED_ARRAY}", column_name(column as u32 - 1), row);
            }
            last = last.max(Some(along));
        }
        for m in merges.iter().filter(|m| block.meets(m)) {
            let ((along, _), (n, _)) = (block.axes(m.row, m.column), block.axes(m.rows, m.columns));
            last = last.max(Some(along + n - 1));
        }
        let filled = last.map_or(0, |l| l + 1 - at);
        let lines = if block.inserts() { if filled == 0 { 0 } else { filled as u64 + count as u64 } } else { filled as u64 };
        if at as u64 + lines > max as u64 {
            bail!("there are filled cells at the end of the sheet, and they would be pushed off it");
        }
        if lines * (band.1 - band.0) as u64 > MAX_BULK_CELLS as u64 {
            bail!(crate::limits::TooLarge(format!("too many cells would move (max {MAX_BULK_CELLS}): insert or delete whole rows or columns instead")));
        }
        let lines = lines as u32;
        let zone = {
            let ((row, column), (rows, columns)) = (place(at, band.0), place(lines, band.1 - band.0));
            CellArea { row, column, rows, columns }
        };

        // What every cell of the block holds, with its references as they will read.
        let sheet_name = ws.get_name();
        let mut moved: Vec<(SheetInput, bool)> = Vec::new();
        let mut others: Vec<(u32, i32, i32, String)> = Vec::new();
        for (s, sheet) in m.get_model().workbook.worksheets.iter().enumerate() {
            let (s, home) = (s as u32, sheet.get_name());
            for (row, column, cell) in sheet.sheet_data.cells() {
                let (r, c) = (row as u32 - 1, column as u32 - 1);
                let (along, across) = block.axes(r, c);
                let inside = s == index && along >= at && across >= band.0 && across < band.1;
                let formula = matches!(cell.as_ref(), Cell::CellFormula { .. } | Cell::ArrayFormula { .. });
                if matches!(cell.as_ref(), Cell::EmptyCell { .. } | Cell::SpillCell { .. }) || !inside && !formula {
                    continue;
                }
                let to = if inside { block.cell_after(r, c) } else { Some((r, c)) };
                let Some((to_row, to_column)) = to else { continue };
                let (input, text) = m.get_cell_content_to_carry(s, row, column).map_err(|e| anyhow!(e))?;
                let after = if formula { formula_after(&input, &home, &sheet_name, block) } else { None };
                if inside {
                    moved.push((SheetInput { row: to_row, column: to_column, value: after.unwrap_or(input), base: None }, text));
                } else if let Some(after) = after {
                    if matches!(cell.as_ref(), Cell::ArrayFormula { kind: ArrayKind::Cse, .. }) {
                        bail!("{home}!{}{row} {FIXED_ARRAY}", column_name(c));
                    }
                    others.push((s, row, column, after));
                }
            }
        }
        let names: Vec<(String, Option<u32>, String)> = m
            .get_defined_name_list()
            .into_iter()
            .zip(&m.get_model().workbook.defined_names)
            // One of a sheet that was deleted stays as it was, for undo.
            .filter(|((_, scope, _), kept)| scope.is_some() || kept.sheet_id.is_none())
            .filter_map(|((name, scope, refers_to), _)| {
                let text = if refers_to.starts_with('=') { refers_to } else { format!("={refers_to}") };
                let after = formula_after(&text, "", &sheet_name, block)?;
                Some((name, scope, after[1..].to_string()))
            })
            .collect();
        let links: Vec<_> = m.get_links_list(index).map_err(|e| anyhow!(e))?.into_iter().filter(|l| !l.dynamic).filter_map(|l| {
            let (r, c) = (l.row as u32 - 1, l.column as u32 - 1);
            let to = block.cell_after(r, c)?;
            let (along, across) = block.axes(r, c);
            (along >= at && across >= band.0 && across < band.1).then_some((to, l.link))
        }).collect();
        let mut styles = vec![vec![Style::default(); zone.columns as usize]; zone.rows as usize];
        if zone.rows > 0 && zone.columns > 0 {
            for (dr, row) in self.style_grid(index, &zone)?.into_iter().enumerate() {
                for (dc, style) in row.into_iter().enumerate() {
                    if let Some((r, c)) = block.cell_after(zone.row + dr as u32, zone.column + dc as u32) {
                        if let Some(to) = styles.get_mut((r - zone.row) as usize).and_then(|l| l.get_mut((c - zone.column) as usize)) {
                            *to = style;
                        }
                    }
                }
            }
        }
        let merged: Vec<(CellArea, Option<CellArea>)> = merges.iter().map(|m| (*m, block.area_after(m))).filter(|(m, to)| Some(*m) != *to).collect();

        let groups = self.undo_groups.len();
        let result = (|| -> Result<()> {
            let m = self.model_mut()?;
            m.pause_evaluation();
            let mut entries = 0;
            let done = (|| -> Result<(), String> {
                for (was, _) in &merged {
                    m.unmerge_cells(&super::format::area(index, was))?;
                    entries += 1;
                }
                if zone.rows > 0 && zone.columns > 0 {
                    m.range_clear_contents(&super::format::area(index, &zone))?;
                    entries += 1;
                }
                for (name, scope, refers_to) in &names {
                    m.update_defined_name(name, *scope, name, *scope, refers_to)?;
                    entries += 1;
                }
                for (sheet, row, column, formula) in &others {
                    m.set_user_input(*sheet, *row, *column, formula)?;
                    entries += 1;
                }
                Ok(())
            })();
            m.resume_evaluation();
            self.record(entries);
            done.map_err(|e| anyhow!(e))?;
            self.set_values(index, &moved)?;
            let m = self.model_mut()?;
            for ((row, column), link) in &links {
                m.set_cell_link(index, *row as i32 + 1, *column as i32 + 1, link.clone(), None).map_err(|e| anyhow!(e))?;
            }
            self.record(links.len() as u32);
            if zone.rows > 0 && zone.columns > 0 {
                self.write(index, Vec::new(), Some((zone, styles)))?;
            }
            let m = self.model_mut()?;
            let mut entries = 0;
            for to in merged.iter().filter_map(|(_, to)| to.as_ref()).filter(|a| a.rows * a.columns > 1) {
                m.merge_cells(&super::format::area(index, to)).map_err(|e| anyhow!(e))?;
                entries += 1;
            }
            // Nothing else may have evaluated the formulas elsewhere.
            m.evaluate();
            if let Some(reason) = m.evaluation_stopped() {
                bail!(crate::limits::TooLarge(format!("this change was not applied: {reason}")));
            }
            self.record(entries);
            Ok(())
        })();
        self.merge_groups_since(groups);
        self.moved(index);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cellshift::CellShift;

    fn area(row: u32, column: u32, rows: u32, columns: u32) -> CellArea {
        CellArea { row, column, rows, columns }
    }

    #[test]
    fn references_follow_the_block_and_keep_their_text() {
        // Two cells go in at B3:B4; column B moves down from row 3.
        let down = Block::of(&area(2, 1, 2, 1), CellShift::Down);
        let after = |f: &str| formula_after(f, "Data", "Data", &down);
        assert_eq!(after("=B3 + $B$4*A3"), Some("=B5 + $B$6*A3".into()));
        assert_eq!(after("=SUM(B1:B9)"), Some("=SUM(B1:B11)".into()), "it grows");
        assert_eq!(after("=SUM($B$9:B1)"), Some("=SUM($B$11:B1)".into()));
        assert_eq!(after("=SUM(A1:C9)"), None, "it reaches beside the block");
        assert_eq!(after("=SUM(B:B)+SUM(3:3)+B2"), None);
        assert_eq!(after("=\"B3\"&LOG10(B2)"), None, "text and functions are not cells");
        assert_eq!(after("=data!B3+Other!B3"), Some("=data!B5+Other!B3".into()));
        assert_eq!(formula_after("=B3+'My data'!B3", "x", "My data", &down), Some("=B3+'My data'!B5".into()));
        // Row 3 of columns A and B goes; what is at the right moves left.
        let left = Block::of(&area(2, 0, 1, 2), CellShift::Left);
        let after = |f: &str| formula_after(f, "Data", "Data", &left);
        assert_eq!(after("=A3+C3+C4"), Some("=#REF!+A3+C4".into()));
        assert_eq!(after("=SUM(A3:D3)"), Some("=SUM(A3:B3)".into()), "it shrinks");
        assert_eq!(after("=SUM(Data!A3:B3)"), Some("=SUM(#REF!)".into()));
        assert_eq!(after("=SUM(A1:D9)"), None);
    }

    fn sheets(cells: &[(u32, u32, &str)]) -> Sheets {
        let mut s = Sheets::from_bytes(None).unwrap();
        s.create("Data").unwrap();
        s.set(0, &cells.iter().map(|(row, column, v)| SheetInput { row: *row, column: *column, value: v.to_string(), base: None }).collect::<Vec<_>>()).unwrap();
        s
    }
    fn content(s: &Sheets, row: u32, column: u32) -> String {
        s.model().unwrap().get_cell_content(0, row as i32 + 1, column as i32 + 1).unwrap()
    }
    fn shown(s: &Sheets, row: u32, column: u32) -> String {
        s.model().unwrap().get_formatted_cell_value(0, row as i32 + 1, column as i32 + 1).unwrap()
    }

    #[test]
    fn cells_move_with_their_formats_names_merges_and_formulas() {
        let mut s = sheets(&[(0, 0, "1"), (1, 0, "2"), (2, 0, "'007"), (0, 1, "a"), (1, 1, "b"), (4, 0, "=A1+A2"), (0, 3, "=SUM(A1:A2)"), (1, 3, "=A5")]);
        s.set_style(0, area(1, 0, 1, 1), &super::super::StylePatch { b: Some(true), ..Default::default() }).unwrap();
        s.define_name("unit_rate", None, "=Data!$A$2").unwrap();
        s.merge(0, &area(6, 0, 2, 1), super::super::MergeMode::Merge).unwrap();
        s.shift_cells(0, &Block::of(&area(1, 0, 1, 1), CellShift::Down)).unwrap();
        assert_eq!([0, 1, 2, 3, 5].map(|r| content(&s, r, 0)), ["1", "", "2", "'007", "=A1+A3"]);
        assert_eq!(content(&s, 1, 1), "b", "the next column stays");
        assert_eq!((content(&s, 0, 3), content(&s, 1, 3)), ("=SUM(A1:A3)".into(), "=A6".into()));
        assert_eq!((shown(&s, 0, 3), shown(&s, 1, 3)), ("3".into(), "3".into()));
        let bold = |s: &Sheets, r: i32| s.model().unwrap().get_cell_style(0, r, 1).unwrap().font.b;
        assert_eq!([2, 3, 4].map(|r| bold(&s, r)), [false, true, false]);
        assert_eq!(s.names()[0].refers_to, "=Data!$A$3");
        assert_eq!(s.layout(0).unwrap().merged, vec![area(7, 0, 2, 1)]);
        assert!(s.undo().unwrap());
        assert_eq!([0, 1, 2, 4].map(|r| content(&s, r, 0)), ["1", "2", "'007", "=A1+A2"]);
        assert_eq!((content(&s, 0, 3), s.names()[0].refers_to.clone()), ("=SUM(A1:A2)".into(), "=Data!$A$2".into()));
        assert_eq!(s.layout(0).unwrap().merged, vec![area(6, 0, 2, 1)]);
        assert!(bold(&s, 2) && !bold(&s, 3));
        assert!(s.redo().unwrap());
        assert_eq!([1, 2, 3].map(|r| content(&s, r, 0)), ["", "2", "'007"]);

        // Deleting the cell again closes the gap; a formula that read a deleted cell says so.
        s.shift_cells(0, &Block::of(&area(1, 0, 2, 1), CellShift::Up)).unwrap();
        assert_eq!([0, 1, 3].map(|r| content(&s, r, 0)), ["1", "'007", "=A1+#REF!"]);
        assert_eq!(content(&s, 0, 3), "=SUM(A1:A1)");
    }

    #[test]
    fn cells_that_would_be_cut_apart_are_refused() {
        let mut s = sheets(&[(0, 0, "1"), (0, 1, "2")]);
        s.merge(0, &area(3, 0, 1, 2), super::super::MergeMode::Merge).unwrap();
        let e = s.shift_cells(0, &Block::of(&area(0, 0, 1, 1), CellShift::Down)).unwrap_err().to_string();
        assert!(e.contains("A4:B4") && e.contains("unmerge"), "{e}");
        // Both columns at once are fine, and so are cells to the right.
        s.shift_cells(0, &Block::of(&area(0, 0, 1, 2), CellShift::Down)).unwrap();
        assert_eq!(s.layout(0).unwrap().merged, vec![area(4, 0, 1, 2)]);
        s.shift_cells(0, &Block::of(&area(1, 0, 1, 1), CellShift::Right)).unwrap();
        assert_eq!((content(&s, 1, 0), content(&s, 1, 1), content(&s, 1, 2)), (String::new(), "1".into(), "2".into()));
    }
}
