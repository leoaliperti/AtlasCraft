//! The Brush tab: the saved presets of the programmable brush, and a form to make or change one.

use atlascraft_core::asset::Category;
use atlascraft_core::scatter::{Align, Choice, DENSITY_RANGE, SCALE_RANGE, SPACING_RANGE};
use atlascraft_core::{Command, Document, Library, Preset};
use craft::behavior::IconId;
use craft::theme::variant::Variant;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::choice::{Segmented, Switch};
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, Sizing};
use craft::ui::display::{Elide, Text};
use craft::ui::form::{SliderField, SliderFieldLayout};
use craft::ui::pickers::Select;
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use craft::ui::value_drag::SliderScale;
use eframe::egui::{self, Ui};

use crate::asset_panel;
use crate::i18n::Translator;
use crate::kit;
use crate::nature;

/// The value of the picker that stands for "no asset".
const NONE: &str = "";

/// The preset being edited. It reaches the map only when saved.
pub struct BrushPanel {
    draft: Preset,
    /// The preset the draft was taken from, to notice that the brush in use changed.
    loaded: String,
}

impl Default for BrushPanel {
    fn default() -> Self {
        Self {
            draft: blank(),
            loaded: String::new(),
        }
    }
}

fn blank() -> Preset {
    Preset {
        name: "my_brush".to_owned(),
        assets: Vec::new(),
        density: 4.0,
        min_spacing: 2.0,
        yaw: 0.0,
        yaw_variation: 360.0,
        scale: [0.9, 1.1],
        align: Align::Upright,
        max_slope: 30.0,
        avoid_water: true,
        avoid_objects: true,
    }
}

fn is_builtin(name: &str) -> bool {
    atlascraft_core::scatter::builtin_presets()
        .iter()
        .any(|p| p.name == name)
}

/// What a user types as a name, in the characters a preset name may have.
fn tidy(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .map(|c| if c == ' ' || c == '-' { '_' } else { c })
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_')
        .take(64)
        .collect()
}

fn slider(
    ui: &mut Ui,
    name: &str,
    unit: &str,
    value: &mut f64,
    (min, max): (f64, f64),
    step: f64,
    scale: SliderScale,
) {
    SliderField::new(name.to_owned(), Bind::bound(value), min..=max)
        .layout(SliderFieldLayout::Stacked)
        .scale(scale)
        .step(step)
        .unit(unit.to_owned())
        .show(ui);
}

impl BrushPanel {
    /// Shows the tab. `selected` is the preset the brush paints with; the returned command saves
    /// or deletes one.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        document: &Document,
        library: &Library,
        selected: &mut String,
        translator: &Translator,
    ) -> Option<Command> {
        // The shell measures the panel with a run of its own, which a scroll area must not take
        // part in: it would exist twice in one frame.
        if craft::ui::runtime::measure::active(ui.ctx()) {
            return None;
        }
        let saved = nature::presets(document);
        let entries: Vec<_> = saved
            .iter()
            .map(|p| Entry::new(p.name.clone(), nature::preset_label(translator, &p.name)))
            .collect();
        let name = translator.t("Saved brushes").to_owned();
        kit::section(ui, &name);
        let new_brush = translator.t("New brush").to_owned();
        let mut start_new = false;
        ui.horizontal(|ui| {
            Select::new(name, Bind::bound(selected), &entries)
                .sizing(Sizing::FillWidth)
                .show(ui);
            start_new = IconButton::new(IconId::new("plus"))
                .label(new_brush.clone())
                .tooltip(new_brush.clone())
                .show(ui)
                .clicked();
        });
        if self.loaded != *selected
            && let Some(preset) = saved.iter().find(|p| p.name == *selected)
        {
            self.loaded.clone_from(selected);
            self.draft = preset.clone();
            // A built-in preset cannot be overwritten, so its copy gets another name.
            if is_builtin(selected) {
                self.draft.name = format!("my_{selected}");
            }
        }
        if start_new {
            self.draft = blank();
            let mut n = 2;
            while document.preset(&self.draft.name).is_some() {
                self.draft.name = format!("my_brush_{n}");
                n += 1;
            }
        }
        ui.add_space(4.0);
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("brush editor")
            .max_height((ui.available_height() - 8.0).max(80.0))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width() - 12.0);
                self.form(ui, document, library, selected, translator)
            })
            .inner
    }

    fn form(
        &mut self,
        ui: &mut Ui,
        document: &Document,
        library: &Library,
        selected: &mut String,
        translator: &Translator,
    ) -> Option<Command> {
        let t = |key: &'static str| translator.t(key).to_owned();
        let mut command = None;
        let name = translator.t("Name").to_owned();
        kit::section(ui, &name);
        TextField::new(name, Bind::bound(&mut self.draft.name))
            .sizing(Sizing::FillWidth)
            .show(ui);
        self.draft.name = tidy(&self.draft.name);
        let exists = document.presets().any(|p| p.name == self.draft.name);
        ui.horizontal(|ui| {
            let ready = !self.draft.assets.is_empty()
                && !self.draft.name.is_empty()
                && !is_builtin(&self.draft.name);
            let save = translator.t("Save brush").to_owned();
            if Button::new(save)
                .variant(Variant::PRIMARY)
                .enabled(ready)
                .show(ui)
                .clicked()
            {
                command = Some(Command::BrushPresetCreate(self.draft.clone()));
                selected.clone_from(&self.draft.name);
                self.loaded.clone_from(&self.draft.name);
            }
            let delete = translator.t("Delete brush").to_owned();
            if Button::new(delete)
                .icon(IconId::new("trash"))
                .variant(Variant::GHOST)
                .enabled(exists)
                .show(ui)
                .clicked()
            {
                command = Some(Command::BrushPresetDelete {
                    name: self.draft.name.clone(),
                });
            }
        });
        kit::section(ui, &t("Assets"));
        if self.draft.assets.is_empty() {
            kit::hint(ui, &t("Add at least one asset."));
        }

        let language = translator.catalogs().code(translator.lang()).to_owned();
        let label = |id: &str| {
            document.asset(id).or_else(|| library.get(id)).map_or_else(
                || id.to_owned(),
                |asset| asset_panel::name(asset, &language).to_owned(),
            )
        };
        let mut removed = None;
        for (index, choice) in self.draft.assets.iter_mut().enumerate() {
            ui.push_id(&choice.asset, |ui| {
                kit::card(ui, |ui| {
                    let asset = label(&choice.asset);
                    ui.horizontal(|ui| {
                        Text::new(asset.clone())
                            .role(TypeRole::BodyStrong)
                            .elide(Elide::End)
                            .show(ui);
                        kit::end_row(ui, |ui| {
                            let remove = format!("{} {asset}", translator.t("Remove"));
                            if IconButton::new(IconId::new("close"))
                                .label(remove.clone())
                                .tooltip(remove)
                                .show(ui)
                                .clicked()
                            {
                                removed = Some(index);
                            }
                        });
                    });
                    let weight = translator.t("weight");
                    SliderField::new(
                        weight.to_owned(),
                        Bind::bound(&mut choice.weight),
                        0.1..=10.0,
                    )
                    .layout(SliderFieldLayout::Inline)
                    .scale(SliderScale::Log)
                    .step(0.1)
                    .show(ui);
                });
            });
        }
        if let Some(index) = removed {
            self.draft.assets.remove(index);
        }
        let mut others: Vec<(String, String)> = library
            .assets()
            .filter(|a| a.info().category != Category::Foundations)
            .filter(|a| self.draft.assets.iter().all(|c| c.asset != a.id()))
            .map(|a| (a.id().to_owned(), label(a.id())))
            .collect();
        others.sort_by_key(|(_, name)| name.to_lowercase());
        let add = t("Add asset");
        let entries: Vec<_> = std::iter::once(Entry::new(NONE.to_owned(), add.clone()))
            .chain(others.into_iter().map(|(id, name)| Entry::new(id, name)))
            .collect();
        let mut picked = NONE.to_owned();
        Select::new(add, Bind::bound(&mut picked), &entries)
            .sizing(Sizing::FillWidth)
            .show(ui);
        if picked != NONE {
            self.draft.assets.push(Choice {
                asset: picked,
                weight: 1.0,
            });
        }

        let draft = &mut self.draft;
        kit::section(ui, &t("Placement"));
        slider(
            ui,
            &t("Density (per 100 m²)"),
            "",
            &mut draft.density,
            (0.1, DENSITY_RANGE.1.min(50.0)),
            0.1,
            SliderScale::Log,
        );
        slider(
            ui,
            &t("Minimum spacing"),
            "m",
            &mut draft.min_spacing,
            (SPACING_RANGE.0, SPACING_RANGE.1.min(30.0)),
            0.5,
            SliderScale::Linear,
        );
        slider(
            ui,
            &t("Facing"),
            "°",
            &mut draft.yaw,
            (0.0, 360.0),
            15.0,
            SliderScale::Linear,
        );
        slider(
            ui,
            &t("Random rotation"),
            "°",
            &mut draft.yaw_variation,
            (0.0, 360.0),
            15.0,
            SliderScale::Linear,
        );
        let [mut low, mut high] = draft.scale;
        let range = (SCALE_RANGE.0, 3.0);
        slider(
            ui,
            &t("Smallest scale"),
            "×",
            &mut low,
            range,
            0.05,
            SliderScale::Linear,
        );
        slider(
            ui,
            &t("Largest scale"),
            "×",
            &mut high,
            range,
            0.05,
            SliderScale::Linear,
        );
        // Whichever was moved takes the other along.
        if low != draft.scale[0] {
            high = high.max(low);
        }
        draft.scale = [low.min(high), high];
        kit::section(ui, &t("Alignment"));
        let aligns = [
            Entry::new(Align::Upright, t("Upright")),
            Entry::new(Align::Slope, t("Follow slope")),
        ];
        Segmented::new(t("Alignment"), Bind::bound(&mut draft.align), &aligns)
            .sizing(Sizing::FillWidth)
            .show(ui);
        kit::section(ui, &t("Exclusions"));
        slider(
            ui,
            &t("Steepest slope"),
            "°",
            &mut draft.max_slope,
            (0.0, 90.0),
            1.0,
            SliderScale::Linear,
        );
        Switch::new(Bind::bound(&mut draft.avoid_water))
            .label(t("Not on water"))
            .show(ui);
        Switch::new(Bind::bound(&mut draft.avoid_objects))
            .label(t("Not on objects"))
            .show(ui);
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_names_become_names_the_map_accepts() {
        assert_eq!(tidy("Beach Umbrellas-2!"), "beach_umbrellas_2");
    }
}
