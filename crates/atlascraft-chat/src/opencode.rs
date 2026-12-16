//! opencode as `opencode acp`: the Agent Client Protocol (version 1), one JSON-RPC message per
//! line in both directions. `acp` runs a private server of its own.
//!
//! The messages are those of <https://agentclientprotocol.com> and <https://opencode.ai/docs/acp/>
//! (opencode 2.5.1). opencode allows its tools without asking, so the session runs as an agent
//! of our own, defined in the chat's folder, whose rules ask the user for every call.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::process::{end, last_lines, lock};
use crate::{
    ChatError, ChatSession, CommandLine, Decision, Event, McpServer, ModelChoice, Options,
    TurnOutcome,
};

/// Longest wait for the model list.
const MODELS_TIMEOUT: Duration = Duration::from_secs(30);
/// The agent our configuration defines.
const AGENT: &str = "atlascraft";
/// The error code of the protocol for a missing sign-in.
const AUTH_REQUIRED: i64 = -32000;
/// The tools the agent keeps. All others, those of the user's own MCP servers and the code mode
/// that would wrap the map tools included, are denied.
const ASKED: [&str; 11] = [
    "read",
    "edit",
    "glob",
    "grep",
    "shell",
    "subagent",
    "skill",
    "question",
    "webfetch",
    "websearch",
    "external_directory",
];

pub(crate) fn login_command(program: &Path) -> CommandLine {
    CommandLine {
        program: program.to_owned(),
        args: vec!["auth".into(), "login".into()],
    }
}

fn failed_to_start(program: &Path) -> impl Fn(std::io::Error) -> ChatError {
    |source| ChatError::Start {
        program: program.to_owned(),
        source,
    }
}

/// `auth list` has one entry per connected provider. The entries describe accounts, so they are
/// only counted. `--standalone` leaves the user's background service alone.
pub(crate) fn logged_in(program: &Path, folder: &Path) -> Result<bool, ChatError> {
    let output = Command::new(program)
        .args(["auth", "list", "--format", "json", "--standalone"])
        .current_dir(folder)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(failed_to_start(program))?;
    let unreadable = || std::io::Error::other("cannot read the sign-ins of opencode");
    if !output.status.success() {
        return Err(unreadable().into());
    }
    let list: Value = serde_json::from_slice(&output.stdout).map_err(|_| unreadable())?;
    Ok(!list.as_array().ok_or_else(unreadable)?.is_empty())
}

/// Writes the project configuration that defines our agent. Agent rules come after the user's
/// own rules, and the last matching rule wins.
fn configure(folder: &Path, server: &str) -> Result<(), ChatError> {
    let rule =
        |action: &str, effect: &str| json!({"action": action, "resource": "*", "effect": effect});
    let mut rules = vec![rule("*", "deny")];
    rules.extend(ASKED.iter().map(|action| rule(action, "ask")));
    if !server.is_empty() {
        rules.push(rule(&format!("{server}_*"), "ask"));
    }
    let config = json!({
        "default_agent": AGENT,
        "agents": {AGENT: {
            "description": "AtlasCraft chat",
            "mode": "primary",
            "permissions": rules,
        }},
    });
    let folder = folder.join(".opencode");
    std::fs::create_dir_all(&folder)?;
    std::fs::write(folder.join("opencode.json"), format!("{config:#}"))?;
    Ok(())
}

fn request(id: &str, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

/// No client capabilities: opencode then works on files and commands itself and asks no forms.
fn handshake() -> Value {
    request(
        "initialize",
        "initialize",
        json!({
            "protocolVersion": 1,
            "clientCapabilities": {},
            "clientInfo": {
                "name": "atlascraft",
                "title": "AtlasCraft",
                "version": env!("CARGO_PKG_VERSION"),
            },
        }),
    )
}

fn new_session(folder: &Path, server: Option<&McpServer>) -> Value {
    let servers: Vec<Value> = server
        .iter()
        .map(|server| {
            json!({
                "name": server.name,
                "command": server.program.to_string_lossy(),
                "args": server.args,
                "env": [],
            })
        })
        .collect();
    request(
        "session",
        "session/new",
        json!({"cwd": folder.to_string_lossy(), "mcpServers": servers}),
    )
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

/// The configuration option of a session with this category.
fn option<'a>(result: &'a Value, category: &str) -> Option<&'a Value> {
    result["configOptions"]
        .as_array()?
        .iter()
        .find(|option| option["category"] == category)
}

/// The choices of an option, which may come in groups.
fn choices(option: &Value) -> Vec<ModelChoice> {
    option["options"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|entry| match entry["options"].as_array() {
            Some(group) => group.iter().collect(),
            None => vec![entry],
        })
        .map(|choice| ModelChoice {
            id: text(choice, "value"),
            name: text(choice, "name"),
        })
        .collect()
}

/// Asks a short-lived agent which models it offers: the protocol lists them with a session.
pub(crate) fn models(program: &Path, folder: &Path) -> Result<Vec<ModelChoice>, ChatError> {
    let mut child = Command::new(program)
        .arg("acp")
        .current_dir(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(failed_to_start(program))?;
    let result = ask_models(&mut child, folder);
    child.stdin.take();
    end(&mut child);
    result
}

fn ask_models(child: &mut Child, folder: &Path) -> Result<Vec<ModelChoice>, ChatError> {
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
    let deadline = Instant::now() + MODELS_TIMEOUT;
    let mut ask = |message: Value| -> Result<Value, ChatError> {
        writeln!(input, "{message}")?;
        input.flush()?;
        loop {
            let mut answer = lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| std::io::Error::other("opencode did not list its models"))?;
            if answer["id"] != message["id"] || !answer["method"].is_null() {
                continue;
            }
            if let Some(error) = answer["error"]["message"].as_str() {
                return Err(std::io::Error::other(error.to_owned()).into());
            }
            return Ok(answer["result"].take());
        }
    };
    ask(handshake())?;
    let session = ask(new_session(folder, None))?;
    let models = option(&session, "model").map(choices).unwrap_or_default();
    // The session was only for the list: it should not stay in the user's history.
    let id = json!({"sessionId": session["sessionId"]});
    // A leftover empty session does no harm, so a failure does not lose the list.
    let _ = ask(request("delete", "session/delete", id));
    Ok(models)
}

/// A permission request the agent waits for.
struct Pending {
    /// The JSON-RPC id, sent back as it came.
    id: Value,
    allow: Option<String>,
    reject: Option<String>,
    /// The tool call it is about.
    call: String,
}

#[derive(Default)]
struct Call {
    name: String,
    input: Value,
    /// Reported as [`Event::ToolUse`].
    reported: bool,
}

#[derive(Default)]
struct State {
    session: Option<String>,
    /// The session exists and has its model: messages can be sent.
    ready: bool,
    /// A message waiting for that.
    queued: Option<String>,
    interrupted: bool,
    /// The model the user chose.
    model: Option<String>,
    /// The id of the configuration option that selects the model.
    model_option: String,
    /// By the id given to [`Event::PermissionRequest`].
    pending: HashMap<String, Pending>,
    calls: HashMap<String, Call>,
    requests: u64,
}

/// What the session and its reading thread both use.
#[derive(Default)]
struct Shared {
    input: Mutex<Option<ChildStdin>>,
    state: Mutex<State>,
    server: Option<McpServer>,
}

impl Shared {
    fn write(&self, message: &Value) -> Result<(), ChatError> {
        let mut input = lock(&self.input);
        let input = input.as_mut().ok_or(ChatError::Ended)?;
        writeln!(input, "{message}")?;
        input.flush()?;
        Ok(())
    }

    fn respond(&self, id: &Value, option: Option<&str>) -> Result<(), ChatError> {
        let outcome = match option {
            Some(option) => json!({"outcome": "selected", "optionId": option}),
            None => json!({"outcome": "cancelled"}),
        };
        self.write(&json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": outcome}}))
    }

    fn prompt(&self, state: &mut State, message: &str) -> Result<(), ChatError> {
        state.requests += 1;
        let params = json!({
            "sessionId": state.session,
            "prompt": [{"type": "text", "text": message}],
        });
        let id = format!("prompt_{}", state.requests);
        self.write(&request(&id, "session/prompt", params))
    }

    /// `kind` tells the reply apart: the model chosen before the first message, or later.
    fn select_model(&self, state: &mut State, kind: &str, model: &str) -> Result<(), ChatError> {
        state.requests += 1;
        let params = json!({
            "sessionId": state.session,
            "configId": state.model_option,
            "value": model,
        });
        let id = format!("{kind}_{}", state.requests);
        self.write(&request(&id, "session/set_config_option", params))
    }

    /// Sends what was waiting for the session.
    fn begin(&self, state: &mut State, emit: &impl Fn(Event)) -> Result<(), ChatError> {
        state.ready = true;
        let Some(message) = state.queued.take() else {
            return Ok(());
        };
        if std::mem::take(&mut state.interrupted) {
            emit(Event::TurnEnd(TurnOutcome::Interrupted));
            return Ok(());
        }
        self.prompt(state, &message)
    }

    /// The name the other adapters give a tool of the map.
    fn tool_name(&self, name: &str) -> String {
        let tool = self.server.as_ref().and_then(|server| {
            let tool = name.strip_prefix(&server.name)?.strip_prefix('_')?;
            Some(format!("mcp__{}__{tool}", server.name))
        });
        tool.unwrap_or_else(|| name.to_owned())
    }
}

pub(crate) struct OpenCode {
    child: Child,
    shared: Arc<Shared>,
    events: Receiver<Event>,
}

impl OpenCode {
    pub(crate) fn start(options: Options) -> Result<Self, ChatError> {
        let failed = failed_to_start(&options.program);
        let server = options.mcp.as_ref().map(|server| server.name.as_str());
        configure(&options.folder, server.unwrap_or_default())?;
        let mut child = Command::new(&options.program)
            .arg("acp")
            .current_dir(&options.folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(&failed)?;
        let shared = Arc::new(Shared {
            input: Mutex::new(child.stdin.take()),
            state: Mutex::new(State {
                model: options.model,
                ..State::default()
            }),
            server: options.mcp,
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

impl ChatSession for OpenCode {
    fn send(&mut self, message: &str) -> Result<(), ChatError> {
        let mut state = lock(&self.shared.state);
        state.interrupted = false;
        if lock(&self.shared.input).is_none() {
            Err(ChatError::Ended)
        } else if state.ready {
            self.shared.prompt(&mut state, message)
        } else {
            state.queued = Some(message.to_owned());
            Ok(())
        }
    }

    /// The protocol takes no reason with a refusal, so it is not passed on. An approval is for
    /// this call only, never remembered.
    fn answer(&mut self, id: &str, decision: Decision) -> Result<(), ChatError> {
        let pending = lock(&self.shared.state)
            .pending
            .remove(id)
            .ok_or_else(|| ChatError::UnknownRequest(id.to_owned()))?;
        let option = match decision {
            Decision::Allow => pending.allow,
            Decision::Deny(_) => pending.reject,
        };
        self.shared.respond(&pending.id, option.as_deref())
    }

    fn interrupt(&mut self) -> Result<(), ChatError> {
        let mut state = lock(&self.shared.state);
        state.interrupted = true;
        if !state.ready {
            // Nothing was sent yet: the message is dropped when the session is there.
            return Ok(());
        }
        self.shared.write(&json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": {"sessionId": state.session},
        }))?;
        // A cancelled turn leaves no question open.
        for (_, pending) in state.pending.drain() {
            self.shared.respond(&pending.id, None)?;
        }
        Ok(())
    }

    fn set_model(&mut self, model: &str) -> Result<(), ChatError> {
        let mut state = lock(&self.shared.state);
        state.model = Some(model.to_owned());
        if state.ready {
            self.shared.select_model(&mut state, "model", model)
        } else {
            Ok(())
        }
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

impl Drop for OpenCode {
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
            (Some("session/update"), None) => {
                updated(&message["params"]["update"], shared, emit);
                Ok(())
            }
            (Some(_), None) => Ok(()),
            (None, _) => replied(&message, shared, folder, emit),
        };
        if let Err(error) = handled {
            emit(Event::Error(error.to_string()));
        }
    }
}

/// The answer to one of our requests.
fn replied(
    message: &Value,
    shared: &Shared,
    folder: &Path,
    emit: &impl Fn(Event),
) -> Result<(), ChatError> {
    let id = message["id"].as_str().unwrap_or_default();
    let kind = id.split('_').next().unwrap_or_default();
    if !message["error"].is_null() {
        refused(kind, &message["error"], shared, emit);
        return Ok(());
    }
    let result = &message["result"];
    match kind {
        "initialize" if result["protocolVersion"] == 1 => {
            shared.write(&new_session(folder, shared.server.as_ref()))
        }
        "initialize" => {
            let error = "this opencode speaks another version of the protocol";
            emit(Event::Error(error.to_owned()));
            lock(&shared.input).take();
            Ok(())
        }
        "session" => opened(result, shared, emit),
        "first" | "model" => {
            let mut state = lock(&shared.state);
            let current = option(result, "model").map(|option| text(option, "currentValue"));
            if let Some(model) = current {
                emit(Event::ModelChanged(model));
            }
            if kind == "first" {
                shared.begin(&mut state, emit)?;
            }
            Ok(())
        }
        "prompt" => {
            let mut state = lock(&shared.state);
            state.pending.clear();
            state.calls.clear();
            let interrupted = std::mem::take(&mut state.interrupted);
            let outcome = match result["stopReason"].as_str() {
                Some("end_turn") => TurnOutcome::Completed,
                Some("cancelled") => TurnOutcome::Interrupted,
                _ if interrupted => TurnOutcome::Interrupted,
                _ => TurnOutcome::Failed(text(result, "stopReason")),
            };
            emit(Event::TurnEnd(outcome));
            Ok(())
        }
        _ => Ok(()),
    }
}

fn refused(kind: &str, error: &Value, shared: &Shared, emit: &impl Fn(Event)) {
    let reason = text(error, "message");
    let signed_out = error["code"] == AUTH_REQUIRED;
    if signed_out {
        emit(Event::NotLoggedIn);
    }
    match kind {
        "prompt" => {
            let mut state = lock(&shared.state);
            state.pending.clear();
            state.calls.clear();
            emit(Event::TurnEnd(TurnOutcome::Failed(reason)));
        }
        "model" => emit(Event::Error(reason)),
        // Without a session, or with another model than the chosen one, nothing is sent.
        _ => {
            if !signed_out {
                emit(Event::Error(reason));
            }
            lock(&shared.input).take();
        }
    }
}

/// The new session. It is used only if it runs as our agent, whose rules ask the user.
fn opened(result: &Value, shared: &Shared, emit: &impl Fn(Event)) -> Result<(), ChatError> {
    if option(result, "mode").is_none_or(|mode| mode["currentValue"] != AGENT) {
        let error = "opencode did not load the permission rules of AtlasCraft, so the chat \
                     does not start. opencode 2 or later is needed.";
        emit(Event::Error(error.to_owned()));
        lock(&shared.input).take();
        return Ok(());
    }
    let mut state = lock(&shared.state);
    let session = text(result, "sessionId");
    state.session = Some(session.clone());
    let model = option(result, "model");
    let current = model
        .map(|option| text(option, "currentValue"))
        .unwrap_or_default();
    state.model_option = model.map(|option| text(option, "id")).unwrap_or_default();
    // The protocol does not say whether the MCP server connected.
    emit(Event::Started {
        session_id: session,
        model: current.clone(),
        failed_servers: Vec::new(),
    });
    match state.model.clone() {
        Some(chosen) if chosen != current => shared.select_model(&mut state, "first", &chosen),
        _ => shared.begin(&mut state, emit),
    }
}

/// A `session/update` of the agent.
fn updated(update: &Value, shared: &Shared, emit: &impl Fn(Event)) {
    match update["sessionUpdate"].as_str() {
        // Text of subagents is theirs, not an answer to the user; their tool calls are shown.
        Some("agent_message_chunk") if update["_meta"]["opencode/child-session"].is_null() => {
            if let Some(delta) = update["content"]["text"].as_str() {
                emit(Event::TextDelta(delta.to_owned()));
            }
        }
        Some("tool_call" | "tool_call_update") => tool_called(update, shared, emit),
        _ => {}
    }
}

/// Remembers what an update or a permission request says about a tool call.
fn note<'a>(state: &'a mut State, update: &Value) -> &'a mut Call {
    let call = state.calls.entry(text(update, "toolCallId")).or_default();
    if let Some(name) = update["name"].as_str() {
        name.clone_into(&mut call.name);
    }
    if !update["rawInput"].is_null() {
        call.input = update["rawInput"].clone();
    }
    if call.name.is_empty() {
        call.name = text(update, "title");
    }
    call
}

fn report(id: &str, call: &mut Call, shared: &Shared, emit: &impl Fn(Event)) {
    if !std::mem::replace(&mut call.reported, true) {
        emit(Event::ToolUse {
            id: id.to_owned(),
            name: shared.tool_name(&call.name),
            input: call.input.clone(),
        });
    }
}

/// A call is reported once it runs or ends: before that its input is still being written.
fn tool_called(update: &Value, shared: &Shared, emit: &impl Fn(Event)) {
    let mut state = lock(&shared.state);
    let id = text(update, "toolCallId");
    let status = update["status"].as_str();
    let call = note(&mut state, update);
    if matches!(status, Some("in_progress" | "completed" | "failed")) {
        report(&id, call, shared, emit);
    }
    if !matches!(status, Some("completed" | "failed")) {
        return;
    }
    state.calls.remove(&id);
    // opencode drops the other questions of a session when one is refused.
    state.pending.retain(|request, pending| {
        let keep = pending.call != id;
        if !keep {
            let id = request.clone();
            emit(Event::PermissionCancelled { id });
        }
        keep
    });
    emit(Event::ToolResult {
        id,
        failed: status == Some("failed"),
    });
}

/// A request of the agent to us. All it cannot do without is answered, so it never hangs.
fn ask(
    method: &str,
    id: &Value,
    params: &Value,
    shared: &Shared,
    emit: &impl Fn(Event),
) -> Result<(), ChatError> {
    if method != "session/request_permission" {
        return shared.write(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": -32601, "message": "not supported by AtlasCraft"},
        }));
    }
    let option = |kind: &str| {
        params["options"]
            .as_array()?
            .iter()
            .find(|option| option["kind"] == kind)
            .map(|option| text(option, "optionId"))
    };
    let mut state = lock(&shared.state);
    if state.interrupted {
        return shared.respond(id, None);
    }
    let asked = &params["toolCall"];
    let call_id = text(asked, "toolCallId");
    let call = note(&mut state, asked);
    report(&call_id, call, shared, emit);
    let tool = shared.tool_name(&call.name);
    let input = if call.input.is_null() {
        json!({"title": asked["title"], "locations": asked["locations"]})
    } else {
        call.input.clone()
    };
    let request = id.to_string();
    state.pending.insert(
        request.clone(),
        Pending {
            id: id.clone(),
            allow: option("allow_once"),
            reject: option("reject_once"),
            call: call_id,
        },
    );
    emit(Event::PermissionRequest {
        id: request,
        tool,
        input,
    });
    Ok(())
}
