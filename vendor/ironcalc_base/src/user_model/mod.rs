#![deny(missing_docs)]

mod area_format;
mod autofill;
mod border;
mod border_utils;
mod clipboard;
mod common;
mod conditional_formatting;
pub(crate) mod history;
mod links;
mod merged_cells;
mod named_cell_styles;
mod sequence_detector;
mod steps;
mod ui;
mod undo_redo;

pub use area_format::{AreaLines, FontMore, Script, STACKED};
pub use common::UserModel;

#[cfg(test)]
pub use ui::SelectedView;

pub use clipboard::ClipboardData;
pub use common::BorderArea;
pub use steps::{cells_kept, names_kept, LineChange, StepCell, StepDiffs, StepFootprint, StepFormula, StepKept, StepLines, StepReplayed, StepSheet};
