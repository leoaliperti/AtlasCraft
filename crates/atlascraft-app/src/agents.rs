//! AI agents in the open window: the user's "Allow agents" setting, the loopback server behind
//! it and the tool calls that arrive through it.

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use atlascraft_cli::files::Files;
use atlascraft_cli::link::{APP, TOOL_METHOD, ToolCall};
use atlascraft_cli::session::{self, MapHost, Reply, camera_picture};
use atlascraft_core::{Changes, Command, CommandError, Document, Library};
use craft_control::agents::{
    Connection, TOKEN_FILE, find_window, remove_connection, remove_stale_connection,
    write_connection,
};
use craft_control::auth::remove_token_file;
use craft_control::server::{Hub, Protocol, Stop, Summary, new_token};
use craft_control::{ControlRequest, Effect};
use eframe::egui;
use serde_json::{Value, json};

use crate::brush::Brush;
use crate::session::Session;
use crate::view::MapView;

/// The app's own setting, kept beside the connection file.
const SETTINGS_FILE: &str = "settings.json";
const ALLOW: &str = "allow_agents";
/// The tool that runs away from the thread that draws, because a big map takes seconds.
const EXPORT: &str = "map_export";
/// Longest request line.
const MAX_LINE: usize = 4 * 1024 * 1024;
/// The tools that only look, which stay usable while the user is asked something.
const LOOKING: [&str; 14] = [
    "road_list",
    "asset_list",
    "asset_guide",
    "asset_import",
    "object_list",
    "river_list",
    "lake_list",
    "brush_preset_list",
    "place_list",
    "map_summary",
    "map_heights",
    "render_top",
    "render_view",
    "camera_view",
];

struct Calls;

impl Protocol for Calls {
    fn summary(&self, method: &str, params: &Value) -> Summary {
        Summary {
            what: format!("`{method}`"),
            effect: Effect::Changes,
            command: None,
            steps: None,
            long: params["name"] == EXPORT,
        }
    }

    fn document(&self) -> &'static str {
        "map"
    }

    fn change_event(&self) -> &'static str {
        "map.changed"
    }

    fn revision_method(&self) -> &'static str {
        "map.revision"
    }

    fn docs(&self) -> &'static str {
        "the AtlasCraft README"
    }

    fn capabilities(&self) -> Value {
        json!({"methods": [TOOL_METHOD]})
    }
}

struct Listening {
    stop: Stop,
    token_file: PathBuf,
    token: String,
}

pub struct Agents {
    /// Where the setting and the connection files go; `None` turns agents off altogether.
    dir: Option<PathBuf>,
    allowed: bool,
    hub: Arc<Hub>,
    listening: Option<Listening>,
    sender: Sender<ControlRequest>,
    requests: Receiver<ControlRequest>,
    /// A request that waits for the user's drag to end.
    held: Option<ControlRequest>,
    /// Why agents cannot connect although they are allowed.
    pub error: Option<String>,
    /// The tool called last since agents were allowed.
    pub last_call: Option<String>,
    /// The assets agents can place, read on their first call.
    pub library: Option<Arc<Library>>,
    pub exports: Exports,
}

/// The exports that run beside the window, one at a time so that two cannot mix their files.
#[derive(Default)]
pub struct Exports {
    turn: Arc<Mutex<()>>,
    running: Vec<JoinHandle<()>>,
}

impl Exports {
    /// Exports a copy of the map on its own thread, which answers the caller when it is done.
    fn start(
        &mut self,
        document: Document,
        files: Files,
        args: Value,
        reply: Sender<Value>,
    ) -> Result<(), std::io::Error> {
        self.spawn(move || {
            let result = session::export_call(&document, &files, &args);
            // The client is gone if this fails.
            let _ = reply.send(json!({"ok": true, "result": result}));
        })
    }

    /// Runs one export, an agent's or the user's, after those already running.
    pub fn spawn(&mut self, job: impl FnOnce() + Send + 'static) -> Result<(), std::io::Error> {
        let turn = Arc::clone(&self.turn);
        let export = std::thread::Builder::new()
            .name("export".to_owned())
            .spawn(move || {
                // It guards nothing that a failed export could leave half changed.
                let _turn = turn.lock().unwrap_or_else(PoisonError::into_inner);
                job();
            })?;
        self.running.retain(|export| !export.is_finished());
        self.running.push(export);
        Ok(())
    }

    /// Waits for the exports to end, so that closing the window does not cut one short.
    fn wait(&mut self) {
        for export in self.running.drain(..) {
            if export.join().is_err() {
                log::warn!("an export stopped unexpectedly");
            }
        }
    }
}

impl Agents {
    pub fn new(context: &egui::Context, dir: Option<PathBuf>) -> Self {
        let allowed = dir.as_ref().is_some_and(|dir| {
            std::fs::read(dir.join(SETTINGS_FILE))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .is_some_and(|settings| settings[ALLOW] == true)
        });
        let wake = context.clone();
        let (sender, requests) = channel();
        if let Some(dir) = &dir {
            remove_stale_connection(dir);
        }
        let mut agents = Self {
            dir,
            allowed: false,
            hub: Arc::new(Hub::new(Calls, move || wake.request_repaint(), MAX_LINE)),
            listening: None,
            sender,
            requests,
            held: None,
            error: None,
            last_call: None,
            library: None,
            exports: Exports::default(),
        };
        if allowed {
            agents.apply(true);
        }
        agents
    }

    pub fn is_allowed(&self) -> bool {
        self.allowed
    }

    /// Whether the setting can be changed at all.
    pub fn is_available(&self) -> bool {
        self.dir.is_some()
    }

    /// Changes the setting, remembers it and starts or stops listening.
    pub fn set_allowed(&mut self, allowed: bool) {
        self.apply(allowed);
        let Some(dir) = &self.dir else { return };
        let settings = json!({ALLOW: allowed}).to_string();
        let saved = std::fs::create_dir_all(dir).and_then(|()| {
            craft_atomic::atomic_write(&dir.join(SETTINGS_FILE), settings.as_bytes())
        });
        if let Err(error) = saved {
            log::warn!("cannot remember the agent setting: {error}");
        }
    }

    fn apply(&mut self, allowed: bool) {
        self.allowed = allowed;
        self.error = None;
        self.last_call = None;
        if !allowed {
            self.stop();
        } else if self.listening.is_none() {
            match self.listen() {
                Ok(listening) => self.listening = listening,
                Err(error) => {
                    log::warn!("agents cannot connect: {error}");
                    self.error = Some(error);
                }
            }
        }
    }

    fn listen(&self) -> Result<Option<Listening>, String> {
        let Some(dir) = &self.dir else {
            return Ok(None);
        };
        let text = |error: std::io::Error| error.to_string();
        if find_window(dir, APP.name)?.is_some() {
            return Err("another AtlasCraft window already accepts agents".to_owned());
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(text)?;
        let token = new_token().ok_or("no random numbers for a token")?;
        let token_file = dir.join(TOKEN_FILE);
        APP.write_token_file(&token_file, &token).map_err(text)?;
        let stop = self
            .hub
            .listen_stoppable(listener, token.clone(), self.sender.clone(), false)
            .map_err(text)?;
        let connection =
            Connection::new(stop.port(), token_file.clone(), env!("CARGO_PKG_VERSION"));
        if let Err(error) = write_connection(dir, &connection) {
            stop.stop();
            remove_token_file(&token_file, &token);
            return Err(error.to_string());
        }
        Ok(Some(Listening {
            stop,
            token_file,
            token,
        }))
    }

    fn stop(&mut self) {
        let Some(listening) = self.listening.take() else {
            return;
        };
        if let Some(dir) = &self.dir {
            remove_connection(dir, std::process::id());
        }
        listening.stop.stop();
        remove_token_file(&listening.token_file, &listening.token);
        // What was not run yet never will be.
        self.held = None;
        while self.requests.try_recv().is_ok() {}
    }

    /// The next request to answer.
    pub fn next(&mut self) -> Option<ControlRequest> {
        self.held.take().or_else(|| self.requests.try_recv().ok())
    }

    /// Puts a request back, to be answered later.
    pub fn hold(&mut self, request: ControlRequest) {
        self.held = Some(request);
    }
}

impl Drop for Agents {
    fn drop(&mut self) {
        self.exports.wait();
        self.stop();
    }
}

/// The open map as the tools see it.
struct Open<'a> {
    session: &'a mut Session,
    view: &'a MapView,
    brush: Brush,
}

impl MapHost for Open<'_> {
    fn document(&self) -> &Document {
        self.session.document()
    }

    fn execute(&mut self, command: &Command) -> Result<Changes, CommandError> {
        self.session.execute(command)
    }

    fn use_library(&mut self, library: &Arc<Library>) {
        self.session.use_library(library);
    }

    fn path(&self) -> Option<&std::path::Path> {
        self.session.path()
    }

    fn is_unsaved(&self) -> bool {
        self.session.is_dirty()
    }

    fn replace(&mut self, document: Document, path: Option<PathBuf>) {
        self.session.replace(document, path);
    }

    fn saved(&mut self, path: PathBuf) {
        self.session.saved(path);
    }

    fn kind(&self) -> &'static str {
        "window"
    }

    // The unsaved work is the user's.
    fn may_discard(&self) -> bool {
        false
    }

    fn may_step(&self, command: &Command) -> Result<(), String> {
        self.session.agent_may_step(command)
    }

    fn camera_view(&self) -> Result<Reply, String> {
        let seen = self.view.seen(self.session.terrain());
        let brush = self.brush;
        let info = json!({
            "mode": seen.mode,
            "view_direction": seen.direction,
            "window_view_pixels": seen.pixels,
            "pointer": seen.pointer,
            "tool": {
                "mode": brush.mode,
                "shape": brush.shape,
                "radius_m": brush.radius(),
                "hardness": brush.hardness / 100.0,
                "strength": brush.strength / 100.0,
            },
        });
        camera_picture(
            self.session.document(),
            seen.eye,
            seen.target,
            seen.fov_y,
            seen.pixels,
            info,
        )
    }
}

/// Runs one request on the open map and answers it; an export is answered later, by its own
/// thread. While `busy`, the user is being asked something about the map, so it is not changed.
pub fn answer(
    request: &ControlRequest,
    session: &mut Session,
    view: &MapView,
    brush: Brush,
    busy: bool,
    library: &mut Option<Arc<Library>>,
    exports: &mut Exports,
) -> Option<String> {
    // Cancelled by the client while it waited.
    if !request.ticket.take() {
        return None;
    }
    let refuse = |error: String| {
        // The client is gone if this fails.
        let _ = request.reply.send(json!({"ok": false, "error": error}));
        None
    };
    if request.method != TOOL_METHOD {
        return refuse(format!("unknown method {}", request.method));
    }
    let call: ToolCall = match serde_json::from_value(request.params.clone()) {
        Ok(call) => call,
        Err(error) => return refuse(error.to_string()),
    };
    let files = match Files::confined(&call.read, &call.write) {
        Ok(files) => files,
        Err(error) => return refuse(error.to_string()),
    };
    if busy && !LOOKING.contains(&call.name.as_str()) {
        return refuse(
            "the user is answering a question in the window; try again in a moment".to_owned(),
        );
    }
    let library = library.get_or_insert_with(|| Arc::new(Library::builtin(None)));
    if call.name == EXPORT {
        session.use_library(library);
        let document = session.document().clone();
        return match exports.start(document, files, call.args, request.reply.clone()) {
            Ok(()) => Some(call.name),
            Err(error) => refuse(format!("cannot start the export: {error}")),
        };
    }
    session.set_agent(true);
    let mut map = Open {
        session,
        view,
        brush,
    };
    let result = session::call(&mut map, &files, library, &call.name, &call.args);
    map.session.set_agent(false);
    let _ = request.reply.send(json!({"ok": true, "result": result}));
    Some(call.name)
}
