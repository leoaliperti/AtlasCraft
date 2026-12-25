//! The eframe application: hosts the craft UI runtime and handles the screenshot request.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use craft::behavior::placement::Defaults;
use craft::host::{AppInfo, Host};
use craft::ui::InstallSpec;
use craft::ui::fonts::{I18nScripts, UiFonts};
use craft::ui::runtime::env::SystemReader;
use craft::ui::runtime::frame::FrameInput;
use craft::ui::shell::app::{AppSpec, native_options};
use craft::ui::shell::embed::{self, CloseDecision};
use eframe::egui;

use crate::cli::Options;
use crate::i18n::Translator;
use crate::shell::{Folders, Shell};

const APP_ID: &str = "atlascraft";

/// How long a screenshot run waits for the window to settle, and for the picture to arrive.
const SETTLE: Duration = Duration::from_millis(1500);
const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(30);

type Outcome = Rc<RefCell<Option<Result<(), String>>>>;

struct Screenshot {
    path: PathBuf,
    started: Instant,
    frames: u32,
    requested: bool,
    image: Arc<Mutex<Option<Arc<egui::ColorImage>>>>,
    outcome: Outcome,
}

struct App {
    shell: Shell,
    host: Arc<Host>,
    screenshot: Option<Screenshot>,
}

fn host_for(translator: &Translator) -> Arc<Host> {
    let info = AppInfo {
        id: APP_ID,
        name: "AtlasCraft",
        version: env!("CARGO_PKG_VERSION"),
    };
    Arc::new(
        Host::builder(info)
            .i18n(Arc::clone(translator.catalogs()))
            .lang(translator.lang())
            .build(),
    )
}

/// Opens the window and runs until it closes.
pub fn run(options: Options) -> Result<(), String> {
    let translator = Translator::new(options.lang.as_deref())?;
    let mut spec = AppSpec::new(
        APP_ID,
        "AtlasCraft",
        Defaults::new([1280.0, 800.0], [900.0, 560.0]),
    );
    if options.screenshot.is_some() {
        spec = spec.automated();
    }
    let outcome: Outcome = Rc::default();
    let screenshot = options.screenshot.map(|path| Screenshot {
        path,
        started: Instant::now(),
        frames: 0,
        requested: false,
        image: Arc::default(),
        outcome: Rc::clone(&outcome),
    });
    let wants_screenshot = screenshot.is_some();
    let opened = options.opened;
    let native = native_options(&spec);
    let creator = move |cc: &eframe::CreationContext<'_>| {
        let context = cc.egui_ctx.clone();
        let system = SystemReader::start(move || context.request_repaint());
        let install_spec = InstallSpec::new(spec.shell_info, spec.window_system)
            .placement(spec.placement)
            .system(system)
            .app_id(spec.app_id);
        embed::install(&cc.egui_ctx, install_spec, &UiFonts::new(&I18nScripts))?;
        let render_state = cc
            .wgpu_render_state
            .clone()
            .ok_or("the window has no wgpu renderer")?;
        let host = host_for(&translator);
        // A screenshot run must not touch the user's unsaved work.
        let recovery_dir = craft::settings::paths::data_dir(APP_ID)
            .filter(|_| !wants_screenshot)
            .map(|dir| dir.join("Recovery"));
        let agents_dir = atlascraft_cli::link::agents_dir().filter(|_| !wants_screenshot);
        // Nor must it run the user's agent CLI.
        let chat_dir = craft::settings::paths::data_dir(APP_ID)
            .filter(|_| !wants_screenshot)
            .map(|dir| dir.join("chat"));
        // Nor must it change how the user's window looks next time.
        let look_dir = craft::settings::paths::data_dir(APP_ID).filter(|_| !wants_screenshot);
        let shell = Shell::new(
            render_state,
            translator,
            &cc.egui_ctx,
            opened,
            Folders {
                recovery: recovery_dir,
                agents: agents_dir,
                chat: chat_dir,
                look: look_dir,
            },
        );
        Ok(Box::new(App {
            shell,
            host,
            screenshot,
        }) as Box<dyn eframe::App>)
    };
    eframe::run_native(APP_ID, native, Box::new(creator)).map_err(|error| error.to_string())?;
    match outcome.take() {
        Some(result) => result,
        None if wants_screenshot => {
            Err("the window closed before the screenshot was taken".to_owned())
        }
        None => Ok(()),
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, context: &egui::Context, input: &mut egui::RawInput) {
        self.shell.filter_input(context, input);
        embed::before_input(context, |output| {
            for (request, error) in &output.open_failures {
                log::warn!("open request {request:?} failed: {error}");
            }
            FrameInput::new(self.shell.look.root()).host(Arc::clone(&self.host))
        });
    }

    fn logic(&mut self, context: &egui::Context, _: &mut eframe::Frame) {
        self.shell.serve_agents(context);
        self.shell.poll_chat();
        embed::logic(context, || {
            if self.shell.may_close() {
                CloseDecision::Close
            } else {
                CloseDecision::Hold
            }
        });
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        embed::before_ui(ui.ctx(), frame);
        if self.shell.show(ui, frame) {
            self.host = host_for(&self.shell.translator);
            ui.ctx().request_repaint();
        }
        if let Some(screenshot) = &mut self.screenshot {
            screenshot.advance(ui.ctx());
        }
    }
}

impl Screenshot {
    /// Asks for the picture once the window has settled, saves it when it arrives and closes.
    fn advance(&mut self, context: &egui::Context) {
        if self.outcome.borrow().is_some() {
            return;
        }
        self.frames += 1;
        let image = self
            .image
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let result = if let Some(image) = image {
            Some(save_png(&self.path, &image))
        } else if self.started.elapsed() > SCREENSHOT_TIMEOUT {
            Some(Err("timed out waiting for the screenshot".to_owned()))
        } else {
            if !self.requested && self.frames > 3 && self.started.elapsed() > SETTLE {
                self.requested = true;
                let slot = Arc::clone(&self.image);
                context.request_screenshot(move |image| {
                    *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(image);
                });
            }
            context.request_repaint();
            None
        };
        if let Some(result) = result {
            *self.outcome.borrow_mut() = Some(result);
            context.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

fn save_png(path: &std::path::Path, image: &egui::ColorImage) -> Result<(), String> {
    let failed =
        |error: &dyn std::fmt::Display| format!("cannot write {}: {error}", path.display());
    let file = std::fs::File::create(path).map_err(|e| failed(&e))?;
    let [width, height] = image.size.map(|side| side as u32);
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let pixels: Vec<u8> = image
        .pixels
        .iter()
        .flat_map(|pixel| pixel.to_srgba_unmultiplied())
        .collect();
    let mut writer = encoder.write_header().map_err(|e| failed(&e))?;
    writer.write_image_data(&pixels).map_err(|e| failed(&e))?;
    writer.finish().map_err(|e| failed(&e))
}
