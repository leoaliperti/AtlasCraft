//! Codex as `codex app-server`: one JSON-RPC message per line in both directions.
//!
//! The messages are those of `codex app-server generate-json-schema` (codex-cli 0.178.0).

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::process::{end, last_lines, lock};
use crate::{
    ChatError, ChatSession, CommandLine, Decision, Event, McpServer, ModelChoice, Options,
    TurnOutcome,
};

/// Longest wait for the model list.
const MODELS_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) fn login_command(program: &Path) -> CommandLine {
    CommandLine {
        program: program.to_owned(),
        args: vec!["login".into()],
    }
}

fn failed_to_start(program: &Path) -> impl Fn(std::io::Error) -> ChatError {
    |source| ChatError::Start {
        program: program.to_owned(),
        source,
    }
}

/// `codex login status` exits with 0 when signed in and 1 when not. Its output can describe the
/// account, so it is discarded unread.
pub(crate) fn logged_in(program: &Path, folder: &Path) -> Result<bool, ChatError> {
    let status = Command::new(program)
        .args(["login", "status"])
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(failed_to_start(program))?;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(std::io::Error::other(format!("`login status` ended with {status}")).into()),
    }
}

/// The names of the MCP servers of the user's own configuration.
fn configured_servers(program: &Path, folder: &Path) -> Result<Vec<String>, ChatError> {
    let output = Command::new(program)
        .args(["mcp", "list", "--json"])
        .current_dir(folder)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(failed_to_start(program))?;
    let unreadable = || std::io::Error::other("cannot list the MCP servers of Codex");
    if !output.status.success() {
        return Err(unreadable().into());
    }
    // Only the names are kept: the rest may hold the secrets of those servers.
    let list: Value = serde_json::from_slice(&output.stdout).map_err(|_| unreadable())?;
    list.as_array()
        .ok_or_else(unreadable)?
        .iter()
        .map(|server| {
            let name = server["name"].as_str().ok_or_else(unreadable)?;
            Ok(name.to_owned())
        })
        .collect()
}

/// A configuration override. A JSON string or list of strings reads the same as TOML.
fn setting(args: &mut Vec<String>, key: &str, value: &Value) {
    args.push("-c".to_owned());
    args.push(format!("{key}={value}"));
}

/// The arguments that leave the agent `server` as its only MCP server. Plugins and apps bring
/// tools of their own, so they are off too.
fn arguments(server: &McpServer, others: &[String]) -> Vec<String> {
    let mut args: Vec<String> = ["app-server", "--disable", "apps", "--disable", "plugins"]
        .map(str::to_owned)
        .into();
    for other in others.iter().filter(|other| **other != server.name) {
        setting(
            &mut args,
            &format!("mcp_servers.{other}.enabled"),
            &json!(false),
        );
    }
    let key = format!("mcp_servers.{}", server.name);
    let program = json!(server.program.to_string_lossy());
    setting(&mut args, &format!("{key}.command"), &program);
    setting(&mut args, &format!("{key}.args"), &json!(server.args));
    // Every call of a map tool is asked to the user.
    let mode = json!("prompt");
    setting(
        &mut args,
        &format!("{key}.default_tools_approval_mode"),
        &mode,
    );
    args
}

fn handshake() -> Value {
    json!({
        "id": "initialize",
        "method": "initialize",
        "params": {
            "clientInfo": {
                "name": "atlascraft",
                "title": "AtlasCraft",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "capabilities": null,
        },
    })
}

/// Asks a short-lived app server which models it offers.
pub(crate) fn models(program: &Path, folder: &Path) -> Result<Vec<ModelChoice>, ChatError> {
    let mut child = Command::new(program)
        .arg("app-server")
        .current_dir(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(failed_to_start(program))?;
    let result = ask_models(&mut child);
    child.stdin.take();
    end(&mut child);
    result
}

fn ask_models(child: &mut Child) -> Result<Vec<ModelChoice>, ChatError> {
    let (Some(input), Some(output)) = (child.stdin.as_mut(), child.stdout.take()) else {
        return Err(std::io::Error::other("no pipes to the process").into());
    };
    let (sender, lines) = channel();
    thread::spawn(move || {
        for line in BufReader::new(output).split(b'\n').map_while(Result::ok) {
            if let Ok(message) = serde_json::from_slice::<Value>(&line)
                && sender.send(message).is_err()
            {
                return;
            }
        }
    });
    for message in [
        handshake(),
        json!({"method": "initialized"}),
        json!({"id": "models", "method": "model/list", "params": {}}),
    ] {
        writeln!(input, "{message}")?;
    }
    input.flush()?;
    let deadline = Instant::now() + MODELS_TIMEOUT;
    loop {
        let message = lines
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| std::io::Error::other("Codex did not list its models"))?;
        if message["id"] != "models" {
            continue;
        }
        if let Some(error) = message["error"]["message"].as_str() {
            return Err(std::io::Error::other(error.to_owned()).into());
        }
        return Ok(message["result"]["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|model| model["hidden"] != true)
            .map(|model| ModelChoice {
                id: text(model, "model"),
                name: text(model, "displayName"),
            })
            .collect());
    }
}

/// An approval the server waits for.
struct Pending {
    /// The JSON-RPC id, sent back as it came.
    id: Value,
    method: String,
    /// The permissions an approval grants.
    permissions: Value,
}

#[derive(Default)]
struct State {
    /// Set once the server has started the thread.
    thread: Option<String>,
    turn: Option<String>,
    /// A message waiting for the thread.
    queued: Option<String>,
    interrupted: bool,
    /// The model for the next turns, and whether the server has yet to confirm it.
    model: Option<String>,
    model_changed: bool,
    model_in_use: String,
    server_failed: bool,
    /// By the id given to [`Event::PermissionRequest`].
    pending: HashMap<String, Pending>,
    /// Running tool items, which approval requests refer to.
    items: HashMap<String, Value>,
    /// Ids of the items reported as tool calls.
    tools: HashSet<String>,
    requests: u64,
}

/// What the session and its reading thread both use.
#[derive(Default)]
struct Shared {
    input: Mutex<Option<ChildStdin>>,
    state: Mutex<State>,
    server: String,
}

impl Shared {
    fn write(&self, message: &Value) -> Result<(), ChatError> {
        let mut input = lock(&self.input);
        let input = input.as_mut().ok_or(ChatError::Ended)?;
        writeln!(input, "{message}")?;
        input.flush()?;
        Ok(())
    }

    fn start_turn(&self, state: &mut State, thread: &str, message: &str) -> Result<(), ChatError> {
        state.requests += 1;
        let mut params = json!({
            "threadId": thread,
            "input": [{"type": "text", "text": message, "text_elements": []}],
        });
        if let Some(model) = &state.model {
            params["model"] = json!(model);
        }
        let id = format!("turn_{}", state.requests);
        self.write(&json!({"id": id, "method": "turn/start", "params": params}))
    }

    fn interrupt_turn(&self, thread: &str, turn: &str) -> Result<(), ChatError> {
        self.write(&json!({
            "id": "interrupt",
            "method": "turn/interrupt",
            "params": {"threadId": thread, "turnId": turn},
        }))
    }
}

pub(crate) struct Codex {
    child: Child,
    shared: Arc<Shared>,
    events: Receiver<Event>,
}

impl Codex {
    pub(crate) fn start(options: Options) -> Result<Self, ChatError> {
        let failed = failed_to_start(&options.program);
        let args = match &options.mcp {
            Some(server) => {
                let others = configured_servers(&options.program, &options.folder)?;
                arguments(server, &others)
            }
            None => vec!["app-server".to_owned()],
        };
        let mut child = Command::new(&options.program)
            .args(args)
            .current_dir(&options.folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(&failed)?;
        let shared = Arc::new(Shared {
            input: Mutex::new(child.stdin.take()),
            state: Mutex::new(State {
                model: options.model.clone(),
                ..State::default()
            }),
            server: options.mcp.map(|server| server.name).unwrap_or_default(),
        });
        let (sender, events) = channel();
        let stderr = child.stderr.take();
        let stdout = child.stdout.take();
        let session = Self {
            child,
            shared: Arc::clone(&shared),
            events,
        };
        let (Some(stdout), Some(stderr)) = (stdout, stderr) else {
            return Err(failed(std::io::Error::other("no pipes to the process")));
        };
        let errors = thread::spawn(move || last_lines(stderr));
        let waker = options.waker;
        let folder = options.folder;
        thread::spawn(move || {
            let emit = |event| {
                // The receiver is gone only when the session is being dropped.
                let _ = sender.send(event);
                if let Some(waker) = &waker {
                    waker();
                }
            };
            read(stdout, &shared, &folder, &emit);
            let error = errors.join().unwrap_or_default();
            emit(Event::Exited {
                error: (!error.is_empty()).then_some(error),
            });
        });
        session.shared.write(&handshake())?;
        Ok(session)
    }
}

impl ChatSession for Codex {
    fn send(&mut self, message: &str) -> Result<(), ChatError> {
        let mut state = lock(&self.shared.state);
        state.interrupted = false;
        match state.thread.clone() {
            Some(thread) => self.shared.start_turn(&mut state, &thread, message),
            None if lock(&self.shared.input).is_none() => Err(ChatError::Ended),
            None => {
                state.queued = Some(message.to_owned());
                Ok(())
            }
        }
    }

    /// Codex takes no reason with a refusal, so it is not passed on.
    fn answer(&mut self, id: &str, decision: Decision) -> Result<(), ChatError> {
        let pending = lock(&self.shared.state)
            .pending
            .remove(id)
            .ok_or_else(|| ChatError::UnknownRequest(id.to_owned()))?;
        let allow = decision == Decision::Allow;
        let result = match pending.method.as_str() {
            "mcpServer/elicitation/request" => json!({
                "action": if allow { "accept" } else { "decline" },
                "content": if allow { json!({}) } else { Value::Null },
                "_meta": null,
            }),
            "item/permissions/requestApproval" => json!({
                "permissions": if allow { pending.permissions } else { json!({}) },
                "scope": "turn",
            }),
            _ => json!({"decision": if allow { "accept" } else { "decline" }}),
        };
        self.shared
            .write(&json!({"id": pending.id, "result": result}))
    }

    fn interrupt(&mut self) -> Result<(), ChatError> {
        let mut state = lock(&self.shared.state);
        state.interrupted = true;
        match (state.thread.clone(), state.turn.clone()) {
            (Some(thread), Some(turn)) => self.shared.interrupt_turn(&thread, &turn),
            // The turn has no id yet: it is interrupted as soon as it has one.
            _ => Ok(()),
        }
    }

    /// Takes effect, and is confirmed, with the next message.
    fn set_model(&mut self, model: &str) -> Result<(), ChatError> {
        let mut state = lock(&self.shared.state);
        state.model = Some(model.to_owned());
        state.model_changed = true;
        Ok(())
    }

    fn next_event(&mut self, timeout: Duration) -> Option<Event> {
        self.events.recv_timeout(timeout).ok()
    }

    fn stop(&mut self) {
        // Closing the input asks the CLI to end. The reader is not joined: a process the CLI
        // started may still hold its output.
        lock(&self.shared.input).take();
        end(&mut self.child);
    }
}

impl Drop for Codex {
    fn drop(&mut self) {
        self.stop();
    }
}

fn read(stdout: impl Read, shared: &Shared, folder: &Path, emit: &impl Fn(Event)) {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => return,
            Ok(_) => {}
            Err(error) => {
                emit(Event::Error(format!("cannot read from the agent: {error}")));
                return;
            }
        }
        let Ok(message) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let handled = match (message["method"].as_str(), message.get("id")) {
            (Some(method), Some(id)) => ask(method, id, &message["params"], shared, emit),
            (Some(method), None) => notified(method, &message["params"], shared, emit),
            (None, _) => replied(&message, shared, folder, emit),
        };
        if let Err(error) = handled {
            emit(Event::Error(error.to_string()));
        }
    }
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

/// The answer to one of our requests.
fn replied(
    message: &Value,
    shared: &Shared,
    folder: &Path,
    emit: &impl Fn(Event),
) -> Result<(), ChatError> {
    let request = message["id"].as_str().unwrap_or_default();
    let result = &message["result"];
    if let Some(error) = message["error"]["message"].as_str() {
        if request == "initialize" || request == "thread" {
            // Without a thread there is no session: the server is asked to end.
            emit(Event::Error(error.to_owned()));
            lock(&shared.input).take();
        } else if request.starts_with("turn_") {
            emit(Event::TurnEnd(TurnOutcome::Failed(error.to_owned())));
        } else {
            emit(Event::Error(error.to_owned()));
        }
        return Ok(());
    }
    if request == "initialize" {
        shared.write(&json!({"method": "initialized"}))?;
        let mut params = json!({
            "cwd": folder.to_string_lossy(),
            // Commands that change something, and all that leaves the sandbox, come to us.
            "approvalPolicy": "untrusted",
            "approvalsReviewer": "user",
            "sandbox": "read-only",
        });
        if let Some(model) = &lock(&shared.state).model {
            params["model"] = json!(model);
        }
        shared.write(&json!({"id": "thread", "method": "thread/start", "params": params}))?;
    } else if request == "thread" {
        let mut state = lock(&shared.state);
        let thread = text(&result["thread"], "id");
        state.thread = Some(thread.clone());
        state.model_in_use = text(result, "model");
        emit(started(&state, &thread, &shared.server));
        if let Some(message) = state.queued.take() {
            shared.start_turn(&mut state, &thread, &message)?;
        }
    } else if request.starts_with("turn_") {
        let mut state = lock(&shared.state);
        if std::mem::take(&mut state.model_changed)
            && let Some(model) = state.model.clone()
        {
            state.model_in_use.clone_from(&model);
            emit(Event::ModelChanged(model));
        }
    }
    Ok(())
}

fn started(state: &State, thread: &str, server: &str) -> Event {
    Event::Started {
        session_id: thread.to_owned(),
        model: state.model_in_use.clone(),
        failed_servers: state
            .server_failed
            .then(|| server.to_owned())
            .into_iter()
            .collect(),
    }
}

fn notified(
    method: &str,
    params: &Value,
    shared: &Shared,
    emit: &impl Fn(Event),
) -> Result<(), ChatError> {
    let mut state = lock(&shared.state);
    // Text and turns of subagents are theirs; their tool calls are shown.
    let main = state.thread.as_deref() == params["threadId"].as_str();
    match method {
        "turn/started" if main => {
            let turn = text(&params["turn"], "id");
            state.turn = Some(turn.clone());
            if state.interrupted
                && let Some(thread) = &state.thread
            {
                shared.interrupt_turn(thread, &turn)?;
            }
        }
        "turn/completed" if main => {
            state.turn = None;
            state.pending.clear();
            state.items.clear();
            let interrupted = std::mem::take(&mut state.interrupted);
            let turn = &params["turn"];
            let outcome = match turn["status"].as_str() {
                Some("completed") => TurnOutcome::Completed,
                Some("interrupted") => TurnOutcome::Interrupted,
                _ if interrupted => TurnOutcome::Interrupted,
                _ => {
                    if turn["error"]["codexErrorInfo"] == "unauthorized" {
                        emit(Event::NotLoggedIn);
                    }
                    TurnOutcome::Failed(text(&turn["error"], "message"))
                }
            };
            emit(Event::TurnEnd(outcome));
        }
        "item/agentMessage/delta" if main => emit(Event::TextDelta(text(params, "delta"))),
        "item/started" => {
            let item = &params["item"];
            let id = text(item, "id");
            let (name, input) = match item["type"].as_str() {
                Some("mcpToolCall") => (
                    format!("mcp__{}__{}", text(item, "server"), text(item, "tool")),
                    item["arguments"].clone(),
                ),
                Some("commandExecution") => (
                    "shell".to_owned(),
                    json!({"command": item["command"], "cwd": item["cwd"]}),
                ),
                Some("fileChange") => ("edit".to_owned(), json!({"changes": item["changes"]})),
                Some("webSearch") => ("web_search".to_owned(), json!({"query": item["query"]})),
                _ => return Ok(()),
            };
            state.items.insert(id.clone(), item.clone());
            state.tools.insert(id.clone());
            emit(Event::ToolUse { id, name, input });
        }
        "item/completed" => {
            let item = &params["item"];
            let id = text(item, "id");
            state.items.remove(&id);
            if state.tools.remove(&id) {
                let failed = matches!(item["status"].as_str(), Some("failed" | "declined"));
                emit(Event::ToolResult { id, failed });
            }
        }
        "serverRequest/resolved" => {
            let id = params["requestId"].to_string();
            if state.pending.remove(&id).is_some() {
                emit(Event::PermissionCancelled { id });
            }
        }
        "mcpServer/startupStatus/updated"
            if params["name"] == shared.server.as_str() && params["status"] == "failed" =>
        {
            state.server_failed = true;
            if let Some(thread) = &state.thread {
                emit(started(&state, thread, &shared.server));
            }
        }
        // Other errors arrive again with the end of the turn.
        _ => {}
    }
    Ok(())
}

/// A request of the server to us. All it cannot do without is answered, so it never hangs.
fn ask(
    method: &str,
    id: &Value,
    params: &Value,
    shared: &Shared,
    emit: &impl Fn(Event),
) -> Result<(), ChatError> {
    let mut state = lock(&shared.state);
    let item = state.items.get(&text(params, "itemId"));
    let (tool, input) = match method {
        "item/commandExecution/requestApproval" => {
            let mut input = Map::new();
            for key in ["command", "cwd", "reason", "networkApprovalContext"] {
                if !params[key].is_null() {
                    input.insert(key.to_owned(), params[key].clone());
                }
            }
            ("shell".to_owned(), Value::Object(input))
        }
        "item/fileChange/requestApproval" => (
            "edit".to_owned(),
            json!({
                "changes": item.map(|item| &item["changes"]),
                "reason": params["reason"],
                "grantRoot": params["grantRoot"],
            }),
        ),
        "item/permissions/requestApproval" => (
            "permissions".to_owned(),
            json!({"permissions": params["permissions"], "reason": params["reason"]}),
        ),
        // Only a yes or no can be given: a form with fields to fill in is declined.
        "mcpServer/elicitation/request"
            if params["mode"] == "form"
                && params["requestedSchema"]["properties"]
                    .as_object()
                    .is_none_or(Map::is_empty) =>
        {
            let server = text(params, "serverName");
            // The request does not name the tool: it is the server's running call.
            let mut calls = state
                .items
                .values()
                .filter(|item| item["type"] == "mcpToolCall" && item["server"] == server.as_str());
            let tool = match (calls.next(), calls.next()) {
                (Some(call), None) => format!("mcp__{server}__{}", text(call, "tool")),
                _ => server.clone(),
            };
            let input = json!({
                "message": params["message"],
                "arguments": params["_meta"]["tool_params"],
            });
            (tool, input)
        }
        "mcpServer/elicitation/request" => {
            return shared.write(&json!({
                "id": id,
                "result": {"action": "decline", "content": null, "_meta": null},
            }));
        }
        _ => {
            return shared.write(&json!({
                "id": id,
                "error": {"code": -32601, "message": "not supported by AtlasCraft"},
            }));
        }
    };
    let request = id.to_string();
    state.pending.insert(
        request.clone(),
        Pending {
            id: id.clone(),
            method: method.to_owned(),
            permissions: params["permissions"].clone(),
        },
    );
    emit(Event::PermissionRequest {
        id: request,
        tool,
        input,
    });
    Ok(())
}
