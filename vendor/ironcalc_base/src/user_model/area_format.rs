//! Alephgrid patch: formatting an area at once.
//!
//! What a font says beyond the fields of [`Font`] (double underline, raised or lowered text) and
//! what an alignment says beyond those of `Alignment` (indent, rotation, shrink to fit) is kept in
//! the bits of `Font::family` above the family class. The structs keep their shape, so stored
//! workbooks and stored undo steps still open, and the file reader and writer still compile.

use crate::{
    constants::LAST_COLUMN,
    expressions::types::Area,
    types::{BorderItem, Font, Style},
    user_model::history::Diff,
    UserModel,
};

/// Text raised above or lowered below the line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Script {
    /// On the line.
    #[default]
    None,
    /// Superscript.
    Super,
    /// Subscript.
    Sub,
}

/// Rotation of text that is written top to bottom, one letter under another.
pub const STACKED: u8 = 255;

/// The formatting kept beside the fields of a font.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FontMore {
    /// Two lines under the text; `Font::u` is set too.
    pub double_underline: bool,
    /// Raised or lowered text.
    pub script: Script,
    /// Steps of indent, 0 to 15.
    pub indent: u8,
    /// Draw the text smaller when it does not fit.
    pub shrink: bool,
    /// As in files: 0 to 90 turns left by that many degrees, 91 to 180 turns right by the part
    /// above 90, [`STACKED`] writes top to bottom.
    pub rotation: u8,
}

const DOUBLE: i32 = 1 << 8;
const SUPER: i32 = 1 << 9;
const SUB: i32 = 1 << 10;
const INDENT: i32 = 11;
const SHRINK: i32 = 1 << 15;
const ROTATION: i32 = 16;

impl Font {
    /// The family class of files (roman, swiss, …), without what is packed above it.
    pub fn family_class(&self) -> i32 {
        self.family & 0xff
    }

    /// The formatting packed above the family class.
    pub fn more(&self) -> FontMore {
        let f = self.family.max(0);
        FontMore {
            double_underline: f & DOUBLE != 0,
            script: if f & SUPER != 0 {
                Script::Super
            } else if f & SUB != 0 {
                Script::Sub
            } else {
                Script::None
            },
            indent: ((f >> INDENT) & 0xf) as u8,
            shrink: f & SHRINK != 0,
            rotation: ((f >> ROTATION) & 0xff) as u8,
        }
    }

    /// Change the formatting packed above the family class.
    pub fn set_more(&mut self, more: FontMore) {
        let mut f = self.family_class();
        if more.double_underline {
            f |= DOUBLE;
        }
        match more.script {
            Script::None => {}
            Script::Super => f |= SUPER,
            Script::Sub => f |= SUB,
        }
        f |= (more.indent.min(15) as i32) << INDENT;
        if more.shrink {
            f |= SHRINK;
        }
        f |= (more.rotation as i32) << ROTATION;
        self.family = f;
    }

    /// Take the alignment (indent, shrink, rotation) of another font.
    pub(crate) fn align_as(&mut self, other: &Font) {
        let from = other.more();
        self.set_more(FontMore {
            indent: from.indent,
            shrink: from.shrink,
            rotation: from.rotation,
            ..self.more()
        });
    }
}

/// Lines to draw on an area. Outer `None` leaves a side as it is; `Some(None)` takes its line off.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AreaLines {
    /// The upper edge of the area.
    pub top: Option<Option<BorderItem>>,
    /// The right edge.
    pub right: Option<Option<BorderItem>>,
    /// The lower edge.
    pub bottom: Option<Option<BorderItem>>,
    /// The left edge.
    pub left: Option<Option<BorderItem>>,
    /// Between the rows of the area.
    pub between_rows: Option<Option<BorderItem>>,
    /// Between its columns.
    pub between_columns: Option<Option<BorderItem>>,
}

impl AreaLines {
    fn put(&self, style: &mut Style, at: (bool, bool, bool, bool)) {
        let (first_row, last_row, first_column, last_column) = at;
        let b = &mut style.border;
        let side = |to: &mut Option<BorderItem>, edge: bool, outer: &Option<Option<BorderItem>>, inner: &Option<Option<BorderItem>>| {
            if let Some(line) = if edge { outer } else { inner } {
                to.clone_from(line);
            }
        };
        side(&mut b.top, first_row, &self.top, &self.between_rows);
        side(&mut b.bottom, last_row, &self.bottom, &self.between_rows);
        side(&mut b.left, first_column, &self.left, &self.between_columns);
        side(&mut b.right, last_column, &self.right, &self.between_columns);
    }
}

impl<'a> UserModel<'a> {
    fn put_cell_style(
        &mut self,
        (sheet, row, column): (u32, i32, i32),
        change: impl FnOnce(&mut Style),
        diffs: &mut Vec<Diff>,
    ) -> Result<(), String> {
        let before = self.model.get_style_for_cell(sheet, row, column)?;
        let mut style = before.clone();
        change(&mut style);
        if style == before {
            return Ok(());
        }
        let old_value = self.model.get_cell_style_or_none(sheet, row, column)?;
        self.model.set_cell_style(sheet, row, column, &style)?;
        diffs.push(Diff::SetCellStyle {
            sheet,
            row,
            column,
            old_value: Box::new(old_value),
            new_value: Box::new(style),
        });
        Ok(())
    }

    /// Draw or take off the lines of an area, side by side. The cells next to it lose a line of
    /// their own on the shared edge, so what is drawn is what was asked for.
    pub fn set_area_lines(&mut self, range: &Area, lines: &AreaLines) -> Result<(), String> {
        let (sheet, top, left) = (range.sheet, range.row, range.column);
        let (bottom, right) = (top + range.height - 1, left + range.width - 1);
        let whole_rows = left == 1 && range.width == LAST_COLUMN;
        let mut diffs = Vec::new();
        for row in top..=bottom {
            let columns: Vec<i32> = if whole_rows {
                let old_value = self.model.get_row_style(sheet, row)?;
                let mut style = old_value.clone().unwrap_or_default();
                lines.put(&mut style, (row == top, row == bottom, false, false));
                self.model.set_row_style(sheet, row, &style)?;
                diffs.push(Diff::SetRowStyle {
                    sheet,
                    row,
                    old_value: Box::new(old_value),
                    new_value: Box::new(style),
                });
                self.model.workbook.worksheet(sheet)?.sheet_data.columns_in_row(row)
            } else {
                (left..=right).collect()
            };
            for column in columns {
                let at = (row == top, row == bottom, column == left, column == right);
                self.put_cell_style((sheet, row, column), |s| lines.put(s, at), &mut diffs)?;
            }
            if let (Some(_), true) = (&lines.left, left > 1) {
                self.put_cell_style((sheet, row, left - 1), |s| s.border.right = None, &mut diffs)?;
            }
            if let (Some(_), true) = (&lines.right, right < LAST_COLUMN) {
                self.put_cell_style((sheet, row, right + 1), |s| s.border.left = None, &mut diffs)?;
            }
        }
        if !whole_rows {
            for column in left..=right {
                if let (Some(_), true) = (&lines.top, top > 1) {
                    self.put_cell_style((sheet, top - 1, column), |s| s.border.bottom = None, &mut diffs)?;
                }
                if let (Some(_), true) = (&lines.bottom, bottom < crate::constants::LAST_ROW) {
                    self.put_cell_style((sheet, bottom + 1, column), |s| s.border.top = None, &mut diffs)?;
                }
            }
        }
        self.push_diff_list(diffs);
        Ok(())
    }

    /// Give every cell of an area a named style of the workbook. Only the kinds of formatting the
    /// style includes change.
    pub fn apply_named_style(&mut self, range: &Area, name: &str) -> Result<(), String> {
        let sheet = range.sheet;
        let whole_rows = range.column == 1 && range.width == LAST_COLUMN;
        let mut diffs = Vec::new();
        for row in range.row..range.row + range.height {
            let columns: Vec<i32> = if whole_rows {
                let old_value = self.model.get_row_style(sheet, row)?;
                let current = match &old_value {
                    Some(s) => self.model.workbook.styles.get_style_index_or_create(s),
                    None => 0,
                };
                let index = self
                    .model
                    .workbook
                    .styles
                    .get_style_index_for_applied_style(name, current)?;
                let style = self.model.workbook.styles.get_style(index)?;
                self.model.set_row_style(sheet, row, &style)?;
                diffs.push(Diff::SetRowStyle {
                    sheet,
                    row,
                    old_value: Box::new(old_value),
                    new_value: Box::new(style),
                });
                self.model.workbook.worksheet(sheet)?.sheet_data.columns_in_row(row)
            } else {
                (range.column..range.column + range.width).collect()
            };
            for column in columns {
                let old_value = self.model.get_cell_style_or_none(sheet, row, column)?;
                let current = self.model.workbook.worksheet(sheet)?.get_style(row, column);
                let index = self
                    .model
                    .workbook
                    .styles
                    .get_style_index_for_applied_style(name, current)?;
                self.model
                    .workbook
                    .worksheet_mut(sheet)?
                    .set_cell_style(row, column, index)?;
                diffs.push(Diff::ApplyNamedStyle {
                    sheet,
                    row,
                    column,
                    old_value: Box::new(old_value),
                    name: name.to_string(),
                });
            }
        }
        self.push_diff_list(diffs);
        Ok(())
    }
}

/// Style paths beside those upstream has. `None` when `path` is not one of them.
pub(crate) fn more_path(style: &mut Style, path: &str, value: &str) -> Option<Result<(), String>> {
    let mut more = style.font.more();
    let bad = || Some(Err(format!("Invalid value for {path}: '{value}'.")));
    match path {
        "font.name" => {
            if value.is_empty() {
                return bad();
            }
            style.font.name = value.to_string();
            style.font.scheme = crate::types::FontScheme::None;
            return Some(Ok(()));
        }
        "font.underline" => {
            style.font.u = value != "none";
            more.double_underline = match value {
                "none" | "single" => false,
                "double" => true,
                _ => return bad(),
            };
        }
        "font.script" => {
            more.script = match value {
                "none" => Script::None,
                "super" => Script::Super,
                "sub" => Script::Sub,
                _ => return bad(),
            };
        }
        "alignment.indent" => match value.parse::<u8>() {
            Ok(n) if n <= 15 => more.indent = n,
            _ => return bad(),
        },
        "alignment.shrink" => match value {
            "true" => more.shrink = true,
            "false" => more.shrink = false,
            _ => return bad(),
        },
        "alignment.rotation" => match value.parse::<u8>() {
            Ok(n) if n <= 180 || n == STACKED => more.rotation = n,
            _ => return bad(),
        },
        _ => return None,
    }
    style.font.set_more(more);
    Some(Ok(()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn what_is_packed_comes_out_again_and_leaves_the_family() {
        let mut f = Font::default();
        let more = FontMore {
            double_underline: true,
            script: Script::Sub,
            indent: 15,
            shrink: true,
            rotation: STACKED,
        };
        f.set_more(more);
        assert_eq!((f.more(), f.family_class()), (more, 2));
        f.set_more(FontMore::default());
        assert_eq!(f, Font::default());
    }
}
