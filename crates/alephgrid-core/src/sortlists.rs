//! The person's own lists to sort by, kept with the workbook: `Low, Medium, High`. (The days of
//! the week and the months are lists that every workbook has; the client knows them.)

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheets::MAX_LIST;
use crate::storage;
use crate::workbook::{Reader, Workbook};

const KEY: &str = "sort_lists";
/// Most lists of a workbook, and the longest value of one.
const MAX_LISTS: usize = 50;
const MAX_VALUE: usize = 200;

/// Values in the order they sort.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SortList {
    pub values: Vec<String>,
}

impl Reader {
    /// The workbook's own lists, oldest first.
    pub fn sort_lists(&self) -> Result<Vec<SortList>> {
        Ok(storage::meta_get(&self.conn, KEY)?.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default())
    }
}

impl Workbook {
    /// Replace the workbook's own lists.
    pub fn set_sort_lists(&mut self, lists: Vec<SortList>) -> Result<()> {
        if lists.len() > MAX_LISTS {
            bail!("a workbook keeps at most {MAX_LISTS} lists; delete one first");
        }
        let mut kept: Vec<SortList> = Vec::new();
        for l in lists {
            let mut values: Vec<String> = Vec::new();
            for v in l.values.iter().map(|v| v.trim()).filter(|v| !v.is_empty()) {
                if v.chars().count() > MAX_VALUE || v.chars().any(char::is_control) {
                    bail!("a value of a list is one line of at most {MAX_VALUE} characters");
                }
                if !values.iter().any(|x| x.to_lowercase() == v.to_lowercase()) {
                    values.push(v.to_string());
                }
            }
            if values.len() < 2 || values.len() > MAX_LIST {
                bail!("a list has from 2 to {MAX_LIST} different values");
            }
            let list = SortList { values };
            if !kept.contains(&list) {
                kept.push(list);
            }
        }
        let json = serde_json::to_string(&kept)?;
        self.mutating("set_sort_lists", None, |wb| storage::meta_set(&wb.conn, KEY, &json))
    }
}
