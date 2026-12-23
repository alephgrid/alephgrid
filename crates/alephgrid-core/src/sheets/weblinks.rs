//! Links on ordinary cells: to an address on the web, an e-mail address, or a place in the
//! workbook (`#Sheet!A1`). The sheet engine keeps them with the cell, moves them along, undoes
//! them and writes them to files; this decides what may be a target. Nothing here opens one:
//! a person does, in the browser.

use anyhow::{anyhow, bail, Result};
use ironcalc::base::types::Link;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{CellArea, Sheets, StylePatch};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct CellLink {
    pub row: u32,
    pub column: u32,
    /// An address, or `#` and a place in this workbook.
    pub target: String,
    /// Made by a formula (`HYPERLINK`): change the formula, not the link.
    pub computed: bool,
}

/// An address a browser may be sent to. Everything else (`javascript:`, `file:`, `data:`) is
/// neither set nor listed, also when a file brought it.
fn web_address(target: &str) -> bool {
    let lower = target.to_ascii_lowercase();
    ["http://", "https://", "mailto:"].iter().any(|s| lower.strip_prefix(s).is_some_and(|rest| !rest.is_empty())) && !target.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// Take out the links of a file that run code. They are never shown here, and an export must
/// not hand them on.
pub(super) fn drop_script_links(workbook: &mut ironcalc::base::types::Workbook) {
    for ws in &mut workbook.worksheets {
        ws.links.retain(|_, l| match l {
            Link::External { target, .. } => {
                let plain: String = target.chars().filter(|c| !c.is_control() && !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
                !["javascript:", "vbscript:", "data:"].iter().any(|s| plain.starts_with(s))
            }
            Link::Internal { .. } => true,
        });
    }
}

impl Sheets {
    /// The addresses outside the workbook that cells link to, on every sheet. Links that a
    /// formula makes are not among them.
    pub fn outside_links(&self) -> std::collections::HashSet<String> {
        let Ok(m) = self.model() else { return Default::default() };
        m.get_model().workbook.worksheets.iter().flat_map(|w| w.links.values()).filter_map(|l| match l {
            Link::External { target, .. } => Some(target.clone()),
            Link::Internal { .. } => None,
        }).collect()
    }

    pub fn cell_links(&self, index: u32) -> Result<Vec<CellLink>> {
        self.check_index(index)?;
        Ok(self.model()?.get_links_list(index).map_err(|e| anyhow!(e))?.into_iter().filter_map(|l| {
            let target = match l.link {
                Link::External { target, .. } => web_address(&target).then_some(target)?,
                Link::Internal { location, .. } => format!("#{location}"),
            };
            Some(CellLink { row: l.row as u32 - 1, column: l.column as u32 - 1, target, computed: l.dynamic })
        }).collect())
    }

    /// Link a cell, and write `text` in it when given. An empty target takes the link off.
    pub fn set_cell_link(&mut self, index: u32, row: u32, column: u32, target: &str, text: Option<&str>) -> Result<()> {
        let a = CellArea { row, column, rows: 1, columns: 1 };
        self.check_index(index)?;
        a.check("link")?;
        let (r, c) = (row as i32 + 1, column as i32 + 1);
        let target = target.trim();
        if target.is_empty() {
            if self.model()?.get_cell_link(index, r, c).map_err(|e| anyhow!(e))?.is_none() {
                bail!("this cell has no link of its own; one made by a formula goes with the formula");
            }
            self.model_mut()?.delete_cell_link(index, r, c).map_err(|e| anyhow!(e))?;
            self.record(1);
            return self.set_style(index, a, &StylePatch { u: Some(false), color: Some(String::new()), ..Default::default() });
        }
        if target.len() > 2_000 {
            bail!("a link takes at most 2,000 characters");
        }
        let link = match target.strip_prefix('#') {
            Some(place) if !place.trim().is_empty() => Link::Internal { location: place.trim().to_string(), tooltip: None },
            None if web_address(target) => Link::External { target: target.to_string(), tooltip: None },
            _ => bail!("a link starts with https://, http:// or mailto:, or is # and a place in this workbook, for example #Sheet1!A1"),
        };
        let before = self.model()?.get_cell_link(index, r, c).map_err(|e| anyhow!(e))?;
        // A text that would be read as a formula stays a text.
        let text = text.map(str::trim).filter(|t| !t.is_empty()).map(|t| if t.starts_with('=') { format!("'{t}") } else { t.to_string() });
        if before.as_ref() == Some(&link) && text.is_none() {
            return Ok(());
        }
        self.model_mut()?.set_cell_link(index, r, c, link, text.as_deref()).map_err(|e| anyhow!(e))?;
        self.record(1);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_and_mail_addresses_are_followed() {
        assert!(web_address("https://example.com/a?b=1#c") && web_address("MAILTO:a@example.com"));
        for bad in ["javascript:alert(1)", " https://x", "https://", "file:///etc/passwd", "data:text/html,x", "java\nscript:x", "//example.com"] {
            assert!(!web_address(bad), "{bad}");
        }
    }
}
