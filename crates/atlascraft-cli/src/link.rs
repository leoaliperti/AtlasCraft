//! How the desktop app and `atlascraft-cli mcp` find and talk to each other.
//!
//! While the user allows agents, the app serves a `craft_control` channel on loopback and keeps in
//! [`agents_dir`] a token file readable by the user only and a connection file naming the port.

use std::path::PathBuf;

use craft_control::auth;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The one method of the channel: run a tool on the open map.
pub const TOOL_METHOD: &str = "tool";

/// A tool call as sent to the app. Its result is the MCP tool result.
#[derive(Debug, Serialize, Deserialize)]
pub struct ToolCall {
    pub name: String,
    pub args: Value,
    /// The folders given to `atlascraft-cli mcp`, which also confine the app for this call.
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
}

/// Where the connection file, the token and the app's agent setting live.
pub fn agents_dir() -> Option<PathBuf> {
    craft_settings::paths::data_dir("atlascraft").map(|dir| dir.join("agents"))
}

/// AtlasCraft, as the control channel knows it.
pub const APP: auth::App = auth::App {
    name: "AtlasCraft",
    data_dir: agents_dir,
    env: |name| std::env::var_os(format!("ATLASCRAFT_{name}")),
    utc: |seconds| format!("{seconds} s after 1970"),
    default_port: 0,
};
