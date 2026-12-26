//! Following the clock of the computer (Alephgrid patch).

use crate::{tz::Tz, UserModel};

impl UserModel<'_> {
    /// Take `timezone` for `TODAY` and `NOW` without a step in the history. Nothing is worked out
    /// again here: the caller knows whether a formula uses them.
    pub fn follow_timezone(&mut self, timezone: &str) -> Result<(), String> {
        if self.model.workbook.settings.tz != timezone {
            self.model.tz = Tz::parse(timezone)?;
            self.model.workbook.settings.tz = timezone.to_string();
        }
        Ok(())
    }
}
