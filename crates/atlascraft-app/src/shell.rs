//! The window layout: options bar, tool rail, viewport, side panel and status bar, and the
//! keyboard shortcuts.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use atlascraft_core::{CommandError, Document, Library, Mode, Shape, demo};
use craft::behavior::IconId;
use craft::ui::bars::{Bar, BarKind};
use craft::ui::buttons::{Button, IconButton};
use craft::ui::choice::{Segmented, Switch};
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, Sizing};
use craft::ui::display::{Divider, Text};
use craft::ui::form::{SliderField, SliderFieldLayout};
use craft::ui::runtime::env::WindowKey;
use craft::ui::shell::{AppShell, Slot, SlotSize};
use craft::ui::text::TextField;
use craft::ui::value_drag::SliderScale;
use eframe::egui::{self, Key, Modifiers, Ui};
use eframe::egui_wgpu::RenderState;

use crate::agents::{self, Agents};
use crate::asset_panel::AssetPanel;
use crate::brush::{Brush, SIZE_RANGE};
use crate::files::{Files, Next};
use crate::i18n::Translator;
use crate::session::Session;
use crate::view::{self, MapView, OBJECT_REFUSED};

/// Cells along a side of the demonstration terrain.
const DEMO_CELLS: i32 = 128;

/// What a tool of the left rail does.
#[derive(Clone, Copy, PartialEq)]
enum Use {
    /// Selects and moves objects.
    Select,
    Paint(Mode),
}

/// A tool of the left rail.
pub struct Tool {
    pub name: &'static str,
    icon: &'static str,
    /// What the tool does and its keyboard shortcut; `None` while it does not work.
    works: Option<(Use, Key)>,
}

const fn tool(name: &'static str, icon: &'static str, works: Option<(Use, Key)>) -> Tool {
    Tool { name, icon, works }
}

const fn paint(mode: Mode, key: Key) -> Option<(Use, Key)> {
    Some((Use::Paint(mode), key))
}

/// The tools of the plan, and the one that selects.
pub const TOOLS: [Tool; 12] = [
    tool("Select", "selection_arrow", Some((Use::Select, Key::V))),
    tool("Raise", "arrow_up", paint(Mode::Raise, Key::Num1)),
    tool("Lower", "arrow_down", paint(Mode::Lower, Key::Num2)),
    tool("Smooth", "curve_smooth", paint(Mode::Smooth, Key::Num3)),
    tool(
        "Flatten",
        "align_edge_bottom",
        paint(Mode::Flatten, Key::Num4),
    ),
    tool("River", "spline", None),
    tool("Lake", "droplet", None),
    tool("Forest", "sparkles", None),
    tool("Road", "route_straight", None),
    tool("Path", "route_curved", None),
    tool("Eraser", "eraser", paint(Mode::Erase, Key::Num5)),
    tool("Programmable brush", "brush", None),
];

/// The brush settings of the options bar.
pub const BRUSH_OPTIONS: [&str; 4] = ["Size", "Hardness", "Shape", "Strength"];

/// Width of the side panel.
const SIDE_WIDTH: f32 = 280.0;

#[derive(Clone, Copy, PartialEq)]
enum SideTab {
    Chat,
    Assets,
}

/// What a button or a shortcut asks for.
#[derive(Clone, Copy)]
enum Action {
    File(Next),
    Save,
    SaveAs,
    Undo,
    Redo,
}

pub struct Shell {
    pub translator: Translator,
    side_tab: SideTab,
    view: MapView,
    session: Session,
    files: Files,
    brush: Brush,
    /// The select tool is in use instead of the brush.
    selecting: bool,
    /// The options bar's flag: new objects may change the ground.
    adapt_terrain: bool,
    assets: AssetPanel,
    agents: Agents,
    title: String,
    /// Player View was asked for with Tab.
    toggle_view: bool,
}

impl Shell {
    pub fn new(
        render_state: RenderState,
        translator: Translator,
        context: &egui::Context,
        demo: bool,
        recovery_dir: Option<PathBuf>,
        agents_dir: Option<PathBuf>,
    ) -> Self {
        let document = if demo {
            demo::document(DEMO_CELLS, 7)
        } else {
            Document::default()
        };
        let files = Files::new(context, recovery_dir, &translator);
        let library = Arc::new(Library::builtin(None));
        for problem in library.problems() {
            log::warn!("asset {}: {}", problem.folder, problem.message);
        }
        let mut session = Session::new(document);
        session.use_library(&library);
        let mut agents = Agents::new(context, agents_dir);
        // Agents add to the same library that the user sees.
        agents.library = Some(library);
        Self {
            translator,
            side_tab: SideTab::Chat,
            view: MapView::new(render_state),
            session,
            files,
            brush: Brush::default(),
            selecting: false,
            adapt_terrain: true,
            assets: AssetPanel::default(),
            agents,
            title: String::new(),
            toggle_view: false,
        }
    }

    /// Whether the window may close now; if not, the question about unsaved changes opens.
    pub fn may_close(&mut self) -> bool {
        self.files.may_close(&mut self.session)
    }

    /// Takes from the input what must not reach the interface: Tab, which enters and leaves
    /// Player View unless a control has the keyboard, and the pointer while the view holds it.
    pub fn filter_input(&mut self, context: &egui::Context, input: &mut egui::RawInput) {
        let inside = self.view.is_inside();
        if !self.files.busy() && (inside || context.memory(|m| m.focused().is_none())) {
            input.events.retain(|event| match event {
                egui::Event::Key {
                    key: Key::Tab,
                    pressed,
                    repeat,
                    modifiers,
                    ..
                } if modifiers.is_none() => {
                    self.toggle_view |= *pressed && !*repeat;
                    false
                }
                _ => true,
            });
        }
        // Esc is taken before the interface sees it, so that it only lets go of the object.
        if !self.files.busy() && self.view.has_object() && !context.text_edit_focused() {
            let before = input.events.len();
            input.events.retain(|event| !is_escape(event));
            if input.events.len() != before {
                self.view.escape();
                context.request_repaint();
            }
        }
        if self.view.holds_cursor() {
            let before = input.events.len();
            input.events.retain(|event| !is_escape(event));
            if input.events.len() != before {
                self.view.release_cursor(context);
            }
            input.events.retain(|event| {
                !matches!(
                    event,
                    egui::Event::PointerMoved(_)
                        | egui::Event::PointerButton { pressed: true, .. }
                        | egui::Event::MouseWheel { .. }
                )
            });
            input.events.push(egui::Event::PointerGone);
        }
    }

    /// Answers one request of an agent, so that each change gets its own picture. A request that
    /// arrives during a drag waits for its end, so that the drag stays one undo step.
    pub fn serve_agents(&mut self, context: &egui::Context) {
        let Some(request) = self.agents.next() else {
            return;
        };
        if self.session.is_painting() {
            self.agents.hold(request);
            context.request_repaint_after(Duration::from_millis(50));
            return;
        }
        let before = self.session.revision();
        let busy = self.files.busy();
        let called = agents::answer(
            &request,
            &mut self.session,
            &self.view,
            self.brush,
            busy,
            &mut self.agents.library,
        );
        if let Some(name) = called {
            self.agents.last_call = Some(name);
        }
        if self.session.revision() != before {
            self.files.message = None;
        }
        context.request_repaint();
    }

    /// Draws the window. Returns true when the user picked another language.
    pub fn show(&mut self, ui: &mut Ui, window: &eframe::Frame) -> bool {
        let before = self.translator.lang();
        if std::mem::take(&mut self.toggle_view) {
            self.view.toggle_player_view(ui.ctx(), &mut self.session);
        }
        // In Player View nothing is edited, and Ctrl with a letter means flying down.
        if !self.files.busy() && !self.view.is_inside() {
            self.shortcuts(ui.ctx());
        }
        AppShell::new(WindowKey::main())
            .options_bar(
                true,
                |_| None,
                |ui, _, shell: &mut Shell| options_bar(ui, shell),
            )
            .start(
                Slot::new("tools"),
                |_| None,
                |ui, _, shell: &mut Shell| tool_rail(ui, shell),
            )
            .end(
                Slot::new("side").size(SlotSize::Content),
                |_| None,
                |ui, _, shell: &mut Shell| side_panel(ui, shell),
            )
            .status(
                true,
                |_| None,
                |ui, _, shell: &mut Shell| status_bar(ui, shell),
            )
            .body(|ui, _, shell: &mut Shell| {
                agent_bar(ui, shell);
                let options = view::Options {
                    translator: &shell.translator,
                    brush: shell.brush,
                    selecting: shell.selecting,
                    adapt_terrain: shell.adapt_terrain,
                    blocked: shell.files.busy(),
                };
                let before = shell.session.revision();
                let edited = shell.view.show(ui, &mut shell.session, options);
                // The message was about the map as it was.
                if shell.session.revision() != before {
                    shell.files.message = None;
                }
                if let Err((what, error)) = edited {
                    shell.refused(what, &error);
                }
            })
            .show(ui, self);
        self.files
            .show(ui, window, &mut self.session, &self.translator);
        self.update_title(ui.ctx());
        before != self.translator.lang()
    }

    fn refused(&mut self, what: &'static str, error: &CommandError) {
        let what = self.translator.t(what);
        self.files.message = Some(format!("{what}: {error}"));
    }

    fn run(&mut self, action: Action, context: &egui::Context) {
        if self.files.busy() {
            return;
        }
        // A rotation that waits is part of the map that is saved, but not of what is undone.
        if matches!(action, Action::Undo | Action::Redo) {
            self.view.cancel_gesture();
        } else if let Err(error) = self.view.confirm_turn(&mut self.session) {
            self.refused(OBJECT_REFUSED, &error);
        }
        let Self {
            files,
            session,
            translator,
            ..
        } = self;
        match action {
            Action::File(next) => files.request(next, session, context, translator),
            Action::Save => files.save(session, None, context, translator),
            Action::SaveAs => files.save_as(session, None, translator),
            // An empty history is not worth a message.
            Action::Undo => {
                if session.undo().is_ok() {
                    files.message = None;
                }
            }
            Action::Redo => {
                if session.redo().is_ok() {
                    files.message = None;
                }
            }
        }
        context.request_repaint();
    }

    fn shortcuts(&mut self, context: &egui::Context) {
        let typing = context.text_edit_focused();
        let pressed =
            |modifiers: Modifiers, key| context.input_mut(|i| i.consume_key(modifiers, key));
        let command = Modifiers::COMMAND;
        let shifted = Modifiers::COMMAND | Modifiers::SHIFT;
        // A shortcut without Shift also matches with it, so the shifted ones come first.
        let mut actions = Vec::new();
        for (modifiers, key, action) in [
            (command, Key::N, Action::File(Next::New)),
            (command, Key::O, Action::File(Next::Open)),
            (shifted, Key::S, Action::SaveAs),
            (command, Key::S, Action::Save),
        ] {
            if pressed(modifiers, key) {
                actions.push(action);
            }
        }
        // While typing, these keys belong to the text field.
        if !typing {
            for (modifiers, key, action) in [
                (shifted, Key::Z, Action::Redo),
                (command, Key::Z, Action::Undo),
                (command, Key::Y, Action::Redo),
            ] {
                if pressed(modifiers, key) {
                    actions.push(action);
                }
            }
            for (works, key) in TOOLS.iter().filter_map(|tool| tool.works) {
                if pressed(Modifiers::NONE, key) {
                    self.take_up(works);
                }
            }
            if pressed(Modifiers::NONE, Key::OpenBracket) {
                self.brush.resize(false);
            }
            if pressed(Modifiers::NONE, Key::CloseBracket) {
                self.brush.resize(true);
            }
        }
        for action in actions {
            self.run(action, context);
        }
    }

    fn take_up(&mut self, works: Use) {
        self.selecting = works == Use::Select;
        if let Use::Paint(mode) = works {
            self.brush.mode = mode;
        }
    }

    fn file_name(&self) -> String {
        let name = self.session.path().and_then(|p| p.file_name()).map_or_else(
            || self.translator.t("Untitled map").to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        if self.session.is_dirty() {
            format!("{name} *")
        } else {
            name
        }
    }

    fn update_title(&mut self, context: &egui::Context) {
        let title = format!("{} — AtlasCraft", self.file_name());
        if title != self.title {
            context.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
            // The status bar shows the name too and was laid out before the change.
            context.request_repaint();
        }
    }
}

fn is_escape(event: &egui::Event) -> bool {
    matches!(
        event,
        egui::Event::Key {
            key: Key::Escape,
            pressed: true,
            ..
        }
    )
}

fn unavailable(translator: &Translator, name: &str) -> String {
    format!(
        "{} ({})",
        translator.t(name),
        translator.t("not available yet")
    )
}

fn options_bar(ui: &mut Ui, shell: &mut Shell) {
    let languages = shell.translator.languages();
    let entries: Vec<_> = languages
        .iter()
        .map(|(lang, name)| Entry::new(*lang, name.clone()))
        .collect();
    let mut lang = shell.translator.lang();
    let t = &shell.translator;
    let label = t.t("Options").to_owned();
    let language = t.t("Language").to_owned();
    let allow = t.t("Allow agents").to_owned();
    let adapt = t.t("Adapt terrain").to_owned();
    let shapes = [
        Entry::new(Shape::Circle, t.t("Circle").to_owned()),
        Entry::new(Shape::Square, t.t("Square").to_owned()),
    ];
    let commands = [
        ("new_file", t.t("New (Ctrl+N)"), Action::File(Next::New)),
        (
            "folder_open",
            t.t("Open (Ctrl+O)"),
            Action::File(Next::Open),
        ),
        ("save", t.t("Save (Ctrl+S)"), Action::Save),
        ("undo", t.t("Undo (Ctrl+Z)"), Action::Undo),
        ("redo", t.t("Redo (Ctrl+Y)"), Action::Redo),
    ]
    .map(|(icon, name, action)| (icon, name.to_owned(), action));
    let [size, hardness, shape, strength] = BRUSH_OPTIONS.map(|name| t.t(name).to_owned());
    let inside = shell.view.is_inside();
    let placing = shell.selecting || shell.side_tab == SideTab::Assets;
    let brush = &mut shell.brush;
    let adapt_terrain = &mut shell.adapt_terrain;
    let agents = &mut shell.agents;
    let mut clicked = None;
    Bar::new(label, BarKind::Options)
        .trailing(|ui, _| {
            Segmented::new(language.clone(), Bind::bound(&mut lang), &entries).show(ui);
            let mut allowed = agents.is_allowed();
            ui.add_enabled_ui(agents.is_available(), |ui| {
                Switch::new(Bind::bound(&mut allowed))
                    .label(allow.clone())
                    .show(ui);
            });
            if allowed != agents.is_allowed() {
                agents.set_allowed(allowed);
            }
        })
        .show(ui, |ui, _| {
            if inside {
                ui.disable();
            }
            for (icon, name, action) in &commands {
                let button = IconButton::new(IconId::new(icon))
                    .label(name.clone())
                    .tooltip(name.clone())
                    .show(ui);
                if button.clicked() {
                    clicked = Some(*action);
                }
            }
            Divider::vertical().show(ui);
            // The settings of the brush, or of placing objects, whichever is going on.
            if placing {
                Switch::new(Bind::bound(adapt_terrain))
                    .label(adapt.clone())
                    .show(ui);
                return;
            }
            number(
                ui,
                &size,
                "m",
                &mut brush.size,
                SIZE_RANGE,
                SliderScale::Log,
            );
            number(
                ui,
                &hardness,
                "%",
                &mut brush.hardness,
                (0.0, 100.0),
                SliderScale::Linear,
            );
            Segmented::new(shape.clone(), Bind::bound(&mut brush.shape), &shapes).show(ui);
            number(
                ui,
                &strength,
                "%",
                &mut brush.strength,
                (1.0, 100.0),
                SliderScale::Linear,
            );
        });
    shell.translator.set_lang(lang);
    if let Some(action) = clicked {
        shell.run(action, ui.ctx());
    }
}

/// A named slider with a number field.
fn number(
    ui: &mut Ui,
    name: &str,
    unit: &str,
    value: &mut f64,
    (min, max): (f64, f64),
    scale: SliderScale,
) {
    Text::new(name.to_owned()).show(ui);
    SliderField::new(name.to_owned(), Bind::bound(value), min..=max)
        .layout(SliderFieldLayout::Inline)
        .short(true)
        .field_sizing(Sizing::Content)
        .scale(scale)
        .step(1.0)
        .unit(unit.to_owned())
        .show(ui);
}

fn tool_rail(ui: &mut Ui, shell: &mut Shell) {
    let Shell {
        translator,
        brush,
        selecting,
        view,
        ..
    } = shell;
    let inside = view.is_inside();
    let mut toggle_view = false;
    let mut taken = None;
    ui.vertical_centered(|ui| {
        // The button stays usable while everything that edits is not.
        let name = translator.t("Player View");
        let tip = if inside {
            translator.t("Exit Player View")
        } else {
            name
        };
        let button = IconButton::new(IconId::new("eye"))
            .label(name.to_owned())
            .tooltip(format!("{tip} (Tab)"))
            .selected(inside)
            .show(ui);
        toggle_view = button.clicked();
        ui.separator();
        if inside {
            ui.disable();
        }
        for tool in &TOOLS {
            let name = translator.t(tool.name).to_owned();
            let button = IconButton::new(IconId::new(tool.icon)).label(name.clone());
            let Some((works, key)) = tool.works else {
                button
                    .tooltip(unavailable(translator, tool.name))
                    .enabled(false)
                    .show(ui);
                continue;
            };
            let response = button
                .tooltip(format!("{name} ({})", key.name()))
                .selected(match works {
                    Use::Select => *selecting,
                    Use::Paint(mode) => !*selecting && brush.mode == mode,
                })
                .show(ui);
            if response.clicked() {
                taken = Some(works);
            }
        }
    });
    if let Some(works) = taken {
        shell.take_up(works);
    }
    if toggle_view && !shell.files.busy() {
        shell.view.toggle_player_view(ui.ctx(), &mut shell.session);
    }
}

fn side_panel(ui: &mut Ui, shell: &mut Shell) {
    let margin = egui::Margin::same(8);
    egui::Frame::new().inner_margin(margin).show(ui, |ui| {
        ui.set_width(SIDE_WIDTH);
        ui.set_min_height(ui.available_height());
        side_content(ui, shell);
    });
}

fn side_content(ui: &mut Ui, shell: &mut Shell) {
    let Shell {
        translator,
        side_tab,
        assets,
        agents,
        view,
        ..
    } = shell;
    let entries = [
        Entry::new(SideTab::Chat, translator.t("Chat").to_owned()),
        Entry::new(SideTab::Assets, translator.t("Assets").to_owned()),
    ];
    Segmented::new(
        translator.t("Side panel").to_owned(),
        Bind::bound(side_tab),
        &entries,
    )
    .show(ui);
    ui.separator();
    match side_tab {
        SideTab::Chat => chat(ui, translator),
        SideTab::Assets => {
            let Some(library) = &agents.library else {
                return;
            };
            if let Some(asset) = assets.show(ui, library, translator) {
                view.start_add(ui.ctx(), asset);
            }
        }
    }
}

fn chat(ui: &mut Ui, translator: &Translator) {
    Text::new(translator.t("The chat is not available yet.").to_owned()).show(ui);
    Button::new(translator.t("Connect").to_owned())
        .enabled(false)
        .show(ui);
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
        Button::new(translator.t("Send").to_owned())
            .enabled(false)
            .show(ui);
        let mut draft = String::new();
        TextField::new(translator.t("Message").to_owned(), Bind::bound(&mut draft))
            .placeholder(translator.t("Message").to_owned())
            .lines(3)
            .sizing(Sizing::FillWidth)
            .enabled(false)
            .show(ui);
    });
}

/// Lets the user keep or take back what agents changed, in a bar above the map.
fn agent_bar(ui: &mut Ui, shell: &mut Shell) {
    let count = shell.session.agent_changes();
    if count == 0 {
        return;
    }
    let t = &shell.translator;
    let title = format!("{} ({count})", t.t("Agent changes"));
    let (keep, revert) = (t.t("Keep").to_owned(), t.t("Revert").to_owned());
    let enabled = !shell.files.busy();
    let mut answer = None;
    Bar::new(title.clone(), BarKind::Options).show(ui, |ui, _| {
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal(|ui| {
                Text::new(title.clone()).show(ui);
                if Button::new(keep.clone()).show(ui).clicked() {
                    answer = Some(true);
                }
                if Button::new(revert.clone()).show(ui).clicked() {
                    answer = Some(false);
                }
            });
        });
    });
    match answer {
        Some(true) => shell.session.keep_agent_changes(),
        Some(false) => {
            if let Err(error) = shell.session.revert_agent_changes() {
                let refused = shell.translator.t("Could not revert");
                shell.files.message = Some(format!("{refused}: {error}"));
            }
        }
        None => return,
    }
    ui.ctx().request_repaint();
}

/// Whether agents can connect, and what they did last.
fn agent_status(agents: &Agents, t: &Translator) -> String {
    let state = if !agents.is_allowed() {
        t.t("off").to_owned()
    } else if let Some(error) = &agents.error {
        format!("{}: {}", t.t("unavailable"), t.t(error))
    } else if let Some(tool) = &agents.last_call {
        format!("{} {tool}", t.t("last call"))
    } else {
        t.t("ready").to_owned()
    };
    format!("{}: {state}", t.t("Agent"))
}

fn status_bar(ui: &mut Ui, shell: &mut Shell) {
    let mut items = shell.view.status(&shell.translator);
    items.insert(0, agent_status(&shell.agents, &shell.translator));
    items.insert(0, shell.file_name());
    if let Some(message) = &shell.files.message {
        items.insert(1, message.clone());
    }
    let label = shell.translator.t("Status").to_owned();
    Bar::new(label, BarKind::Status).show(ui, |ui, _| {
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                Divider::vertical().show(ui);
            }
            Text::new(item.clone()).show(ui);
        }
    });
}
