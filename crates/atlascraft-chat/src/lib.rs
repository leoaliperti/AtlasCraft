//! The chat of AtlasCraft: it drives an agent CLI the user installed and signed in to.
//!
//! AtlasCraft never reads, asks for or stores credentials. Signing in happens in the official
//! CLI: [`Provider::login_command`] only names the command to run in a terminal.
//!
//! A [`ChatSession`] is polled for [`Event`]s. Claude Code, Codex and opencode are supported.

mod claude;
mod codex;
mod find;
mod opencode;
mod process;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

/// The agent CLIs the chat can drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Claude,
    Codex,
    OpenCode,
}

/// A model a provider offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    /// What [`Options::model`] and [`ChatSession::set_model`] take.
    pub id: String,
    pub name: String,
}

impl Provider {
    pub const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::OpenCode];

    /// The name of the product.
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::OpenCode => "opencode",
        }
    }

    /// The models to choose from. For Codex and opencode this asks the CLI and blocks while it
    /// starts.
    pub fn models(self, program: &Path, folder: &Path) -> Result<Vec<ModelChoice>, ChatError> {
        match self {
            // Claude Code takes these aliases and has no command that lists them.
            Self::Claude => Ok(["Opus", "Sonnet", "Haiku"]
                .map(|name| ModelChoice {
                    id: name.to_lowercase(),
                    name: name.to_owned(),
                })
                .into()),
            Self::Codex => codex::models(program, folder),
            Self::OpenCode => opencode::models(program, folder),
        }
    }

    /// The installed CLI: from `PATH`, else from the usual install folders.
    pub fn find(self) -> Option<PathBuf> {
        match self {
            Self::Claude => find::program("claude"),
            Self::Codex => find::program("codex"),
            Self::OpenCode => find::program("opencode"),
        }
    }

    /// The official sign-in command, for the app to run in a terminal the user sees.
    pub fn login_command(self, program: &Path) -> CommandLine {
        match self {
            Self::Claude => claude::login_command(program),
            Self::Codex => codex::login_command(program),
            Self::OpenCode => opencode::login_command(program),
        }
    }

    /// Asks the CLI whether it is signed in. This blocks while the CLI starts. The CLI runs in
    /// `folder`, as for [`Options::folder`].
    pub fn logged_in(self, program: &Path, folder: &Path) -> Result<bool, ChatError> {
        match self {
            Self::Claude => claude::logged_in(program, folder),
            Self::Codex => codex::logged_in(program, folder),
            Self::OpenCode => opencode::logged_in(program, folder),
        }
    }

    /// Starts a conversation. Nothing is sent to the model before [`ChatSession::send`].
    pub fn start(self, options: Options) -> Result<Box<dyn ChatSession>, ChatError> {
        match self {
            Self::Claude => Ok(Box::new(claude::Claude::start(options)?)),
            Self::Codex => Ok(Box::new(codex::Codex::start(options)?)),
            Self::OpenCode => Ok(Box::new(opencode::OpenCode::start(options)?)),
        }
    }
}

/// A program and its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLine {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

/// An MCP server the agent starts over stdin and stdout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    pub name: String,
    pub program: PathBuf,
    pub args: Vec<String>,
}

impl McpServer {
    /// `atlascraft-cli mcp`, confined to the given folders. It works on the map of the open
    /// window while the user allows agents there.
    pub fn atlascraft(
        cli: PathBuf,
        read: &[PathBuf],
        write: &[PathBuf],
    ) -> Result<Self, ChatError> {
        let mut args = vec!["mcp".to_owned()];
        for (flag, roots) in [
            ("--automation-read-root", read),
            ("--automation-write-root", write),
        ] {
            for root in roots {
                let text = root
                    .to_str()
                    .ok_or_else(|| ChatError::NotUnicode(root.clone()))?;
                args.extend([flag.to_owned(), text.to_owned()]);
            }
        }
        Ok(Self {
            name: "atlascraft".to_owned(),
            program: cli,
            args,
        })
    }
}

/// Called from a background thread after each new event, for example to repaint.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// How to start a conversation.
#[derive(Clone)]
pub struct Options {
    /// The CLI, usually from [`Provider::find`].
    pub program: PathBuf,
    /// Folder the agent works in. The CLI also loads the settings found there, without asking
    /// whether the folder is trusted, so it must be a folder of the user's own.
    pub folder: PathBuf,
    /// Model name or alias; `None` keeps the CLI's default.
    pub model: Option<String>,
    /// When set, the only MCP server the agent gets.
    pub mcp: Option<McpServer>,
    pub waker: Option<Waker>,
}

/// The user's answer to [`Event::PermissionRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    /// The reason is told to the agent.
    Deny(String),
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnOutcome {
    Completed,
    /// Stopped by [`ChatSession::interrupt`].
    Interrupted,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The CLI reported its session. It does so once a turn begins.
    Started {
        session_id: String,
        model: String,
        /// MCP servers that did not connect: the agent lacks their tools.
        failed_servers: Vec<String>,
    },
    TextDelta(String),
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        failed: bool,
    },
    /// The agent waits until [`ChatSession::answer`] is called with this `id`.
    PermissionRequest {
        id: String,
        tool: String,
        input: Value,
    },
    /// The agent no longer waits for this request.
    PermissionCancelled {
        id: String,
    },
    /// The CLI confirmed [`ChatSession::set_model`].
    ModelChanged(String),
    TurnEnd(TurnOutcome),
    /// The CLI has no usable sign-in: offer [`Provider::login_command`].
    NotLoggedIn,
    Error(String),
    /// The CLI process ended; the session is over. `error` is set unless it ended cleanly.
    Exited {
        error: Option<String>,
    },
}

/// One conversation with an agent.
pub trait ChatSession: Send {
    fn send(&mut self, text: &str) -> Result<(), ChatError>;
    fn answer(&mut self, id: &str, decision: Decision) -> Result<(), ChatError>;
    /// Stops the current turn; the session stays usable.
    fn interrupt(&mut self) -> Result<(), ChatError>;
    fn set_model(&mut self, model: &str) -> Result<(), ChatError>;
    /// The next event, waiting at most `timeout`; zero only looks.
    fn next_event(&mut self, timeout: Duration) -> Option<Event>;
    /// Ends the conversation and the CLI process. Dropping the session does the same.
    fn stop(&mut self);
}

#[derive(Debug, thiserror::Error)]
pub enum ChatError {
    #[error("cannot run {program}: {source}")]
    Start {
        program: PathBuf,
        source: std::io::Error,
    },
    #[error("cannot talk to the agent: {0}")]
    Io(#[from] std::io::Error),
    #[error("the session has ended")]
    Ended,
    #[error("no permission request {0} is waiting")]
    UnknownRequest(String),
    #[error("{0} is not valid Unicode")]
    NotUnicode(PathBuf),
}
