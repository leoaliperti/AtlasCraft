//! The Assets tab: the library by category, with search, from which assets are dragged onto the
//! map.

use std::collections::BTreeMap;
use std::sync::Arc;

use atlascraft_cli::files::Files;
use atlascraft_cli::session::import_asset;
use atlascraft_core::asset::Category;
use atlascraft_core::{Asset, Library};
use craft::behavior::IconId;
use craft::dialogs::{Answer, Dialogs, FileDialog, Wake};
use craft::theme::ColorToken;
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Props as _, Show as _, Sizing};
use craft::ui::display::{Badge, Text};
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use eframe::egui::{self, Pos2, Rect, Sense, Ui, Vec2};

use crate::i18n::Translator;
use crate::kit;
use crate::session::Session;
use crate::thumbnail;

/// The categories in the order they are listed, with their names.
pub const CATEGORIES: [(Category, &str); 6] = [
    (Category::Buildings, "Buildings"),
    (Category::Vegetation, "Vegetation"),
    (Category::Street, "Street furniture"),
    (Category::Vehicles, "Vehicles"),
    (Category::Nature, "Nature"),
    (Category::Foundations, "Foundations"),
];

/// The narrowest a tile of the grid gets, in points.
const TILE: f32 = 76.0;
/// Room between tiles, in points.
const GAP: f32 = 8.0;

#[derive(Default)]
pub struct AssetPanel {
    search: String,
    /// One picture per asset, with the version of the asset it shows.
    pictures: BTreeMap<String, (Arc<Asset>, egui::TextureHandle)>,
    /// The folder dialog of the Import button, made when the panel is first drawn.
    dialogs: Option<Dialogs<()>>,
    /// What the last import did, or why it was refused.
    message: Option<String>,
}

/// The name of an asset in the interface language, else in English.
pub fn name<'a>(asset: &'a Asset, language: &str) -> &'a str {
    let names = &asset.info().name;
    names
        .get(language)
        .or_else(|| names.get("en"))
        .map_or_else(|| asset.id(), String::as_str)
}

fn matches(asset: &Asset, language: &str, search: &str) -> bool {
    let search = search.trim().to_lowercase();
    [name(asset, language), name(asset, "en"), asset.id()]
        .iter()
        .any(|text| text.to_lowercase().contains(&search))
}

/// Imports the folder the dialog gave, through the same function as the `asset_import` tool.
/// Returns the text to show, or nothing when the dialog was cancelled.
fn answered(
    answer: Answer,
    library: &mut Arc<Library>,
    session: &mut Session,
    translator: &Translator,
) -> Option<String> {
    let folder = match answer {
        Answer::Paths(paths) => paths.into_iter().next()?,
        Answer::Unavailable(why) => {
            return Some(format!("{}: {why}", translator.t("No file dialog")));
        }
        Answer::Cancelled | Answer::Saved { .. } | Answer::Message(_) => return None,
    };
    match import_asset(session.document(), library, &Files::unconfined(), &folder) {
        Ok(report) => {
            session.use_library(library);
            let id = report["id"].as_str().unwrap_or_default();
            Some(format!("{}: {id}", translator.t("Imported asset")))
        }
        Err(error) => Some(format!(
            "{}: {error}",
            translator.t("Could not import the asset")
        )),
    }
}

impl AssetPanel {
    /// Draws the tab. Returns the id of an asset the user started to drag.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        library: &mut Arc<Library>,
        session: &mut Session,
        translator: &Translator,
    ) -> Option<String> {
        let search = translator.t("Search assets").to_owned();
        TextField::new(search.clone(), Bind::bound(&mut self.search))
            .placeholder(search)
            .sizing(Sizing::FillWidth)
            .show(ui);
        kit::hint(ui, translator.t("Drag an asset onto the map."));
        ui.add_space(2.0);
        let language = translator.catalogs().code(translator.lang()).to_owned();
        let mut found: Vec<&Arc<Asset>> = library
            .assets()
            .filter(|a| matches(a, &language, &self.search))
            .collect();
        found.sort_by_cached_key(|a| name(a, &language).to_lowercase());
        let mut dragged = None;
        // The shell measures the panel's width with a run of its own, which a scroll area must not
        // take part in: it would exist twice in one frame.
        if craft::ui::runtime::measure::active(ui.ctx()) {
            return None;
        }
        egui::ScrollArea::vertical()
            .id_salt("asset library")
            .max_height((ui.available_height() - 64.0).max(80.0))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Room for the scroll bar, so that the last column is not under it.
                ui.set_width(ui.available_width() - 10.0);
                for (category, title) in CATEGORIES {
                    let group: Vec<_> = found
                        .iter()
                        .filter(|a| a.info().category == category)
                        .collect();
                    if group.is_empty() {
                        continue;
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        Text::new(translator.t(title).to_owned())
                            .role(TypeRole::BodyStrong)
                            .show(ui);
                        Badge::count(u32::try_from(group.len()).unwrap_or(u32::MAX)).show(ui);
                    });
                    let placeable = category != Category::Foundations;
                    if !placeable {
                        kit::hint(ui, translator.t("Added under buildings"));
                    }
                    ui.add_space(2.0);
                    let width = ui.available_width();
                    let columns = ((width + GAP) / (TILE + GAP)).floor().max(1.0) as usize;
                    let side = (width - GAP * (columns as f32 - 1.0)) / columns as f32;
                    for row in group.chunks(columns) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = GAP;
                            for asset in row {
                                if self.tile(ui, asset, name(asset, &language), placeable, side) {
                                    dragged = Some(asset.id().to_owned());
                                }
                            }
                        });
                        ui.add_space(GAP - ui.spacing().item_spacing.y);
                    }
                }
                if found.is_empty() {
                    kit::empty_state(
                        ui,
                        "search",
                        translator.t("No assets found."),
                        translator.t("Try another word, or import an asset of your own."),
                        None,
                    );
                }
            });
        if !library.problems().is_empty() {
            let refused = translator.t("Assets that could not be loaded");
            let text = format!("{refused}: {}", library.problems().len());
            kit::notice(ui, Tone::Warn, &text, None);
        }
        self.import_control(ui, library, session, translator);
        dragged
    }

    /// The Import button, the folder dialog it opens, and what the last import did.
    fn import_control(
        &mut self,
        ui: &mut Ui,
        library: &mut Arc<Library>,
        session: &mut Session,
        translator: &Translator,
    ) {
        let context = ui.ctx().clone();
        let dialogs = self
            .dialogs
            .get_or_insert_with(|| Dialogs::new(Wake::new(move || context.request_repaint())));
        let busy = dialogs.is_open() || dialogs.queued() > 0;
        let answers = dialogs.take_answers();
        dialogs.show_pending(None::<&eframe::Frame>);
        for ((), answer) in answers {
            if let Some(message) = answered(answer, library, session, translator) {
                self.message = Some(message);
            }
        }
        ui.add_space(4.0);
        if Button::new(translator.t("Import asset").to_owned())
            .icon(IconId::new("import"))
            .sizing(Sizing::FillWidth)
            .enabled(!busy)
            .show(ui)
            .clicked()
            && let Some(dialogs) = self.dialogs.as_mut()
        {
            let title = translator.t("Choose the asset folder").to_owned();
            dialogs.ask(FileDialog::folder().title(title), ());
        }
        if let Some(message) = &self.message {
            kit::hint(ui, message);
        }
    }

    /// One asset as a tile: its picture over its name. Returns true when the user starts to drag
    /// it.
    fn tile(
        &mut self,
        ui: &mut Ui,
        asset: &Arc<Asset>,
        name: &str,
        draggable: bool,
        side: f32,
    ) -> bool {
        let sense = if draggable {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let label_height = 30.0;
        let size = Vec2::new(side, side + label_height);
        let (rect, response) = ui.allocate_exact_size(size, sense);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, draggable, name));
        let response = response.on_hover_text(name);
        if !ui.is_rect_visible(rect) {
            return false;
        }
        let id = asset.id();
        if !self
            .pictures
            .get(id)
            .is_some_and(|(shown, _)| Arc::ptr_eq(shown, asset))
        {
            let texture = ui.ctx().load_texture(
                format!("asset {id}"),
                thumbnail::render(asset),
                egui::TextureOptions::LINEAR,
            );
            self.pictures
                .insert(id.to_owned(), (Arc::clone(asset), texture));
        }
        let hovered = draggable && response.hovered();
        let well = Rect::from_min_size(rect.min, Vec2::splat(side));
        let radius = egui::CornerRadius::same(kit::CARD_RADIUS);
        let fill = if hovered {
            ColorToken::StateHover
        } else {
            ColorToken::SurfaceRaised
        };
        let painter = ui.painter();
        painter.rect_filled(well, radius, kit::token(ui, fill));
        let edge = if hovered {
            egui::Stroke::new(1.5, kit::token(ui, ColorToken::AccentSolid))
        } else {
            egui::Stroke::new(1.0, kit::token(ui, ColorToken::LineDivider))
        };
        painter.rect_stroke(well, radius, edge, egui::StrokeKind::Inside);
        let picture = well.shrink(side * 0.12);
        if let Some((_, texture)) = self.pictures.get(id) {
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            let tint = if draggable {
                egui::Color32::WHITE
            } else {
                egui::Color32::from_white_alpha(140)
            };
            painter.image(texture.id(), picture, uv, tint);
        }
        let ink = if hovered {
            ColorToken::TextNormal
        } else {
            ColorToken::TextMuted
        };
        let font = egui::TextStyle::Small.resolve(ui.style());
        let galley = ui.fonts_mut(|fonts| {
            let mut job =
                egui::text::LayoutJob::simple(name.to_owned(), font, kit::token(ui, ink), side);
            job.wrap.max_rows = 2;
            job.halign = egui::Align::Center;
            fonts.layout_job(job)
        });
        let at = Pos2::new(well.center().x, well.bottom() + 4.0);
        ui.painter().galley(at, galley, kit::token(ui, ink));
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        response.drag_started_by(egui::PointerButton::Primary)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use atlascraft_core::Document;

    use super::*;

    #[test]
    fn import_adds_a_folder_and_refuses_one_with_the_wrong_name() {
        let bench = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/library/bench");
        let root = std::env::temp_dir().join(format!("atlascraft-import-{}", std::process::id()));
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(bench.join("asset.json")).unwrap()).unwrap();
        let mut renamed = json;
        renamed["id"] = serde_json::json!("bench_copy");
        let good = root.join("bench_copy");
        let misnamed = root.join("other");
        for folder in [&good, &misnamed] {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join("asset.json"), renamed.to_string()).unwrap();
            fs::copy(bench.join("model.glb"), folder.join("model.glb")).unwrap();
        }
        let translator = Translator::new(Some("it")).unwrap();
        let mut library = Arc::new(Library::builtin(None));
        let mut session = Session::new(Document::default());

        let imported = answered(
            Answer::Paths(vec![good]),
            &mut library,
            &mut session,
            &translator,
        );
        assert!(library.get("bench_copy").is_some());
        assert!(imported.is_some_and(|text| text.starts_with(translator.t("Imported asset"))));

        let refused = answered(
            Answer::Paths(vec![misnamed]),
            &mut library,
            &mut session,
            &translator,
        );
        assert!(
            refused
                .is_some_and(|text| text.starts_with(translator.t("Could not import the asset")))
        );
        fs::remove_dir_all(&root).unwrap();
    }
}
