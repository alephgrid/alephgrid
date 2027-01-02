//! Alephgrid server: HTTP API, WebSocket protocol and workbook registry. The `alephgrid`
//! binary (`main.rs`) is a thin CLI around [`run`]; tests start the same router in-process.

pub mod auth;
pub mod backup;
pub mod calculate;
pub mod client;
pub mod cluster;
pub mod controls_report;
pub mod data_folder;
pub mod diagnostics;
pub mod governance;
pub mod health;
pub mod http;
pub mod integrations;
pub mod kept;
pub mod library;
pub mod mcp;
pub mod offsite;
pub mod metrics;
pub mod names;
pub mod openapi;
pub mod ops;
mod overtime;
pub mod preview;
pub mod protocol;
pub mod python;
pub mod quota;
#[cfg(feature = "realms")]
pub mod realms;
pub mod reserve;
pub mod runtime;
pub mod sched;
pub mod state;
pub mod tls;
pub mod templates;
pub mod tour;
pub mod wrap;
pub mod ws;
