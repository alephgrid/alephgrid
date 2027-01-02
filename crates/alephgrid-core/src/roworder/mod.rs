//! Where the rows of a table stand.
//!
//! Display order is the order of `_rf_ord`. A table whose rows were only ever appended is
//! *dense*: row `p` has `_rf_ord = p × ORD_GAP`, so a position is arithmetic and a window
//! is a zone-map-pruned range scan. Otherwise a [`PosIndex`] splits the order into chunks
//! of about 65,536 rows, each identified by its lowest `_rf_ord`; finding position `p`
//! is a binary search over chunk counts plus one `LIMIT 1 OFFSET k` query inside one
//! chunk. Inserts and deletes update chunk counts; nothing renumbers the table.

mod build;
mod position;

#[cfg(test)]
pub(crate) use build::{count_statement, statements_run};
pub(crate) use position::PosIndex;

fn out_of_date(table: &str) -> anyhow::Error {
    anyhow::anyhow!("position index of {table:?} is out of date")
}
