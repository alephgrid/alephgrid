//! Alephgrid patch: what names a sheet before there is one of that name.
//!
//! A reference to a sheet that is not there, mostly one that was deleted, keeps the name and shows
//! `#REF!`. It reads the next sheet that gets this name. From then on nothing tells it from the
//! references that read this sheet under its old name, and when undo gives the old name back, both
//! would go along. So a change of a sheet's name tells what said the new name before it
//! ([`NameGiven`]). The host keeps that with its step, and the way back leaves it alone ([`Along`]).
//!
//! A defined name that belongs to a deleted sheet stays with the workbook for undo, and waits with its
//! sheet: it goes along with no new name. When the sheet comes back, the host says what the sheets that it
//! names are called now ([`Model::names_say`]).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::expressions::parser::stringify::{to_localized_string, to_rc_format};
use crate::expressions::parser::Node;
use crate::model::Model;
use crate::spans::{ends, visit, HOST_SHEETS};
use crate::types::{Cell, DefinedName, Worksheet};

/// What goes along when a sheet gets another name.
#[derive(Clone, Copy, Debug)]
pub enum Along<'a> {
    /// Every reference to the sheet.
    References,
    /// Every reference to the sheet, but for those that said the name before the sheet got it.
    But(&'a NameGiven),
    /// Nothing. The sheet goes next, and what names it waits for another one.
    Nothing,
}

/// What said the new name of a sheet before the sheet had it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NameGiven {
    /// Formulas of the sheets.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub formulas: Vec<WaitingFormula>,
    /// Defined names.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<WaitingName>,
}

/// A formula that names the sheet, with the cells that hold it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingFormula {
    /// The stable id of the sheet with the cells.
    pub sheet: u32,
    /// Its number among the formulas of that sheet. Steps that took it out of a cell know it by this.
    pub formula: u32,
    /// Which of the sheet names in it, from the left. The first one is 0, and a span of sheets has two.
    pub at: Vec<u32>,
    /// How many sheet names there are in it.
    pub of: u32,
    /// The cells: the row of the first one, its column, and how many there are one below the other.
    pub cells: Vec<(i32, i32, i32)>,
}

/// A defined name that names the sheet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingName {
    /// The stable id of the sheet that it belongs to. `None`: to the workbook.
    pub sheet: Option<u32>,
    /// The name.
    pub name: String,
    /// See [`WaitingFormula::at`].
    pub at: Vec<u32>,
    /// See [`WaitingFormula::of`].
    pub of: u32,
}

impl NameGiven {
    /// Whether nothing said the name.
    pub fn is_empty(&self) -> bool {
        self.formulas.is_empty() && self.names.is_empty()
    }
}

/// Of the sheet names in a formula, those that said the new name before, and how many there are.
type Waits = (Vec<u32>, u32);

/// A sheet that gets another name.
pub(crate) struct Renaming<'r> {
    /// Its place among the sheets.
    pub(crate) sheet: u32,
    pub(crate) old: &'r str,
    pub(crate) new: &'r str,
    pub(crate) along: Along<'r>,
}

fn same(a: &str, b: &str) -> bool {
    a.to_uppercase() == b.to_uppercase()
}

fn names_a_sheet(node: &Node) -> bool {
    matches!(
        node,
        Node::ReferenceKind { sheet_name: Some(_), .. }
            | Node::RangeKind { sheet_name: Some(_), .. }
            | Node::WrongReferenceKind { sheet_name: Some(_), .. }
            | Node::WrongRangeKind { sheet_name: Some(_), .. }
    )
}

impl<'r> Renaming<'r> {
    fn given(&self) -> Option<&'r NameGiven> {
        match self.along {
            Along::But(given) => Some(given),
            _ => None,
        }
    }

    fn changed(&self) -> String {
        format!("formulas that read “{}” were changed since", self.old)
    }

    /// Give the sheet its new name in a formula, but not in the places that `stay`.
    fn in_node(&self, node: &mut Node, stay: &[u32]) -> Waits {
        let nothing = matches!(self.along, Along::Nothing);
        let (mut waits, mut of) = (Vec::new(), 0);
        // Whether the next sheet name has to be the new one: it means the sheet, or says that name already.
        let mut next = |means_it: bool, says_it: bool| {
            let place = of;
            of += 1;
            if says_it && !means_it {
                waits.push(place);
            }
            means_it && !nothing && !stay.contains(&place)
        };
        visit(node, &names_a_sheet, &mut |node| match node {
            Node::ReferenceKind { sheet_name: Some(name), sheet_index, .. }
            | Node::RangeKind { sheet_name: Some(name), sheet_index, .. } => {
                if next(*sheet_index == self.sheet, *name == self.new) {
                    *name = self.new.to_string();
                }
            }
            Node::WrongReferenceKind { sheet_name: Some(name), .. }
            | Node::WrongRangeKind { sheet_name: Some(name), .. } => {
                let now = match ends(name) {
                    Some((first, last)) => {
                        let mut end = |says: &str| match next(says == self.old, same(says, self.new)) {
                            true => self.new.to_string(),
                            false => says.to_string(),
                        };
                        let first = end(first);
                        format!("{first}:{}", end(last))
                    }
                    None => {
                        next(false, *name == self.new);
                        return;
                    }
                };
                *name = now;
            }
            _ => {}
        });
        (waits, of)
    }

    /// Rename in the formulas of a worksheet, which `read` parses. Cells that share a formula no longer do
    /// when only some of them go along.
    pub(crate) fn in_formulas(
        &self,
        worksheet: &mut Worksheet,
        mut read: impl FnMut(&str) -> Node,
    ) -> Result<Vec<WaitingFormula>, String> {
        let stay: Vec<&'r WaitingFormula> = self
            .given()
            .map(|given| given.formulas.iter().filter(|w| w.sheet == worksheet.sheet_id).collect())
            .unwrap_or_default();
        let by_number: HashMap<usize, &'r [u32]> = stay.iter().map(|w| (w.formula as usize, w.at.as_slice())).collect();
        let stays = |number: usize| by_number.get(&number).copied().unwrap_or_default();

        let mut before = Vec::new();
        let mut formulas = Vec::with_capacity(worksheet.shared_formulas.len());
        let mut waits: Vec<Waits> = Vec::with_capacity(worksheet.shared_formulas.len());
        for (number, formula) in worksheet.shared_formulas.iter().enumerate() {
            let mut node = read(formula);
            if !stay.is_empty() {
                before.push(node.clone());
            }
            waits.push(self.in_node(&mut node, stays(number)));
            formulas.push(to_rc_format(&node));
        }
        if stay.iter().any(|w| waits.get(w.formula as usize).is_none_or(|(_, of)| *of != w.of)) {
            return Err(self.changed());
        }

        let mut moved: Vec<(i32, i32, i32)> = Vec::new();
        if !stay.is_empty() {
            // The host writes its own sheets anew when it has to, and no step says so.
            let hosts = worksheet.name.starts_with(HOST_SHEETS);
            let mut waiting: HashMap<(i32, i32), &'r WaitingFormula> = HashMap::new();
            for w in &stay {
                for (row, column, rows) in &w.cells {
                    waiting.extend((0..*rows).map(|n| ((row + n, *column), *w)));
                }
            }
            let mut found = 0;
            let mut numbers: HashMap<(usize, &'r [u32]), usize> = HashMap::new();
            for (row, column, cell) in worksheet.sheet_data.cells() {
                let Some(number) = cell.get_formula().and_then(|f| usize::try_from(f).ok()) else { continue };
                let Some(node) = before.get(number) else { continue };
                let mut waited = waiting.get(&(row, column)).copied();
                if waited.is_some_and(|w| w.of != waits[number].1) {
                    if !hosts {
                        return Err(self.changed());
                    }
                    waited = None;
                }
                found += usize::from(waited.is_some());
                let stay = waited.map(|w| w.at.as_slice()).unwrap_or_default();
                if stay == stays(number) {
                    continue;
                }
                let number = *numbers.entry((number, stay)).or_insert_with(|| {
                    let mut node = node.clone();
                    let waited = self.in_node(&mut node, stay);
                    let text = to_rc_format(&node);
                    // What undo of this has to tell apart does not share a formula.
                    let known = formulas.iter().zip(&waits).position(|(f, w)| *f == text && *w == waited);
                    known.unwrap_or_else(|| {
                        formulas.push(text);
                        waits.push(waited);
                        formulas.len() - 1
                    })
                });
                moved.push((row, column, number as i32));
            }
            if found < waiting.len() && !hosts {
                return Err(self.changed());
            }
        }
        worksheet.shared_formulas = formulas;
        for (row, column, number) in moved {
            if let Some(Cell::CellFormula { f, .. } | Cell::ArrayFormula { f, .. }) = worksheet.cell_mut(row, column) {
                *f = number;
            }
        }
        Ok(with_cells(worksheet, waits))
    }

    /// Rename in what a defined name says.
    pub(crate) fn in_name(&self, name: &DefinedName, node: &mut Node) -> Result<Option<WaitingName>, String> {
        let stay = self.given().and_then(|given| given.names.iter().find(|w| is_name(w, name)));
        let (at, of) = self.in_node(node, stay.map(|w| w.at.as_slice()).unwrap_or_default());
        if stay.is_some_and(|w| w.of != of) {
            return Err(self.changed());
        }
        Ok((!at.is_empty()).then(|| WaitingName { sheet: name.sheet_id, name: name.name.clone(), at, of }))
    }

    /// An error when one of the names that are to stay as they are is not there.
    pub(crate) fn expect_names(&self, names: &[DefinedName]) -> Result<(), String> {
        let waiting = self.given().map(|given| given.names.as_slice()).unwrap_or_default();
        match waiting.iter().all(|w| names.iter().any(|name| is_name(w, name))) {
            true => Ok(()),
            false => Err(self.changed()),
        }
    }
}

fn is_name(waiting: &WaitingName, name: &DefinedName) -> bool {
    waiting.sheet == name.sheet_id && same(&waiting.name, &name.name)
}

impl Model<'_> {
    /// The host puts a reference to one of its own sheets in the place of a formula that reads one of its
    /// Tables, and no step says so. What waits does that as soon as the sheet of a Table gets the name. Before
    /// the name goes, the cells get their formulas back, which are still among those of their sheet.
    pub(crate) fn waiting_formulas_back(&mut self, given: &NameGiven) -> Result<(), String> {
        for waiting in &given.formulas {
            let mut sheets = self.workbook.worksheets.iter().zip(0..);
            let Some((worksheet, sheet)) = sheets.find(|(w, _)| w.sheet_id == waiting.sheet) else {
                continue;
            };
            if worksheet.name.starts_with(HOST_SHEETS) {
                continue;
            }
            let by_the_host = |(row, column): &(i32, i32)| {
                let number = worksheet.cell(*row, *column).and_then(|cell| cell.get_formula());
                let text = number.and_then(|f| worksheet.shared_formulas.get(usize::try_from(f).ok()?));
                text.is_some_and(|text| text.starts_with(HOST_SHEETS))
            };
            let cells = waiting.cells.iter();
            let cells = cells.flat_map(|(row, column, rows)| (*row..row + rows).map(|row| (row, *column)));
            let cells: Vec<(i32, i32)> = cells.filter(by_the_host).collect();
            for (row, column) in cells {
                self.set_cell_with_shared_formula(sheet, row, column, waiting.formula as i32)?;
            }
        }
        Ok(())
    }

    /// Gives sheets other names in what the defined names of a sheet say (`of`, its stable id). `called` has
    /// the name that is there and the one to take its place. They change all at once, so two of them can
    /// change places.
    pub(crate) fn names_say(&mut self, of: u32, called: &[(String, String)]) {
        let place = self.defined_name_context();
        let (locale, language) = (self.locale, self.language);
        let now = |says: &str| match called.iter().find(|(was, _)| same(was, says)) {
            Some((_, now)) => now.clone(),
            None => says.to_string(),
        };
        let mut other = false;
        for name in self.workbook.defined_names.iter_mut().filter(|n| n.sheet_id == Some(of)) {
            let mut node = self.parser.parse_with_both_ends(&name.formula, &place);
            let mut changes = false;
            visit(&mut node, &names_a_sheet, &mut |node| {
                let (Node::ReferenceKind { sheet_name: Some(name), .. }
                | Node::RangeKind { sheet_name: Some(name), .. }
                | Node::WrongReferenceKind { sheet_name: Some(name), .. }
                | Node::WrongRangeKind { sheet_name: Some(name), .. }) = node
                else {
                    return;
                };
                let new = match ends(name) {
                    Some((first, last)) => format!("{}:{}", now(first), now(last)),
                    None => now(name),
                };
                changes |= *name != new;
                *name = new;
            });
            if changes {
                name.formula = to_localized_string(&node, &place, locale, language);
                other = true;
            }
        }
        if other {
            self.reset_parsed_structures();
        }
    }
}

/// The formulas of a worksheet that wait, by number, with the cells that hold them.
fn with_cells(worksheet: &Worksheet, waits: Vec<Waits>) -> Vec<WaitingFormula> {
    let waits = waits.into_iter().enumerate().filter(|(_, (at, _))| !at.is_empty());
    let mut out: Vec<WaitingFormula> = waits
        .map(|(number, (at, of))| WaitingFormula { sheet: worksheet.sheet_id, formula: number as u32, at, of, cells: Vec::new() })
        .collect();
    if out.is_empty() {
        return out;
    }
    let places: HashMap<i32, usize> = out.iter().enumerate().map(|(place, w)| (w.formula as i32, place)).collect();
    // By formula and column, the cells that the next one below may go on.
    let mut last: HashMap<(usize, i32), usize> = HashMap::new();
    for (row, column, cell) in worksheet.sheet_data.cells() {
        let Some(place) = cell.get_formula().and_then(|f| places.get(&f).copied()) else { continue };
        let cells = &mut out[place].cells;
        match last.get(&(place, column)).copied().filter(|at| cells[*at].0 + cells[*at].2 == row) {
            Some(at) => cells[at].2 += 1,
            None => {
                last.insert((place, column), cells.len());
                cells.push((row, column, 1));
            }
        }
    }
    out
}
