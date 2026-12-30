//! Calculating the sheets when someone asks to (see `calculation.rs` of the crate).

use anyhow::{bail, Result};

use super::Sheets;
use crate::calculation::{CalculationOptions, CalculationState};

impl Sheets {
    pub fn calculation(&self) -> CalculationState {
        CalculationState { options: self.calculation.into(), pending: self.model.as_ref().is_some_and(|m| m.calculation_pending()) }
    }

    /// As it was stored; calculates nothing.
    pub(crate) fn restore_calculation(&mut self, state: CalculationState) {
        self.calculation = state.options.into();
        self.attach();
        if let Some(m) = self.model.as_mut() {
            m.set_calculation_pending(state.pending);
        }
    }

    /// Calculate every formula of the sheets, or those of one.
    pub fn calculate(&mut self, sheet: Option<u32>) -> Result<()> {
        if let Some(sheet) = sheet {
            self.check_index(sheet)?;
        }
        if self.model.is_none() {
            return Ok(());
        }
        let m = self.model_mut()?;
        match sheet {
            Some(sheet) => m.calculate_sheet(sheet),
            None => m.calculate_now(),
        }
        if let Some(reason) = m.evaluation_stopped() {
            bail!(crate::limits::TooLarge(format!("the sheets were not calculated: {reason}")));
        }
        Ok(())
    }

    /// Say that results may be out of date.
    pub(crate) fn leave_pending(&mut self) {
        if let Some(m) = self.model.as_mut() {
            m.set_calculation_pending(true);
        }
    }

    /// Calculate as `options` say from now on, and everything once unless that is by hand.
    pub(crate) fn set_calculation(&mut self, options: CalculationOptions) -> Result<()> {
        let before = std::mem::replace(&mut self.calculation, options.into());
        self.changes += 1;
        self.attach();
        // By hand, only what may go round now, or no longer, needs calculating.
        if !options.manual || before.iterate != options.iterate {
            self.calculate(None)?;
        }
        Ok(())
    }
}
