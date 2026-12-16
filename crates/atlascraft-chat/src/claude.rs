//! Claude Code in streaming JSON mode: one JSON object per line in both directions.
//!
//! The flags are those of `claude --help`. The control messages (permissions, interrupt, model)
//! follow the official Claude Agent SDK, which speaks them to the same CLI.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::{ChatError, ChatSession, CommandLine, Decision, Event, Options, TurnOutcome};

/// How long the CLI gets to end by itself after its input is closed.
const STOP_GRACE: Duration = Duration::from_secs(2);
/// How many of the last lines of stderr explain a failed exit.
const STDERR_LINES: usize = 8;

pub(crate) fn login_command(program: &Path) -> CommandLine {
    CommandLine {
        program: program.to_owned(),
        args: vec!["auth".into(), "login".into()],
    }
}

/// `claude auth status` exits with 0 when signed in and 1 when not. Its output names the
/// account, so it is discarded unread.
pub(crate) fn logged_in(program: &Path, folder: &Path) -> Result<bool, ChatError> {
    let status = Command::new(program)
        .args(["auth", "status"])
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|source| ChatError::Start {
            program: program.to_owned(),
            source,
        })?;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(std::io::Error::other(format!("`auth status` ended with {status}")).into()),
    }
}

/// What the session and its reading thread both use.
#[derive(Default)]
struct Shared {
    input: Mutex<Option<ChildStdin>>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Inputs of the unanswered permission requests, which an approval sends back.
    permissions: HashMap<String, Value>,
    /// Models asked for and not yet confirmed, by request id.
    models: HashMap<String, String>,
    interrupted: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn write(&self, message: &Value) -> Result<(), ChatError> {
        let mut input = lock(&self.input);
        let input = input.as_mut().ok_or(ChatError::Ended)?;
        writeln!(input, "{message}")?;
        input.flush()?;
        Ok(())
    }
}

pub(crate) struct Claude {
    child: Child,
    shared: Arc<Shared>,
    events: Receiver<Event>,
    reader: Option<JoinHandle<()>>,
    requests: u64,
}

fn arguments(options: &Options) -> Vec<String> {
    let mut args: Vec<String> = [
        "--print",
        "--input-format=stream-json",
        "--output-format=stream-json",
        "--verbose",
        "--include-partial-messages",
        // Permission questions come to us, whatever mode the user's settings choose.
        "--permission-prompt-tool=stdio",
        "--permission-mode=manual",
    ]
    .map(str::to_owned)
    .into();
    if let Some(model) = &options.model {
        args.push(format!("--model={model}"));
    }
    if let Some(server) = &options.mcp {
        let mut servers = serde_json::Map::new();
        servers.insert(
            server.name.clone(),
            json!({
                "type": "stdio",
                "command": server.program.to_string_lossy(),
                "args": server.args,
            }),
        );
        args.push("--mcp-config".to_owned());
        args.push(json!({ "mcpServers": servers }).to_string());
        args.push("--strict-mcp-config".to_owned());
    }
    args
}

impl Claude {
    pub(crate) fn start(options: Options) -> Result<Self, ChatError> {
        let failed = |source| ChatError::Start {
            program: options.program.clone(),
            source,
        };
        let mut child = Command::new(&options.program)
            .args(arguments(&options))
            .current_dir(&options.folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(failed)?;
        let shared = Arc::new(Shared {
            input: Mutex::new(child.stdin.take()),
            state: Mutex::default(),
        });
        let (sender, events) = channel();
        let stderr = child.stderr.take();
        let stdout = child.stdout.take();
        let mut session = Self {
            child,
            shared: Arc::clone(&shared),
            events,
            reader: None,
            requests: 0,
        };
        let (Some(stdout), Some(stderr)) = (stdout, stderr) else {
            return Err(failed(std::io::Error::other("no pipes to the process")));
        };
        let errors = thread::spawn(move || last_lines(stderr));
        let waker = options.waker.clone();
        session.reader = Some(thread::spawn(move || {
            let emit = |event| {
                // The receiver is gone only when the session is being dropped.
                let _ = sender.send(event);
                if let Some(waker) = &waker {
                    waker();
                }
            };
            read(stdout, &shared, &sender, &emit);
            let error = errors.join().unwrap_or_default();
            emit(Event::Exited {
                error: (!error.is_empty()).then_some(error),
            });
        }));
        session.request(json!({"subtype": "initialize", "hooks": null}))?;
        Ok(session)
    }

    fn request(&mut self, request: Value) -> Result<String, ChatError> {
        self.requests += 1;
        let id = format!("atlascraft_{}", self.requests);
        self.shared.write(&json!({
            "type": "control_request",
            "request_id": id,
            "request": request,
        }))?;
        Ok(id)
    }
}

impl ChatSession for Claude {
    fn send(&mut self, text: &str) -> Result<(), ChatError> {
        lock(&self.shared.state).interrupted = false;
        self.shared.write(&json!({
            "type": "user",
            "message": {"role": "user", "content": text},
            "parent_tool_use_id": null,
            "session_id": "default",
        }))
    }

    fn answer(&mut self, id: &str, decision: Decision) -> Result<(), ChatError> {
        let input = lock(&self.shared.state)
            .permissions
            .remove(id)
            .ok_or_else(|| ChatError::UnknownRequest(id.to_owned()))?;
        let response = match decision {
            Decision::Allow => json!({"behavior": "allow", "updatedInput": input}),
            Decision::Deny(reason) => {
                // The API refuses an empty error result.
                let message = match reason.trim() {
                    "" => "The user denied this.",
                    reason => reason,
                };
                json!({"behavior": "deny", "message": message})
            }
        };
        self.shared.write(&json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": id, "response": response},
        }))
    }

    fn interrupt(&mut self) -> Result<(), ChatError> {
        lock(&self.shared.state).interrupted = true;
        self.request(json!({"subtype": "interrupt"}))?;
        Ok(())
    }

    fn set_model(&mut self, model: &str) -> Result<(), ChatError> {
        // The lock is held so that the confirmation cannot be read before it is expected.
        let shared = Arc::clone(&self.shared);
        let mut state = lock(&shared.state);
        let id = self.request(json!({"subtype": "set_model", "model": model}))?;
        state.models.insert(id, model.to_owned());
        Ok(())
    }

    fn next_event(&mut self, timeout: Duration) -> Option<Event> {
        self.events.recv_timeout(timeout).ok()
    }

    fn stop(&mut self) {
        // Closing the input asks the CLI to end.
        lock(&self.shared.input).take();
        let deadline = Instant::now() + STOP_GRACE;
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        if matches!(self.child.try_wait(), Ok(None)) {
            // Nothing more can be done if the process cannot be killed or waited for.
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        // The reader is not joined: a process the CLI started may still hold its output.
        self.reader.take();
    }
}

impl Drop for Claude {
    fn drop(&mut self) {
        self.stop();
    }
}

fn last_lines(stream: impl Read) -> String {
    let mut reader = BufReader::new(stream);
    let mut lines = VecDeque::new();
    let mut line = Vec::new();
    while matches!(reader.read_until(b'\n', &mut line), Ok(read) if read > 0) {
        if lines.len() == STDERR_LINES {
            lines.pop_front();
        }
        lines.push_back(String::from_utf8_lossy(&line).into_owned());
        line.clear();
    }
    lines.into_iter().collect::<String>().trim().to_owned()
}

fn read(stdout: impl Read, shared: &Shared, sender: &Sender<Event>, emit: &impl Fn(Event)) {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => return,
            Ok(_) => {}
            Err(error) => {
                let _ = sender.send(Event::Error(format!("cannot read from the agent: {error}")));
                return;
            }
        }
        // Lines that are not JSON are notices of the CLI and carry nothing for the chat.
        if let Ok(message) = serde_json::from_slice(&line) {
            handle(&message, shared, emit);
        }
    }
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

fn blocks(message: &Value) -> impl Iterator<Item = &Value> {
    message["message"]["content"]
        .as_array()
        .into_iter()
        .flatten()
}

fn handle(message: &Value, shared: &Shared, emit: &impl Fn(Event)) {
    // Text of subagents is theirs, not an answer to the user; their tool calls are shown.
    let main = message["parent_tool_use_id"].is_null();
    match message["type"].as_str() {
        Some("system") if message["subtype"] == "init" => {
            let failed_servers = message["mcp_servers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|server| server["status"] == "failed")
                .map(|server| text(server, "name"))
                .collect();
            emit(Event::Started {
                session_id: text(message, "session_id"),
                model: text(message, "model"),
                failed_servers,
            });
        }
        Some("stream_event") if main => {
            let delta = &message["event"]["delta"];
            if delta["type"] == "text_delta" {
                emit(Event::TextDelta(text(delta, "text")));
            }
        }
        Some("assistant") => {
            match message["error"].as_str() {
                Some("authentication_failed") => emit(Event::NotLoggedIn),
                Some(kind) => {
                    let detail: String = blocks(message)
                        .filter_map(|block| block["text"].as_str())
                        .collect();
                    emit(Event::Error(format!("{kind}: {detail}")));
                }
                None => {}
            }
            for block in blocks(message).filter(|block| block["type"] == "tool_use") {
                emit(Event::ToolUse {
                    id: text(block, "id"),
                    name: text(block, "name"),
                    input: block["input"].clone(),
                });
            }
        }
        Some("user") => {
            for block in blocks(message).filter(|block| block["type"] == "tool_result") {
                emit(Event::ToolResult {
                    id: text(block, "tool_use_id"),
                    failed: block["is_error"] == true,
                });
            }
        }
        Some("result") => {
            let interrupted = std::mem::take(&mut lock(&shared.state).interrupted);
            let failed = message["is_error"] == true || message["subtype"] != "success";
            let outcome = match (failed, interrupted) {
                (false, _) => TurnOutcome::Completed,
                (true, true) => TurnOutcome::Interrupted,
                (true, false) => TurnOutcome::Failed(
                    message["result"]
                        .as_str()
                        .or(message["subtype"].as_str())
                        .unwrap_or_default()
                        .to_owned(),
                ),
            };
            emit(Event::TurnEnd(outcome));
        }
        Some("control_request") => ask(message, shared, emit),
        Some("control_cancel_request") => {
            let id = text(message, "request_id");
            if lock(&shared.state).permissions.remove(&id).is_some() {
                emit(Event::PermissionCancelled { id });
            }
        }
        Some("control_response") => {
            let response = &message["response"];
            let model = lock(&shared.state)
                .models
                .remove(&text(response, "request_id"));
            if response["subtype"] == "error" {
                emit(Event::Error(text(response, "error")));
            } else if let Some(model) = model {
                emit(Event::ModelChanged(model));
            }
        }
        _ => {}
    }
}

/// A question of the CLI to us. All it cannot do without is answered, so it never hangs.
fn ask(message: &Value, shared: &Shared, emit: &impl Fn(Event)) {
    let id = text(message, "request_id");
    let request = &message["request"];
    if request["subtype"] == "can_use_tool" {
        let input = request["input"].clone();
        lock(&shared.state)
            .permissions
            .insert(id.clone(), input.clone());
        emit(Event::PermissionRequest {
            id,
            tool: text(request, "tool_name"),
            input,
        });
    } else {
        let refusal = json!({
            "type": "control_response",
            "response": {
                "subtype": "error",
                "request_id": id,
                "error": "not supported by AtlasCraft",
            },
        });
        if let Err(error) = shared.write(&refusal) {
            emit(Event::Error(error.to_string()));
        }
    }
}
