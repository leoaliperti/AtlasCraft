//! Sends each tool call to the open window if one accepts agents, else runs it headless.
//!
//! The map never changes under the agent without its knowing: when the window appears or goes
//! away, the call that notices is not run and says so. A headless map with unsaved changes stays
//! in use until it is saved.

use std::path::PathBuf;

use craft_control::agents::{Window, find_window};
use craft_control::client::{Connection, Request};
use craft_mcp_server::text_result;
use serde_json::Value;

use crate::link::{APP, TOOL_METHOD, ToolCall};
use crate::session::Session;
use crate::tools::Backend;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Route {
    Window,
    Headless,
}

pub struct Live {
    /// Where a window publishes its connection.
    dir: PathBuf,
    read: Vec<PathBuf>,
    write: Vec<PathBuf>,
    headless: Session,
    /// Where the previous call went.
    route: Option<Route>,
}

impl Live {
    pub fn new(dir: PathBuf, read: Vec<PathBuf>, write: Vec<PathBuf>, headless: Session) -> Self {
        Self {
            dir,
            read,
            write,
            headless,
            route: None,
        }
    }

    fn send(&self, window: &Window, name: &str, args: &Value) -> Result<Value, String> {
        // The app may run in another folder, so it gets the roots as absolute paths.
        let absolute = |roots: &[PathBuf]| {
            roots
                .iter()
                .map(|root| std::path::absolute(root).map_err(|e| e.to_string()))
                .collect::<Result<Vec<_>, _>>()
        };
        let call = ToolCall {
            name: name.to_owned(),
            args: args.clone(),
            read: absolute(&self.read)?,
            write: absolute(&self.write)?,
        };
        let params = serde_json::to_value(call).map_err(|e| e.to_string())?;
        let mut request = Request::new(TOOL_METHOD, params);
        request.what = format!("`{name}`");
        // Never sent twice: a repeated edit would apply twice.
        request.once = true;
        Connection::new(APP, &window.addr(), Some(&window.token))
            .with_document("map")
            .call(request)
            .map_err(String::from)
    }
}

impl Backend for Live {
    fn call(&mut self, name: &str, args: &Value) -> Value {
        let window = match find_window(&self.dir, APP.name) {
            Ok(window) => window,
            Err(error) => return text_result(error, true),
        };
        let route = match &window {
            Some(_) if !self.headless.has_unsaved_changes() => Route::Window,
            _ => Route::Headless,
        };
        match self.route.replace(route) {
            Some(Route::Window) if route == Route::Headless => {
                return text_result(
                    "Not run: the AtlasCraft window was closed or stopped allowing agents. Further calls work headless, on a separate map; open a project with map_open.",
                    true,
                );
            }
            Some(Route::Headless) if route == Route::Window => {
                return text_result(
                    "Not run: an AtlasCraft window now allows agents. Further calls act on the map open there; look at it with map_summary first.",
                    true,
                );
            }
            _ => {}
        }
        match window.filter(|_| route == Route::Window) {
            Some(window) => self
                .send(&window, name, args)
                .unwrap_or_else(|error| text_result(error, true)),
            None => self.headless.call(name, args),
        }
    }

    fn describe(&self) -> String {
        self.headless.describe()
    }
}
