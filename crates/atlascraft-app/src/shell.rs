//! The window layout: options bar, tool rail, viewport, side panel and status bar.

use craft::behavior::IconId;
use craft::ui::bars::{Bar, BarKind};
use craft::ui::buttons::{Button, IconButton};
use craft::ui::choice::Segmented;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, Sizing};
use craft::ui::display::{Divider, Text};
use craft::ui::runtime::env::WindowKey;
use craft::ui::shell::{AppShell, Slot, SlotSize};
use craft::ui::text::TextField;
use eframe::egui::{self, Ui};
use eframe::egui_wgpu::RenderState;

use crate::i18n::Translator;
use crate::view::MapView;

/// A tool of the left rail.
pub struct Tool {
    pub name: &'static str,
    icon: &'static str,
}

const fn tool(name: &'static str, icon: &'static str) -> Tool {
    Tool { name, icon }
}

/// The tools of the plan. None of them works yet.
pub const TOOLS: [Tool; 11] = [
    tool("Raise", "arrow_up"),
    tool("Lower", "arrow_down"),
    tool("Smooth", "curve_smooth"),
    tool("Flatten", "align_edge_bottom"),
    tool("River", "spline"),
    tool("Lake", "droplet"),
    tool("Forest", "sparkles"),
    tool("Road", "route_straight"),
    tool("Path", "route_curved"),
    tool("Eraser", "eraser"),
    tool("Programmable brush", "brush"),
];

/// The brush settings of the options bar. None of them works yet.
pub const BRUSH_OPTIONS: [&str; 4] = ["Size", "Hardness", "Shape", "Strength"];

/// Width of the side panel.
const SIDE_WIDTH: f32 = 280.0;

#[derive(Clone, Copy, PartialEq)]
enum SideTab {
    Chat,
    Assets,
}

pub struct Shell {
    pub translator: Translator,
    side_tab: SideTab,
    view: MapView,
}

impl Shell {
    pub fn new(render_state: RenderState, translator: Translator) -> Self {
        Self {
            translator,
            side_tab: SideTab::Chat,
            view: MapView::new(render_state),
        }
    }

    /// Draws the window. Returns true when the user picked another language.
    pub fn show(&mut self, ui: &mut Ui) -> bool {
        let before = self.translator.lang();
        AppShell::new(WindowKey::main())
            .options_bar(
                true,
                |_| None,
                |ui, _, shell: &mut Shell| options_bar(ui, shell),
            )
            .start(
                Slot::new("tools"),
                |_| None,
                |ui, _, shell: &mut Shell| tool_rail(ui, &shell.translator),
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
            .body(|ui, _, shell: &mut Shell| shell.view.show(ui))
            .show(ui, self);
        before != self.translator.lang()
    }
}

fn unavailable(translator: &Translator, name: &str) -> String {
    format!(
        "{} ({})",
        translator.t(name),
        translator.t("not available yet")
    )
}

fn options_bar(ui: &mut Ui, shell: &mut Shell) {
    let Shell { translator, .. } = shell;
    let languages = translator.languages();
    let entries: Vec<_> = languages
        .iter()
        .map(|(lang, name)| Entry::new(*lang, name.clone()))
        .collect();
    let mut lang = translator.lang();
    let label = translator.t("Options").to_owned();
    let language = translator.t("Language").to_owned();
    Bar::new(label, BarKind::Options)
        .trailing(|ui, _| {
            Segmented::new(language.clone(), Bind::bound(&mut lang), &entries).show(ui);
        })
        .show(ui, |ui, _| {
            for name in BRUSH_OPTIONS {
                Button::new(translator.t(name).to_owned())
                    .enabled(false)
                    .tooltip(unavailable(translator, name))
                    .show(ui);
            }
            Divider::vertical().show(ui);
            Text::new(
                translator
                    .t("Brush tools are not available yet.")
                    .to_owned(),
            )
            .show(ui);
        });
    translator.set_lang(lang);
}

fn tool_rail(ui: &mut Ui, translator: &Translator) {
    ui.vertical_centered(|ui| {
        for tool in &TOOLS {
            IconButton::new(IconId::new(tool.icon))
                .label(translator.t(tool.name).to_owned())
                .tooltip(unavailable(translator, tool.name))
                .enabled(false)
                .show(ui);
        }
    });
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
        SideTab::Assets => assets(ui, translator),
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

fn assets(ui: &mut Ui, translator: &Translator) {
    Text::new(
        translator
            .t("The asset library is not available yet.")
            .to_owned(),
    )
    .show(ui);
    Button::new(translator.t("Import asset").to_owned())
        .enabled(false)
        .show(ui);
}

fn status_bar(ui: &mut Ui, shell: &mut Shell) {
    let Shell {
        translator, view, ..
    } = shell;
    let items = view.status(translator);
    Bar::new(translator.t("Status").to_owned(), BarKind::Status).show(ui, |ui, _| {
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                Divider::vertical().show(ui);
            }
            Text::new(item.clone()).show(ui);
        }
    });
}
