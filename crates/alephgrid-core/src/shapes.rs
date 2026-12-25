//! Shapes, text boxes and icons drawn over a sheet. Each stands at an anchor cell with an
//! offset in pixels and goes along when rows or columns move, as a floating picture does. The
//! list of a sheet is its drawing order: later ones lie on top.

use anyhow::{bail, Result};
use ironcalc::base::StepLines;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheetfollow::{line_after, SheetThing};
use crate::sheets::{is_hex_color, MAX_COLUMNS, MAX_ROWS};
use crate::workbook::Workbook;
use crate::Reader;

/// Most shapes on one sheet.
const MAX_SHAPES: usize = 500;
/// The longest side and the largest offset from the anchor cell, in pixels.
const MAX_SIDE: u32 = 4_000;
const MIN_SIDE: u32 = 8;
const MAX_TEXT: usize = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ShapeKind {
    Rectangle,
    Rounded,
    Ellipse,
    /// From one corner of its box to the opposite one.
    Line,
    Arrow,
    Callout,
    /// Text without a frame, unless it is given one.
    Text,
    /// One of the product's own icons, by name.
    Icon,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ShapeAlign {
    Left,
    #[default]
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SheetShape {
    /// Unique within the sheet; made by whoever adds the shape.
    pub shape: String,
    pub kind: ShapeKind,
    /// The anchor cell, and how far right of and below its corner the shape starts.
    pub row: u32,
    pub column: u32,
    #[serde(default)]
    pub dx: u32,
    #[serde(default)]
    pub dy: u32,
    /// The size in grid pixels, before it is turned.
    pub width: u32,
    pub height: u32,
    /// Degrees clockwise about its middle.
    #[serde(default)]
    pub turn: f64,
    /// A line goes from the right to the left, or from the bottom to the top.
    #[serde(default)]
    pub flip_x: bool,
    #[serde(default)]
    pub flip_y: bool,
    /// `#RRGGBB`; none for no fill or no outline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fill: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub outline: Option<String>,
    /// The width of the outline in pixels.
    #[serde(default)]
    pub thick: f64,
    #[serde(default)]
    pub text: String,
    /// Left out: dark or light, whichever reads on the fill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text_color: Option<String>,
    #[serde(default)]
    pub text_size: u32,
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub italic: bool,
    #[serde(default)]
    pub align: ShapeAlign,
    /// The name of an icon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub icon: Option<String>,
    /// Shapes with the same group are selected and moved together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub group: Option<String>,
    /// What it shows, for people who cannot see it.
    #[serde(default)]
    pub alt: String,
}

/// A change to the shapes of a sheet, as one step.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct ShapeEdit {
    /// Shapes to add (on top), or to put in the place of the one with the same id.
    pub put: Vec<SheetShape>,
    pub remove: Vec<String>,
    /// The new drawing order, from the bottom. Shapes not named keep their order on top of them.
    pub order: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SheetShapes {
    pub shapes: Vec<SheetShape>,
}

impl SheetThing for SheetShapes {
    const KEY: &'static str = "sheet_shapes";
    const NAME: &'static str = "shapes";
    fn follow(&mut self, line: &StepLines) -> bool {
        let mut changed = false;
        for s in &mut self.shapes {
            let (at, off) = if line.rows { (&mut s.row, &mut s.dy) } else { (&mut s.column, &mut s.dx) };
            let to = line_after(*at, line).unwrap_or_else(|| {
                // Its cell is gone: it stands where the cells were.
                *off = 0;
                line.at as u32 - 1
            });
            changed |= to != *at;
            *at = to;
        }
        changed
    }
}

fn is_id(s: &str) -> bool {
    (1..=40).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

impl SheetShape {
    fn check(&self) -> Result<()> {
        if !is_id(&self.shape) || self.group.as_deref().is_some_and(|g| !is_id(g)) {
            bail!("the name of a shape or a group is up to 40 letters, digits and hyphens");
        }
        if self.row >= MAX_ROWS || self.column >= MAX_COLUMNS {
            bail!("the cell is outside the sheet");
        }
        let line = matches!(self.kind, ShapeKind::Line | ShapeKind::Arrow);
        let least = if line { 0 } else { MIN_SIDE };
        if [self.width, self.height].iter().any(|v| !(least..=MAX_SIDE).contains(v)) || (line && self.width.max(self.height) < MIN_SIDE) {
            bail!("a shape is {MIN_SIDE} to {MAX_SIDE} pixels wide and high");
        }
        if self.dx > MAX_SIDE || self.dy > MAX_SIDE {
            bail!("a shape starts at most {MAX_SIDE} pixels from its cell");
        }
        if !(0.0..360.0).contains(&self.turn) || !(0.0..=20.0).contains(&self.thick) {
            bail!("a shape is turned by 0 to 360 degrees, and its outline is at most 20 pixels wide");
        }
        if [&self.fill, &self.outline, &self.text_color].into_iter().flatten().any(|c| !is_hex_color(c)) {
            bail!("colours are written #RRGGBB");
        }
        if self.text.chars().count() > MAX_TEXT || self.alt.chars().count() > 500 {
            bail!("a shape takes at most {MAX_TEXT} characters, and its description 500");
        }
        if self.text_size != 0 && !(6..=200).contains(&self.text_size) {
            bail!("the text of a shape is 6 to 200 pixels high");
        }
        if (self.kind == ShapeKind::Icon) != self.icon.is_some() || self.icon.as_deref().is_some_and(|i| i.is_empty() || i.len() > 40 || !i.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))) {
            bail!("an icon is shown by its name, and only an icon has one");
        }
        Ok(())
    }
}

impl Workbook {
    /// Add, change, delete or reorder shapes of a sheet.
    pub fn edit_shapes(&mut self, sheet: u32, edit: ShapeEdit) -> Result<Vec<SheetShape>> {
        edit.put.iter().try_for_each(SheetShape::check)?;
        self.expect_objects_open(sheet)?;
        let mut all: SheetShapes = self.thing(sheet)?;
        all.shapes.retain(|s| !edit.remove.contains(&s.shape));
        for new in edit.put {
            match all.shapes.iter_mut().find(|s| s.shape == new.shape) {
                Some(old) => *old = new,
                None => all.shapes.push(new),
            }
        }
        if !edit.order.is_empty() {
            // The sort is stable: the ones not named stay as they were.
            all.shapes.sort_by_key(|s| edit.order.iter().position(|o| *o == s.shape).unwrap_or(usize::MAX));
        }
        if all.shapes.len() > MAX_SHAPES {
            bail!("a sheet holds at most {MAX_SHAPES} shapes");
        }
        self.put_thing(sheet, &all)?;
        Ok(all.shapes)
    }
}

impl Reader {
    /// The shapes of a sheet, the lowest first.
    pub fn shapes(&self, sheet: u32) -> Result<Vec<SheetShape>> {
        Ok(self.thing::<SheetShapes>(sheet)?.shapes)
    }
}
