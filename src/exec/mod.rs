//! JSON コマンド実行と DNS 診断。

mod runner;
mod sync_api;
mod ws_api;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub use runner::{run_streaming, run_sync, ExecLimits};

#[derive(Debug, Clone, Deserialize)]
pub struct ExecRequest {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub shell: bool,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: Option<HashMap<String, String>>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ExecResponse {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub truncated: bool,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsServerEvent {
    Stdout {
        data: String,
    },
    Stderr {
        data: String,
    },
    Exit {
        exit_code: i32,
        timed_out: bool,
        duration_ms: u64,
    },
    Error {
        message: String,
    },
}

pub fn json_error(status: u16, message: &str) -> veil::api::Response {
    veil::api::Response::json(&serde_json::json!({ "error": message })).status(status)
}
