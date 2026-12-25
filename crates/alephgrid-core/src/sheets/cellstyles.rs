//! Named cell styles: several formats under one name. The built-in ones are defined here and
//! enter the workbook when they are first used, under the names spreadsheet files know them by.
//! A file that brings its own style of such a name keeps it.

use anyhow::{anyhow, bail, Result};
use ironcalc::base::types::{Border, BorderItem, BorderStyle, Color, Font, Style, StyleIncludes};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::format::area;
use super::{CellArea, CellStyle, Sheets};

const NORMAL: &str = "Normal";
const MAX_NAME: usize = 60;
const MAX_STYLES: usize = 200;

/// A style of the gallery.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct NamedCellStyle {
    pub name: String,
    /// What it looks like.
    pub style: CellStyle,
    /// Made in this workbook, so it can be deleted.
    pub own: bool,
}

fn text(color: &str) -> Color {
    Color::Rgb(color.into())
}

fn line(style: BorderStyle, color: &str) -> Option<BorderItem> {
    Some(BorderItem { style, color: if color.is_empty() { Color::None } else { text(color) } })
}

fn boxed(style: BorderStyle, color: &str) -> Border {
    let l = line(style, color);
    Border { left: l.clone(), right: l.clone(), top: l.clone(), bottom: l, ..Default::default() }
}

/// The built-in styles. Good, Neutral and Bad differ in weight and mark, not in colour alone.
fn built_in() -> Vec<(&'static str, Style, StyleIncludes)> {
    let with = |change: &dyn Fn(&mut Style)| { let mut s = Style::default(); change(&mut s); s };
    let only = |number_format, font, fill, border| StyleIncludes { number_format, font, fill, border, alignment: false, protection: false };
    let heading = |size: i32, under: Option<BorderItem>| with(&|s| {
        s.font = Font { b: true, sz: size, ..Default::default() };
        s.border.bottom = under.clone();
    });
    let paint = |font: Font, color: &str, fill: &str| with(&|s| {
        s.font = Font { color: text(color), ..font.clone() };
        s.fill.color = text(fill);
    });
    let bold = Font { b: true, ..Default::default() };
    let italic = Font { i: true, ..Default::default() };
    vec![
        ("Heading 1", heading(18, line(BorderStyle::Thick, "#0B7A55")), only(false, true, false, true)),
        ("Heading 2", heading(16, line(BorderStyle::Medium, "#0B7A55")), only(false, true, false, true)),
        ("Heading 3", heading(14, line(BorderStyle::Thin, "#6B7280")), only(false, true, false, true)),
        ("Total", with(&|s| { s.font.b = true; s.border.top = line(BorderStyle::Thin, ""); s.border.bottom = line(BorderStyle::Double, ""); }), only(false, true, false, true)),
        ("Input", { let mut s = paint(Font::default(), "#065F46", "#ECFDF5"); s.border = boxed(BorderStyle::Thin, "#6B7280"); s }, only(false, true, true, true)),
        ("Calculation", { let mut s = paint(bold.clone(), "#1F2937", "#F3F4F6"); s.border = boxed(BorderStyle::Thin, "#6B7280"); s }, only(false, true, true, true)),
        ("Note", { let mut s = paint(italic.clone(), "#374151", "#F9FAFB"); s.border = boxed(BorderStyle::Dotted, "#6B7280"); s }, only(false, true, true, true)),
        ("Good", paint(bold.clone(), "#166534", "#DCFCE7"), only(false, true, true, false)),
        ("Neutral", paint(italic, "#374151", "#E5E7EB"), only(false, true, true, false)),
        ("Bad", paint(Font { u: true, ..bold }, "#991B1B", "#FEE2E2"), only(false, true, true, false)),
        ("Currency", with(&|s| s.num_fmt = "$#,##0.00".into()), only(true, false, false, false)),
        ("Percent", with(&|s| s.num_fmt = "0%".into()), only(true, false, false, false)),
    ]
}

impl Sheets {
    /// The gallery: the built-in styles, then those of the workbook.
    pub fn cell_styles(&self) -> Vec<NamedCellStyle> {
        let own_font = self.own_font();
        let known = self.model().ok().map(|m| m.get_named_style_list()).unwrap_or_default();
        let look = |name: &str| self.model().ok().and_then(|m| m.get_named_style(name).ok()).map(|s| CellStyle::of(&s).beside(&own_font));
        let mut out = vec![NamedCellStyle { name: NORMAL.into(), style: CellStyle::default(), own: false }];
        let built_in = built_in();
        for (name, style, _) in &built_in {
            let style = known.iter().any(|k| k == name).then(|| look(name)).flatten().unwrap_or_else(|| CellStyle::of(style));
            out.push(NamedCellStyle { name: name.to_string(), style, own: false });
        }
        for name in known.iter().take(MAX_STYLES) {
            if name.eq_ignore_ascii_case(NORMAL) || built_in.iter().any(|(n, _, _)| n == name) { continue; }
            let own = self.model().is_ok_and(|m| !m.get_model().workbook.styles.is_builtin_style(name));
            if let Some(style) = look(name) {
                out.push(NamedCellStyle { name: name.clone(), style, own });
            }
        }
        out
    }

    /// Give an area a style of the gallery. Normal takes every format off.
    pub fn apply_cell_style(&mut self, index: u32, a: CellArea, name: &str) -> Result<()> {
        self.check_index(index)?;
        a.check("format")?;
        if name.eq_ignore_ascii_case(NORMAL) {
            return self.clear_format(index, a);
        }
        let mut made = 0;
        let own_font = self.own_font();
        let m = self.model_mut()?;
        if !m.get_named_style_list().iter().any(|n| n == name) {
            let (_, mut style, includes) = built_in().into_iter().find(|(n, _, _)| *n == name).ok_or_else(|| anyhow!("no cell style {name:?}"))?;
            style.font.name = own_font;
            m.create_named_style(name, &style, includes).map_err(|e| anyhow!(e))?;
            made = 1;
        }
        m.apply_named_style(&area(index, &a), name).map_err(|e| anyhow!(e))?;
        self.record(made + 1);
        Ok(())
    }

    /// Keep the formats of a cell as a new style of the workbook.
    pub fn save_cell_style(&mut self, name: &str, index: u32, row: u32, column: u32) -> Result<()> {
        self.check_index(index)?;
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
            bail!("a style's name has 1 to {MAX_NAME} characters");
        }
        let styles = self.cell_styles();
        if styles.iter().any(|s| s.name.to_lowercase() == name.to_lowercase()) {
            bail!("there is a style called {name:?} already");
        }
        if styles.len() >= MAX_STYLES {
            bail!("a workbook keeps at most {MAX_STYLES} styles");
        }
        let m = self.model_mut()?;
        let mut style = m.get_model().get_style_for_cell(index, row as i32 + 1, column as i32 + 1).map_err(|e| anyhow!(e))?;
        style.quote_prefix = false;
        m.create_named_style(name, &style, StyleIncludes::default()).map_err(|e| anyhow!(e))?;
        self.record(1);
        Ok(())
    }

    /// Delete a style made in the workbook; cells keep their formats.
    pub fn delete_cell_style(&mut self, name: &str) -> Result<()> {
        if !self.cell_styles().iter().any(|s| s.own && s.name == name) {
            bail!("no style {name:?} was made in this workbook");
        }
        let m = self.model_mut()?;
        m.delete_named_style(name).map_err(|e| anyhow!(e))?;
        self.record(1);
        Ok(())
    }

    /// Show or hide the lines between the cells of a sheet.
    pub(crate) fn show_gridlines(&mut self, index: u32, on: bool) -> Result<()> {
        self.check_index(index)?;
        self.model_mut()?.set_show_grid_lines(index, on).map_err(|e| anyhow!(e))?;
        self.record(1);
        Ok(())
    }

    /// The line styles of every border of the workbook, by position: left, right, top, bottom,
    /// diagonal.
    pub(crate) fn border_table(&self) -> Vec<[Option<BorderStyle>; 5]> {
        let Ok(m) = self.model() else { return vec![] };
        let of = |b: &Option<BorderItem>| b.as_ref().map(|b| b.style.clone());
        m.get_model().workbook.styles.borders.iter().map(|b| [of(&b.left), of(&b.right), of(&b.top), of(&b.bottom), of(&b.diagonal)]).collect()
    }
}
