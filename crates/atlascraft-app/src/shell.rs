//! The window layout: options bar, tool rail, viewport, side panel and status bar, and the
//! keyboard shortcuts.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use atlascraft_core::road_model::graph::{PATH_WIDTHS, SIDEWALK_WIDTHS};
use atlascraft_core::surface::Surface;
use atlascraft_core::{Command, CommandError, Document, Library, Mode, Shape, demo};
use craft::behavior::IconId;
use craft::theme::variant::{Emphasis, Tone, Variant};
use craft::ui::bars::{Bar, BarKind};
use craft::ui::buttons::{Button, IconButton, ToggleButton};
use craft::ui::choice::{Segmented, Switch};
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, Sizing};
use craft::ui::display::{Badge, Divider, Elide, Icon, Shade, Text};
use craft::ui::form::{SliderField, SliderFieldLayout};
use craft::ui::layout_components::Row;
use craft::ui::pickers::Select;
use craft::ui::popover::Popover;
use craft::ui::runtime::env::WindowKey;
use craft::ui::shell::{AppShell, Slot, SlotSize};
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use craft::ui::value_drag::SliderScale;
use eframe::egui::{self, Key, Modifiers, Ui};
use eframe::egui_wgpu::RenderState;

use crate::agents::{self, Agents};
use crate::asset_panel::AssetPanel;
use crate::brush::{Brush, SIZE_RANGE};
use crate::brush_panel::BrushPanel;
use crate::chat_panel::{Access, Ask, ChatPanel};
use crate::files::{Files, Next};
use crate::i18n::Translator;
use crate::look::{Appearance, Look};
use crate::nature::{self, Kind, Settings, preset_label, surface_label};
use crate::selection_bar::SelectionBar;
use crate::session::{Erase, Session};
use crate::view::{self, MapView, OBJECT_REFUSED, PLACE_REFUSED};
use crate::way;

/// Cells along a side of the demonstration terrain.
const DEMO_CELLS: i32 = 128;

/// What a tool of the left rail does.
#[derive(Clone, Copy, PartialEq)]
enum Use {
    /// Selects and moves objects.
    Select,
    Paint(Mode),
    /// Draws water or scatters instances.
    Draw(Kind),
}

/// A tool of the left rail.
pub struct Tool {
    pub name: &'static str,
    icon: &'static str,
    /// What the tool does and its keyboard shortcut; `None` while it does not work.
    works: Option<(Use, Key)>,
    /// Tools of one group sit together on the rail, with a rule between groups.
    group: u8,
}

const fn tool(
    name: &'static str,
    icon: &'static str,
    group: u8,
    works: Option<(Use, Key)>,
) -> Tool {
    Tool {
        name,
        icon,
        works,
        group,
    }
}

const fn paint(mode: Mode, key: Key) -> Option<(Use, Key)> {
    Some((Use::Paint(mode), key))
}

const fn draws(kind: Kind, key: Key) -> Option<(Use, Key)> {
    Some((Use::Draw(kind), key))
}

/// The tools of the plan, and the one that selects, in the order of the rail: selecting, shaping
/// the ground, water, what grows or is scattered, the ways, and what a game reads from the map.
pub const TOOLS: [Tool; 16] = [
    tool("Select", "selection_arrow", 0, Some((Use::Select, Key::V))),
    tool("Raise", "arrow_up", 1, paint(Mode::Raise, Key::Num1)),
    tool("Lower", "arrow_down", 1, paint(Mode::Lower, Key::Num2)),
    tool("Smooth", "curve_smooth", 1, paint(Mode::Smooth, Key::Num3)),
    tool(
        "Flatten",
        "align_edge_bottom",
        1,
        paint(Mode::Flatten, Key::Num4),
    ),
    tool("Eraser", "eraser", 1, paint(Mode::Erase, Key::Num5)),
    tool("River", "spline", 2, draws(Kind::River, Key::Num6)),
    tool("Lake", "droplet", 2, draws(Kind::Lake, Key::Num7)),
    tool("Forest", "sparkles", 3, draws(Kind::Forest, Key::Num8)),
    tool("Programmable brush", "brush", 3, draws(Kind::Brush, Key::B)),
    tool("Road", "route_straight", 4, draws(Kind::Road, Key::Num9)),
    tool("Path", "route_curved", 4, draws(Kind::Path, Key::Num0)),
    tool("Surface", "paint_bucket", 5, draws(Kind::Surface, Key::T)),
    tool("Start point", "flag", 5, draws(Kind::Start, Key::P)),
    tool("Map bounds", "marquee_rect", 5, draws(Kind::Bounds, Key::L)),
    tool("Zone", "lasso", 5, draws(Kind::Zone, Key::Z)),
];

/// The brush settings of the options bar.
pub const BRUSH_OPTIONS: [&str; 4] = ["Size", "Hardness", "Shape", "Strength"];

/// Width of the side panel.
const SIDE_WIDTH: f32 = 280.0;

#[derive(Clone, Copy, PartialEq)]
enum SideTab {
    Chat,
    Assets,
    Brush,
}

/// What a button or a shortcut asks for.
#[derive(Clone, Copy)]
enum Action {
    File(Next),
    Save,
    SaveAs,
    Export,
    Undo,
    Redo,
}

/// Where the window keeps what outlives a run; `None` keeps nothing there.
pub struct Folders {
    /// Unsaved work.
    pub recovery: Option<PathBuf>,
    /// The link agents connect through.
    pub agents: Option<PathBuf>,
    /// The chat's working folder.
    pub chat: Option<PathBuf>,
    /// The appearance.
    pub look: Option<PathBuf>,
}

/// What the window shows first.
#[derive(Debug, Default, PartialEq)]
pub struct Opened {
    /// Generated hills instead of an empty map.
    pub demo: bool,
    /// The project to open.
    pub file: Option<PathBuf>,
    /// The tool in hand, by its [`tool_key`].
    pub tool: Option<String>,
}

/// The name of a tool on the command line.
pub fn tool_key(tool: &Tool) -> String {
    tool.name.to_lowercase().replace(' ', "-")
}

pub struct Shell {
    pub translator: Translator,
    /// The theme and the appearance picked for it.
    pub look: Look,
    /// The settings popover is open.
    settings_open: bool,
    side_tab: SideTab,
    view: MapView,
    session: Session,
    files: Files,
    brush: Brush,
    /// The select tool is in use instead of the brush.
    selecting: bool,
    /// A water or scatter tool is in use instead of the terrain brush.
    drawing: Option<Kind>,
    settings: Settings,
    erase: Erase,
    selection_bar: SelectionBar,
    brushes: BrushPanel,
    /// The options bar's flag: new objects may change the ground.
    adapt_terrain: bool,
    assets: AssetPanel,
    agents: Agents,
    chat: ChatPanel,
    title: String,
    /// Player View was asked for with Tab.
    toggle_view: bool,
}

impl Shell {
    pub fn new(
        render_state: RenderState,
        translator: Translator,
        context: &egui::Context,
        opened: Opened,
        folders: Folders,
    ) -> Self {
        let Folders {
            recovery: recovery_dir,
            agents: agents_dir,
            chat: chat_dir,
            look: look_dir,
        } = folders;
        let document = if opened.demo {
            demo::document(DEMO_CELLS, 7)
        } else {
            Document::default()
        };
        let mut files = Files::new(context, recovery_dir, &translator);
        let library = Arc::new(Library::builtin(None));
        for problem in library.problems() {
            log::warn!("asset {}: {}", problem.folder, problem.message);
        }
        let mut session = Session::new(document);
        session.use_library(&library);
        if let Some(path) = opened.file {
            files.open(path, &mut session, &translator);
        }
        let mut agents = Agents::new(context, agents_dir);
        // Agents add to the same library that the user sees.
        agents.library = Some(library);
        let mut shell = Self {
            translator,
            look: Look::load(look_dir),
            settings_open: false,
            side_tab: SideTab::Chat,
            view: MapView::new(render_state),
            session,
            files,
            brush: Brush::default(),
            selecting: false,
            drawing: None,
            selection_bar: SelectionBar::default(),
            settings: Settings::default(),
            erase: Erase::default(),
            brushes: BrushPanel::default(),
            adapt_terrain: true,
            assets: AssetPanel::default(),
            agents,
            chat: ChatPanel::new(context, chat_dir),
            title: String::new(),
            toggle_view: false,
        };
        let asked = TOOLS.iter().find(|t| Some(tool_key(t)) == opened.tool);
        if let Some((works, _)) = asked.and_then(|tool| tool.works) {
            shell.take_up(works);
        }
        shell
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
        let rounding = self.places_roundabouts();
        if !self.files.busy()
            && (self.view.has_object() || rounding)
            && !context.text_edit_focused()
        {
            let before = input.events.len();
            input.events.retain(|event| !is_escape(event));
            if input.events.len() != before {
                if self.view.has_object() {
                    self.view.escape();
                } else {
                    self.settings.way.roundabout = false;
                }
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
            &mut self.agents.exports,
        );
        if let Some(name) = called {
            self.agents.last_call = Some(name);
        }
        if self.session.revision() != before {
            self.files.message = None;
        }
        context.request_repaint();
    }

    /// Takes what the chat's agent has said since the last frame.
    pub fn poll_chat(&mut self) {
        self.chat.poll(&map_access(&self.agents), &self.translator);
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
                tool_bar(ui, shell);
                agent_bar(ui, shell);
                let options = view::Options {
                    translator: &shell.translator,
                    brush: shell.brush,
                    selecting: shell.selecting,
                    adapt_terrain: shell.adapt_terrain,
                    blocked: shell.files.busy(),
                    tool: shell.drawing.filter(|_| !shell.selecting),
                    settings: &shell.settings,
                    erase: shell.erase,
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
                let turned = shell.view.take_radius_turn();
                if turned != 0.0 {
                    shell.settings.way.turn_roundabout(turned);
                }
                if let Some(note) = shell.view.take_note() {
                    shell.files.message = Some(note);
                    ui.ctx().request_repaint();
                }
            })
            .show(ui, self);
        self.files.show(
            ui,
            window,
            &mut self.session,
            &mut self.agents.exports,
            &self.translator,
        );
        self.update_title(ui.ctx());
        before != self.translator.lang()
    }

    /// Keeps the zone tool in step with the map and applies the name typed for the zone chosen.
    fn name_zone(&mut self, typing: bool) {
        let word = self.translator.t("Zone");
        let document = self.session.document();
        if let Some(command) = self.settings.zone.update(document, typing, word)
            && let Err(error) = self.session.edit(&command)
        {
            self.refused(PLACE_REFUSED, &error);
        }
    }

    fn refused(&mut self, what: &'static str, error: &CommandError) {
        let what = self.translator.t(what);
        let why = nature::explain(&self.translator, error);
        self.files.message = Some(format!("{what}: {why}"));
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
        // So is a name that is still being typed.
        if self.drawing == Some(Kind::Zone) && !self.selecting {
            self.name_zone(false);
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
            Action::Export => files.export.open(translator, &mut files.message),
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
            if self.drawing == Some(Kind::Road)
                && !self.selecting
                && pressed(Modifiers::NONE, Key::O)
            {
                self.settings.way.roundabout ^= true;
                self.view.cancel_gesture();
            }
            // Comma and period are there for layouts where the brackets need AltGr.
            for (key, larger) in [
                (Key::OpenBracket, false),
                (Key::Comma, false),
                (Key::CloseBracket, true),
                (Key::Period, true),
            ] {
                if pressed(Modifiers::NONE, key) {
                    self.resize(larger);
                }
            }
        }
        for action in actions {
            self.run(action, context);
        }
    }

    fn take_up(&mut self, works: Use) {
        self.selecting = works == Use::Select;
        match works {
            Use::Select => {}
            Use::Paint(mode) => (self.brush.mode, self.drawing) = (mode, None),
            Use::Draw(kind) => self.drawing = Some(kind),
        }
        if works == Use::Draw(Kind::Brush) {
            self.side_tab = SideTab::Brush;
        }
    }

    /// The tool of the rail that is in hand.
    fn tool_in_hand(&self) -> Option<&'static Tool> {
        TOOLS.iter().find(|tool| match tool.works {
            Some((Use::Select, _)) => self.selecting,
            Some((Use::Paint(mode), _)) => {
                !self.selecting && self.drawing.is_none() && self.brush.mode == mode
            }
            Some((Use::Draw(kind), _)) => !self.selecting && self.drawing == Some(kind),
            None => false,
        })
    }

    /// The road tool is in hand and set to place roundabouts.
    fn places_roundabouts(&self) -> bool {
        !self.selecting && self.drawing == Some(Kind::Road) && self.settings.way.roundabout
    }

    /// Makes the tool in hand a step smaller or larger: what `[` and `]` do.
    fn resize(&mut self, larger: bool) {
        let sign = if larger { 1.0 } else { -1.0 };
        let settings = &mut self.settings;
        match self.drawing.filter(|_| !self.selecting) {
            None => self.brush.resize(larger),
            Some(Kind::River) => {
                settings.river_width = (settings.river_width + sign).clamp(1.0, 100.0);
            }
            Some(Kind::Lake) => {
                settings.lake_level = (settings.lake_level + 0.5 * sign).clamp(-20.0, 200.0);
            }
            Some(kind @ (Kind::Road | Kind::Path)) => settings.way.resize(kind, sign),
            Some(Kind::Forest | Kind::Brush) => {
                settings.radius = (settings.radius + 2.0 * sign).clamp(1.0, 256.0);
            }
            Some(Kind::Surface) => {
                let step = if settings.surface_radius < 8.0 {
                    0.5
                } else {
                    2.0
                };
                settings.surface_radius = (settings.surface_radius + step * sign).clamp(0.5, 256.0);
            }
            Some(Kind::Start | Kind::Bounds | Kind::Zone) => {}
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
    let Shell {
        translator: t,
        agents,
        look,
        settings_open,
        view,
        files,
        ..
    } = shell;
    let label = t.t("Options").to_owned();
    let allow = t.t("Allow agents").to_owned();
    let player = t.t("Player View").to_owned();
    let inside = view.is_inside();
    let player_tip = if inside {
        t.t("Exit Player View")
    } else {
        t.t("Walk or fly through the map")
    };
    let player_tip = format!("{player_tip} (Tab)");
    let settings_name = t.t("Settings").to_owned();
    let groups = [
        vec![
            ("new_file", t.t("New (Ctrl+N)"), Action::File(Next::New)),
            (
                "folder_open",
                t.t("Open (Ctrl+O)"),
                Action::File(Next::Open),
            ),
            ("save", t.t("Save (Ctrl+S)"), Action::Save),
            ("export", t.t("Export map"), Action::Export),
        ],
        vec![
            ("undo", t.t("Undo (Ctrl+Z)"), Action::Undo),
            ("redo", t.t("Redo (Ctrl+Y)"), Action::Redo),
        ],
    ]
    .map(|group| {
        group
            .into_iter()
            .map(|(icon, name, action)| (icon, name.to_owned(), action))
            .collect::<Vec<_>>()
    });
    let busy = files.busy();
    let mut lang = t.lang();
    let mut clicked = None;
    let mut player_view = inside;
    Bar::new(label, BarKind::Options)
        .trailing(|ui, _| {
            let mut allowed = agents.is_allowed();
            ui.add_enabled_ui(agents.is_available(), |ui| {
                Switch::new(Bind::bound(&mut allowed))
                    .label(allow.clone())
                    .show(ui);
            });
            if allowed != agents.is_allowed() {
                agents.set_allowed(allowed);
            }
            Divider::vertical().show(ui);
            // The button stays usable while everything that edits is not.
            ToggleButton::new(player.clone(), Bind::bound(&mut player_view))
                .icon(IconId::new("eye"))
                .tooltip(player_tip.clone())
                .enabled(!busy)
                .show(ui);
            let gear = IconButton::new(IconId::new("settings"))
                .label(settings_name.clone())
                .tooltip(settings_name.clone())
                .selected(*settings_open)
                .show(ui);
            if gear.clicked() {
                *settings_open ^= true;
            }
            let before = look.appearance;
            settings_popover(ui, &gear.response, settings_open, look, &mut lang, t);
            if look.appearance != before {
                look.save();
            }
        })
        .show(ui, |ui, _| {
            Icon::new(IconId::new("compass").into()).show(ui);
            Text::new("AtlasCraft").role(TypeRole::BodyStrong).show(ui);
            Divider::vertical().show(ui);
            if inside {
                ui.disable();
            }
            for (index, group) in groups.iter().enumerate() {
                if index > 0 {
                    Divider::vertical().show(ui);
                }
                for (icon, name, action) in group {
                    let button = IconButton::new(IconId::new(icon))
                        .label(name.clone())
                        .tooltip(name.clone())
                        .show(ui);
                    if button.clicked() {
                        clicked = Some(*action);
                    }
                }
            }
        });
    shell.translator.set_lang(lang);
    if let Some(action) = clicked {
        shell.run(action, ui.ctx());
    }
    if player_view != inside && !shell.files.busy() {
        shell.view.toggle_player_view(ui.ctx(), &mut shell.session);
    }
}

/// The window's settings, in a popover under the gear: how the window looks and its language.
fn settings_popover(
    ui: &mut Ui,
    opener: &egui::Response,
    open: &mut bool,
    look: &mut Look,
    lang: &mut craft::i18n::Lang,
    t: &Translator,
) {
    if !*open {
        return;
    }
    let appearances: Vec<_> = Appearance::ALL
        .iter()
        .map(|a| Entry::new(*a, t.t(a.name()).to_owned()))
        .collect();
    let languages: Vec<_> = t
        .languages()
        .into_iter()
        .map(|(lang, name)| Entry::new(lang, name))
        .collect();
    let title = t.t("Settings").to_owned();
    let appearance = t.t("Appearance").to_owned();
    let language = t.t("Language").to_owned();
    Popover::new(title.clone(), Bind::bound(open))
        .opened_by(opener)
        .show(ui, |ui, _| {
            ui.set_min_width(240.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            Text::new(title.clone()).role(TypeRole::Title).show(ui);
            Text::new(appearance.clone())
                .role(TypeRole::Caption)
                .shade(Shade::Muted)
                .show(ui);
            Segmented::new(
                appearance.clone(),
                Bind::bound(&mut look.appearance),
                &appearances,
            )
            .sizing(Sizing::FillWidth)
            .show(ui);
            Text::new(language.clone())
                .role(TypeRole::Caption)
                .shade(Shade::Muted)
                .show(ui);
            Segmented::new(language.clone(), Bind::bound(lang), &languages)
                .sizing(Sizing::FillWidth)
                .show(ui);
        });
}

/// The settings of the tool in hand, in a bar above the map that goes on to a second line when
/// it must.
fn tool_bar(ui: &mut Ui, shell: &mut Shell) {
    let entered = ui.input(|i| i.key_pressed(Key::Enter));
    let t = &shell.translator;
    let in_hand = shell
        .tool_in_hand()
        .map(|tool| (tool.icon, t.t(tool.name).to_owned()));
    let tool_settings = t.t("Tool settings").to_owned();
    let adapt = t.t("Adapt terrain").to_owned();
    let shapes = [
        Entry::new(Shape::Circle, t.t("Circle").to_owned()),
        Entry::new(Shape::Square, t.t("Square").to_owned()),
    ];
    let [size, hardness, shape, strength] = BRUSH_OPTIONS.map(|name| t.t(name).to_owned());
    let inside = shell.view.is_inside();
    let drawing = shell.drawing.filter(|_| !shell.selecting);
    let placing = shell.selecting || (drawing.is_none() && shell.side_tab == SideTab::Assets);
    let presets = nature::presets(shell.session.document());
    let network = shell.session.document().road_network();
    let map_sidewalk = network.default_sidewalk();
    let map_slope = network.max_slope().map_or(0.0, |slope| slope * 100.0);
    let ways = [
        "Lanes",
        "One-way",
        "Sidewalks",
        "Map sidewalk",
        "Map max slope",
        "Smoothing",
        "Roundabout (O)",
    ]
    .map(|key| t.t(key).to_owned());
    // A preset that was deleted or undone cannot stay in hand.
    if !presets.iter().any(|p| p.name == shell.settings.preset) {
        shell.settings.preset.clone_from(&shell.settings.forest);
    }
    let preset_entries = |forests: bool| -> Vec<Entry<String>> {
        presets
            .iter()
            .filter(|p| !forests || p.name.starts_with("forest_"))
            .map(|p| Entry::new(p.name.clone(), preset_label(t, &p.name)))
            .collect()
    };
    let (forests, all_presets) = (preset_entries(true), preset_entries(false));
    let words = [
        "Width",
        "Depth",
        "Level",
        "Preset",
        "Density (per 100 m²)",
        "Radius",
        "Edit brush",
        "Terrain",
        "Vegetation",
        "Water",
        "Objects",
    ]
    .map(|key| t.t(key).to_owned());
    let [
        width,
        depth,
        level,
        preset,
        density,
        radius,
        edit_brush,
        terrain,
        vegetation,
        water,
        objects,
    ] = words;
    let surfaces: Vec<_> = std::iter::once(None)
        .chain(Surface::ALL.map(Some))
        .map(|s| Entry::new(s, surface_label(t, s)))
        .collect();
    let places = shell.session.document().places();
    let new_zone = t.t("New zone").to_owned();
    let zones: Vec<_> = std::iter::once(Entry::new(None, new_zone))
        .chain(
            places
                .zones()
                .map(|z| Entry::new(Some(z.id), z.name.clone())),
        )
        .collect();
    let (has_start, has_bounds) = (places.start().is_some(), places.bounds().is_some());
    let [
        surface,
        zone,
        name,
        delete_start,
        delete_bounds,
        delete_zone,
    ] = [
        "Surface",
        "Zone",
        "Name",
        "Remove start point",
        "Remove bounds",
        "Delete zone",
    ]
    .map(|key| t.t(key).to_owned());
    let mut place_change = None;
    let settings = &mut shell.settings;
    let erase = &mut shell.erase;
    let side_tab = &mut shell.side_tab;
    let brush = &mut shell.brush;
    let adapt_terrain = &mut shell.adapt_terrain;
    let selected = shell.view.selected_road();
    let selection_bar = &mut shell.selection_bar;
    let document = shell.session.document();
    let mut changes = Vec::new();
    Bar::new(tool_settings, BarKind::Options)
        .wrap()
        .leading(|ui, _| {
            if let Some((icon, name)) = &in_hand {
                Icon::new(IconId::new(icon).into()).show(ui);
                Text::new(name.clone()).role(TypeRole::BodyStrong).show(ui);
                Divider::vertical().show(ui);
            }
        })
        .show(ui, |ui, _| {
            if inside {
                ui.disable();
            }
            // What is selected comes before the settings of new things.
            if let Some(selected) = selected {
                changes = selection_bar.show(ui, document, selected, t);
                return;
            }
            // The settings of the tool in hand, or of placing objects.
            if placing {
                Switch::new(Bind::bound(adapt_terrain))
                    .label(adapt.clone())
                    .show(ui);
                return;
            }
            let linear = SliderScale::Linear;
            let log = SliderScale::Log;
            match drawing {
                Some(Kind::River) => {
                    let value = &mut settings.river_width;
                    number(ui, &width, "m", value, (1.0, 100.0), 1.0, log);
                    let value = &mut settings.river_depth;
                    number(ui, &depth, "m", value, (0.25, 20.0), 0.25, log);
                }
                Some(Kind::Lake) => {
                    let value = &mut settings.lake_level;
                    number(ui, &level, "m", value, (-20.0, 200.0), 0.5, linear);
                }
                Some(Kind::Road) => {
                    let [
                        lanes,
                        one_way,
                        sidewalks,
                        sidewalk_width,
                        max_slope,
                        smoothing,
                        roundabout,
                    ] = &ways;
                    let way = &mut settings.way;
                    Switch::new(Bind::bound(&mut way.roundabout))
                        .label(roundabout.clone())
                        .show(ui);
                    if way.roundabout {
                        let range = way::roundabout_radii();
                        let value = &mut way.roundabout_radius;
                        number(ui, &radius, "m", value, range, 0.25, linear);
                        return;
                    }
                    number(ui, lanes, "", &mut way.lanes, (1.0, 3.0), 1.0, linear);
                    Switch::new(Bind::bound(&mut way.one_way))
                        .label(one_way.clone())
                        .show(ui);
                    Switch::new(Bind::bound(&mut way.sidewalks))
                        .label(sidewalks.clone())
                        .show(ui);
                    if way.sidewalks {
                        let range = (*SIDEWALK_WIDTHS.start(), *SIDEWALK_WIDTHS.end());
                        map_number(
                            ui,
                            sidewalk_width,
                            "m",
                            &mut way.sidewalk_width,
                            map_sidewalk,
                            range,
                            0.25,
                        );
                    }
                    map_number(
                        ui,
                        max_slope,
                        "%",
                        &mut way.max_slope,
                        map_slope,
                        (0.0, 100.0),
                        1.0,
                    );
                    number(
                        ui,
                        smoothing,
                        "%",
                        &mut way.smoothing,
                        (0.0, 100.0),
                        5.0,
                        linear,
                    );
                }
                Some(Kind::Path) => {
                    let way = &mut settings.way;
                    let range = (*PATH_WIDTHS.start(), *PATH_WIDTHS.end());
                    number(ui, &width, "m", &mut way.path_width, range, 0.05, linear);
                    number(
                        ui,
                        &ways[5],
                        "%",
                        &mut way.smoothing,
                        (0.0, 100.0),
                        5.0,
                        linear,
                    );
                }
                Some(Kind::Forest) => {
                    Text::new(preset.clone()).show(ui);
                    let before = settings.forest.clone();
                    Select::new(preset.clone(), Bind::bound(&mut settings.forest), &forests)
                        .show(ui);
                    // Each forest starts at its own density.
                    if settings.forest != before
                        && let Some(chosen) = presets.iter().find(|p| p.name == settings.forest)
                    {
                        settings.density = chosen.density;
                    }
                    let value = &mut settings.density;
                    number(ui, &density, "", value, (0.5, 40.0), 0.5, log);
                    let value = &mut settings.radius;
                    number(ui, &radius, "m", value, (1.0, 256.0), 1.0, log);
                }
                Some(Kind::Brush) => {
                    Text::new(preset.clone()).show(ui);
                    Select::new(
                        preset.clone(),
                        Bind::bound(&mut settings.preset),
                        &all_presets,
                    )
                    .show(ui);
                    let value = &mut settings.radius;
                    number(ui, &radius, "m", value, (1.0, 256.0), 1.0, log);
                    if Button::new(edit_brush.clone()).show(ui).clicked() {
                        *side_tab = SideTab::Brush;
                    }
                }
                Some(Kind::Surface) => {
                    let value = &mut settings.surface;
                    Select::new(surface.clone(), Bind::bound(value), &surfaces).show(ui);
                    let value = &mut settings.surface_radius;
                    number(ui, &radius, "m", value, (0.5, 256.0), 0.5, log);
                }
                Some(Kind::Start) => {
                    if remove_button(ui, &delete_start, has_start) {
                        place_change = Some(Command::StartRemove);
                    }
                }
                Some(Kind::Bounds) => {
                    if remove_button(ui, &delete_bounds, has_bounds) {
                        place_change = Some(Command::BoundsRemove);
                    }
                }
                Some(Kind::Zone) => {
                    let choice = &mut settings.zone;
                    Select::new(zone.clone(), Bind::bound(&mut choice.id), &zones).show(ui);
                    Text::new(name.clone()).shade(Shade::Muted).show(ui);
                    TextField::new(name.clone(), Bind::bound(&mut choice.name)).show(ui);
                    if remove_button(ui, &delete_zone, choice.id.is_some()) {
                        place_change = choice.id.map(|id| Command::ZoneDelete { id });
                    }
                }
                None => {
                    number(ui, &size, "m", &mut brush.size, SIZE_RANGE, 1.0, log);
                    if brush.mode == Mode::Erase {
                        Segmented::new(shape.clone(), Bind::bound(&mut brush.shape), &shapes)
                            .show(ui);
                        for (name, on) in [
                            (&terrain, &mut erase.ground),
                            (&vegetation, &mut erase.vegetation),
                            (&water, &mut erase.water),
                            (&objects, &mut erase.objects),
                        ] {
                            Switch::new(Bind::bound(on)).label(name.clone()).show(ui);
                        }
                        return;
                    }
                    let value = &mut brush.hardness;
                    number(ui, &hardness, "%", value, (0.0, 100.0), 1.0, linear);
                    Segmented::new(shape.clone(), Bind::bound(&mut brush.shape), &shapes).show(ui);
                    let value = &mut brush.strength;
                    number(ui, &strength, "%", value, (1.0, 100.0), 1.0, linear);
                }
            }
        });
    shell
        .view
        .change_selected(&mut shell.session, &changes, &shell.translator);
    apply_road_settings(ui, shell);
    if drawing == Some(Kind::Zone) && place_change.is_none() {
        shell.name_zone(ui.ctx().text_edit_focused() && !entered);
    }
    if let Some(command) = place_change {
        if let Err(error) = shell.session.edit(&command) {
            shell.refused(PLACE_REFUSED, &error);
        }
        ui.ctx().request_repaint();
    }
}

/// A button that takes something off the map, dim while there is nothing to take.
fn remove_button(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    Button::new(label.to_owned())
        .icon(IconId::new("trash"))
        .variant(Variant::GHOST)
        .enabled(enabled)
        .show(ui)
        .clicked()
}

/// Changes the road settings of the map once the user has let go of their slider.
fn apply_road_settings(ui: &Ui, shell: &mut Shell) {
    let way = &mut shell.settings.way;
    if (way.sidewalk_width.is_none() && way.max_slope.is_none())
        || ui.input(|i| i.pointer.any_down())
        || ui.ctx().text_edit_focused()
    {
        return;
    }
    let network = shell.session.document().road_network();
    let default_sidewalk = way
        .sidewalk_width
        .take()
        .filter(|&width| (width - network.default_sidewalk()).abs() > 1e-6);
    let max_slope_percent = way
        .max_slope
        .take()
        .filter(|&percent| (percent - network.max_slope().map_or(0.0, |s| s * 100.0)).abs() > 1e-6);
    if default_sidewalk.is_none() && max_slope_percent.is_none() {
        return;
    }
    let command = Command::RoadSettings {
        default_sidewalk,
        max_slope_percent,
        traffic: None,
    };
    if let Err(error) = shell.session.edit(&command) {
        let refused = shell.translator.t("Could not change the road settings");
        let why = nature::explain(&shell.translator, &error);
        shell.files.message = Some(format!("{refused}: {why}"));
    }
    ui.ctx().request_repaint();
}

/// A slider for a setting of the map: `chosen` holds it while it is being changed.
fn map_number(
    ui: &mut Ui,
    name: &str,
    unit: &str,
    chosen: &mut Option<f64>,
    of_map: f64,
    range: (f64, f64),
    step: f64,
) {
    let mut value = chosen.unwrap_or(of_map);
    let before = value;
    number(ui, name, unit, &mut value, range, step, SliderScale::Linear);
    if value != before {
        *chosen = Some(value);
    }
}

/// A named slider with a number field.
pub(crate) fn number(
    ui: &mut Ui,
    name: &str,
    unit: &str,
    value: &mut f64,
    (min, max): (f64, f64),
    step: f64,
    scale: SliderScale,
) {
    // The name and its slider wrap to the next line together.
    Row::new().show(ui, |ui, _| {
        Text::new(name.to_owned()).shade(Shade::Muted).show(ui);
        SliderField::new(name.to_owned(), Bind::bound(&mut *value), min..=max)
            .layout(SliderFieldLayout::Inline)
            .short(true)
            .field_sizing(Sizing::Content)
            .scale(scale)
            .step(step)
            .unit(unit.to_owned())
            .show(ui);
    });
}

fn tool_rail(ui: &mut Ui, shell: &mut Shell) {
    let Shell {
        translator,
        brush,
        selecting,
        drawing,
        view,
        ..
    } = shell;
    let mut taken = None;
    ui.vertical_centered(|ui| {
        ui.add_space(4.0);
        if view.is_inside() {
            ui.disable();
        }
        let mut group = None;
        for tool in &TOOLS {
            if group.is_some_and(|group| group != tool.group) {
                ui.add_space(2.0);
                Divider::horizontal().show(ui);
                ui.add_space(2.0);
            }
            group = Some(tool.group);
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
                    Use::Paint(mode) => !*selecting && drawing.is_none() && brush.mode == mode,
                    Use::Draw(kind) => !*selecting && *drawing == Some(kind),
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
        chat,
        view,
        brushes,
        settings,
        session,
        files,
        ..
    } = shell;
    let entries = [
        Entry::new(SideTab::Chat, translator.t("Chat").to_owned()),
        Entry::new(SideTab::Assets, translator.t("Assets").to_owned()),
        Entry::new(SideTab::Brush, translator.t("Brush").to_owned()),
    ];
    Segmented::new(
        translator.t("Side panel").to_owned(),
        Bind::bound(side_tab),
        &entries,
    )
    .sizing(Sizing::FillWidth)
    .show(ui);
    ui.add_space(4.0);
    ui.separator();
    ui.add_space(4.0);
    match side_tab {
        SideTab::Chat => {
            let access = map_access(agents);
            if chat.show(ui, &access, translator) == Some(Ask::AllowAgents) {
                agents.set_allowed(true);
                ui.ctx().request_repaint();
            }
        }
        SideTab::Assets => {
            let Some(library) = &mut agents.library else {
                return;
            };
            if let Some(asset) = assets.show(ui, library, session, translator) {
                view.start_add(ui.ctx(), asset);
            }
        }
        SideTab::Brush => {
            let Some(library) = &agents.library else {
                return;
            };
            let enabled = !view.is_inside() && !files.busy();
            ui.add_enabled_ui(enabled, |ui| {
                let document = session.document();
                let command = brushes.show(ui, document, library, &mut settings.preset, translator);
                if let Some(command) = command {
                    if let Err(error) = session.edit(&command) {
                        let what = translator.t("Could not save the brush");
                        let why = nature::explain(translator, &error);
                        files.message = Some(format!("{what}: {why}"));
                    } else {
                        files.message = None;
                    }
                    ui.ctx().request_repaint();
                }
            });
        }
    }
}

/// Whether the chat's agent can reach the open map.
fn map_access(agents: &Agents) -> Access {
    if !agents.is_allowed() {
        Access::Off
    } else if let Some(error) = &agents.error {
        Access::Unavailable(error.clone())
    } else {
        Access::Ready
    }
}

/// Lets the user accept or take back what agents changed, in a bar above the map.
fn agent_bar(ui: &mut Ui, shell: &mut Shell) {
    let count = shell.session.agent_changes();
    if count == 0 {
        return;
    }
    let t = &shell.translator;
    let title = format!("{} ({count})", t.t("Agent changes"));
    let accept = t.t("Accept").to_owned();
    let revert = t.t("Undo agent changes").to_owned();
    let blocked = t.t("First undo your later edits (Ctrl+Z)").to_owned();
    let enabled = !shell.files.busy();
    let can_revert = shell.session.can_revert_agent_changes();
    let mut answer = None;
    let heading = t.t("Agent changes").to_owned();
    Bar::new(title.clone(), BarKind::Options)
        .wrap()
        .show(ui, |ui, _| {
            if !enabled {
                ui.disable();
            }
            Icon::new(IconId::new("sparkles").into()).show(ui);
            Text::new(heading.clone())
                .role(TypeRole::BodyStrong)
                .show(ui);
            Badge::count(u32::try_from(count).unwrap_or(u32::MAX))
                .variant(Variant::look(Emphasis::Soft, Tone::Warn))
                .show(ui);
            Divider::vertical().show(ui);
            if Button::new(accept.clone())
                .icon(IconId::new("check"))
                .variant(Variant::PRIMARY)
                .show(ui)
                .clicked()
            {
                answer = Some(true);
            }
            ui.add_enabled_ui(can_revert, |ui| {
                if Button::new(revert.clone())
                    .icon(IconId::new("undo"))
                    .show(ui)
                    .clicked()
                {
                    answer = Some(false);
                }
            });
            if !can_revert {
                Text::new(blocked.clone()).shade(Shade::Muted).show(ui);
            }
        });
    match answer {
        Some(true) => shell.session.keep_agent_changes(),
        Some(false) => {
            // As with undo: what is being dragged or turned is dropped.
            shell.view.cancel_gesture();
            match shell.session.revert_agent_changes() {
                Ok(()) => shell.files.message = None,
                Err(error) => {
                    let refused = shell.translator.t("Could not undo the agent changes");
                    let why = nature::explain(&shell.translator, &error);
                    shell.files.message = Some(format!("{refused}: {why}"));
                }
            }
        }
        None => return,
    }
    ui.ctx().request_repaint();
}

/// Whether agents can connect, and what they did last, with the tone of a badge that tells it at
/// a glance.
fn agent_status(agents: &Agents, t: &Translator) -> (String, Tone) {
    let (state, tone) = if !agents.is_allowed() {
        (t.t("off").to_owned(), Tone::Neutral)
    } else if let Some(error) = &agents.error {
        (
            format!("{}: {}", t.t("unavailable"), t.t(error)),
            Tone::Warn,
        )
    } else if let Some(tool) = &agents.last_call {
        (format!("{} {tool}", t.t("last call")), Tone::Accent)
    } else {
        (t.t("ready").to_owned(), Tone::Good)
    };
    (format!("{}: {state}", t.t("Agent")), tone)
}

fn status_bar(ui: &mut Ui, shell: &mut Shell) {
    let mut items = shell.view.status(&shell.translator);
    if let Some(message) = &shell.files.message {
        // A message needs the room of the measurements at the end.
        if !shell.view.is_inside() {
            items.truncate(items.len().saturating_sub(3));
        }
        items.insert(0, message.clone());
    }
    let (agent, tone) = agent_status(&shell.agents, &shell.translator);
    let name = shell.file_name();
    let label = shell.translator.t("Status").to_owned();
    Bar::new(label, BarKind::Status).show(ui, |ui, _| {
        Text::new(name.clone())
            .role(TypeRole::BodyStrong)
            .elide(Elide::End)
            .show(ui);
        Badge::new(agent.clone())
            .variant(Variant::look(Emphasis::Soft, tone))
            .show(ui);
        for item in &items {
            Divider::vertical().show(ui);
            // Cut, not folded, when the window is narrow.
            Text::new(item.clone())
                .shade(Shade::Muted)
                .elide(Elide::End)
                .show(ui);
        }
    });
}
