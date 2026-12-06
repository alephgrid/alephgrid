//! BigQuery as a change target: not built yet (the next commit fills it in).

use std::path::Path;

use anyhow::{bail, Result};

use alephgrid_core::sources::WritebackRows;
use alephgrid_core::SourceLink;

use super::connectors::{Bearer, Cred, RemoteRead, RemoteTable};
use super::lake::LakeConfig;
use super::postgres::SourceEntry;
use super::targets::{ChangeTarget, CommitStatus, Intent, TargetCommit, TargetPreview, TargetShape};

pub const MAX_ROWS: u64 = 1;
pub const SCOPE: &str = "https://www.googleapis.com/auth/bigquery";

pub fn project_ok(_p: &str) -> Result<()> {
    Ok(())
}

pub async fn federated_token(_t: &str, _p: &str, _i: Option<&str>) -> Result<zeroize::Zeroizing<String>> {
    bail!("not built yet")
}

pub struct Client;

impl Client {
    pub async fn new(_config: &LakeConfig, _bearer: Bearer) -> Result<Client> {
        bail!("not built yet")
    }
    pub async fn list(&mut self) -> Result<Vec<SourceEntry>> {
        bail!("not built yet")
    }
    pub async fn describe(&mut self, _schema: &str, _table: &str) -> Result<RemoteTable> {
        bail!("not built yet")
    }
    pub async fn read(&mut self, _t: &RemoteTable, _out: &Path) -> Result<RemoteRead> {
        bail!("not built yet")
    }
}

pub struct BigQueryTarget;

impl BigQueryTarget {
    pub fn new(_cred: Cred, _link: SourceLink, _local: Vec<String>) -> BigQueryTarget {
        BigQueryTarget
    }
}

impl ChangeTarget for BigQueryTarget {
    fn kind(&self) -> &'static str {
        "bigquery"
    }
    async fn describe(&mut self) -> Result<TargetShape> {
        bail!("not built yet")
    }
    async fn preview(&mut self, _rows: &WritebackRows) -> Result<TargetPreview> {
        bail!("not built yet")
    }
    async fn applied(&mut self, _w: &str, _c: &str) -> Result<Option<String>> {
        bail!("not built yet")
    }
    async fn status(&mut self, _id: &str) -> Result<CommitStatus> {
        bail!("not built yet")
    }
    async fn apply(&mut self, _rows: &WritebackRows, _r: Option<&str>, _i: &mut Intent<'_>) -> Result<TargetCommit> {
        bail!("not built yet")
    }
}
