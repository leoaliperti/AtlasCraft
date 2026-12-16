//! The Assets tab: the library by category, with search, from which assets are dragged onto the
//! map.

use std::collections::BTreeMap;
use std::sync::Arc;

use atlascraft_core::asset::Category;
use atlascraft_core::{Asset, Library};
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Props as _, Show as _, Sizing};
use craft::ui::display::Text;
use craft::ui::text::TextField;
use eframe::egui::{self, Pos2, Rect, Sense, Ui, Vec2};

use crate::i18n::Translator;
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

/// Side of a thumbnail on screen, in points.
const THUMBNAIL: f32 = 40.0;

#[derive(Default)]
pub struct AssetPanel {
    search: String,
    /// One picture per asset, with the version of the asset it shows.
    pictures: BTreeMap<String, (Arc<Asset>, egui::TextureHandle)>,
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

impl AssetPanel {
    /// Draws the tab. Returns the id of an asset the user started to drag.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        library: &Library,
        translator: &Translator,
    ) -> Option<String> {
        let search = translator.t("Search assets").to_owned();
        TextField::new(search.clone(), Bind::bound(&mut self.search))
            .placeholder(search)
            .sizing(Sizing::FillWidth)
            .show(ui);
        Text::new(translator.t("Drag an asset onto the map.").to_owned()).show(ui);
        ui.separator();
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
                for (category, title) in CATEGORIES {
                    let mut group = found.iter().filter(|a| a.info().category == category);
                    let Some(first) = group.next() else {
                        continue;
                    };
                    ui.add_space(6.0);
                    let heading = egui::RichText::new(translator.t(title))
                        .strong()
                        .color(ui.visuals().text_color());
                    ui.label(heading);
                    let placeable = category != Category::Foundations;
                    if !placeable {
                        Text::new(translator.t("Added under buildings").to_owned()).show(ui);
                    }
                    for asset in std::iter::once(first).chain(group) {
                        if self.row(ui, asset, name(asset, &language), placeable) {
                            dragged = Some(asset.id().to_owned());
                        }
                    }
                }
                if found.is_empty() {
                    Text::new(translator.t("No assets found.").to_owned()).show(ui);
                }
            });
        if !library.problems().is_empty() {
            let refused = translator.t("Assets that could not be loaded");
            Text::new(format!("{refused}: {}", library.problems().len())).show(ui);
        }
        Button::new(translator.t("Import asset").to_owned())
            .enabled(false)
            .show(ui);
        dragged
    }

    /// One asset. Returns true when the user starts to drag it.
    fn row(&mut self, ui: &mut Ui, asset: &Arc<Asset>, name: &str, draggable: bool) -> bool {
        let sense = if draggable {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let size = Vec2::new(ui.available_width(), THUMBNAIL + 4.0);
        let (rect, response) = ui.allocate_exact_size(size, sense);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, draggable, name));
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
        let visuals = ui.visuals();
        if draggable && response.hovered() {
            let outline = visuals.selection.stroke;
            ui.painter()
                .rect_stroke(rect, 4.0, outline, egui::StrokeKind::Inside);
        }
        let picture = Rect::from_min_size(rect.min + Vec2::splat(2.0), Vec2::splat(THUMBNAIL));
        if let Some((_, texture)) = self.pictures.get(id) {
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            ui.painter()
                .image(texture.id(), picture, uv, egui::Color32::WHITE);
        }
        ui.painter().text(
            Pos2::new(picture.right() + 8.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            name,
            egui::TextStyle::Body.resolve(ui.style()),
            visuals.text_color(),
        );
        if draggable && response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        response.drag_started_by(egui::PointerButton::Primary)
    }
}
