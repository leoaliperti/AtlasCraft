//! Translations of the application strings: the English text is the key.

use std::sync::Arc;

use craft::i18n::{Embedded, I18n, Lang};

static CATALOGS: &Embedded = &[("it", "", include_str!("../i18n/it.tsv"))];

/// The catalogs and the language in use.
pub struct Translator {
    catalogs: Arc<I18n>,
    lang: Lang,
}

impl Translator {
    /// Loads the catalogs. `code` picks the language; without it the system language is used.
    pub fn new(code: Option<&str>) -> Result<Self, String> {
        let (catalogs, problems) = I18n::new(CATALOGS, &["it"]);
        for problem in problems {
            log::warn!("translation catalog: {problem}");
        }
        let lang = match code {
            Some(code) => catalogs
                .from_code(code)
                .ok_or_else(|| format!("unsupported language: {code}"))?,
            None => catalogs.system_lang(),
        };
        Ok(Self {
            catalogs: Arc::new(catalogs),
            lang,
        })
    }

    /// `source` in the current language, or `source` itself when there is no translation.
    pub fn t<'a>(&'a self, source: &'a str) -> &'a str {
        self.catalogs.t(self.lang, source)
    }

    pub fn catalogs(&self) -> &Arc<I18n> {
        &self.catalogs
    }

    pub fn lang(&self) -> Lang {
        self.lang
    }

    pub fn set_lang(&mut self, lang: Lang) {
        self.lang = lang;
    }

    /// The offered languages with their own names.
    pub fn languages(&self) -> Vec<(Lang, String)> {
        self.catalogs
            .languages()
            .into_iter()
            .map(|lang| (lang, self.catalogs.name(lang).to_owned()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every literal passed to `t("…")` in the interface code.
    fn literals(source: &str) -> impl Iterator<Item = &str> {
        source
            .split(".t(")
            .skip(1)
            .filter_map(|rest| rest.trim_start().strip_prefix('"'))
            .filter_map(|rest| rest.split_once('"').map(|(key, _)| key))
    }

    #[test]
    fn italian_covers_every_interface_string() {
        let italian = Translator::new(Some("it")).unwrap();
        assert_eq!(italian.catalogs().check_all(), Vec::<String>::new());
        let used = [
            include_str!("shell.rs"),
            include_str!("view.rs"),
            include_str!("files.rs"),
            include_str!("asset_panel.rs"),
            include_str!("chat_panel.rs"),
            include_str!("brush_panel.rs"),
            include_str!("nature.rs"),
            include_str!("way.rs"),
            include_str!("selection_bar.rs"),
            include_str!("export.rs"),
        ]
        .into_iter()
        .flat_map(literals);
        let listed = crate::shell::TOOLS
            .iter()
            .map(|tool| tool.name)
            .chain(crate::shell::BRUSH_OPTIONS)
            .chain(["Walk", "Fly"])
            .chain(crate::look::Appearance::ALL.map(crate::look::Appearance::name))
            .chain(["Placement"])
            .chain([
                "Export map",
                "Folder",
                "Files written",
                "Objects",
                "Roads",
                "The ground was simplified to one vertex every {n} samples.",
                "The map is larger than the largest Landscape: heights were resampled to {n} m per quad.",
            ])
            .chain(crate::asset_panel::CATEGORIES.map(|(_, name)| name))
            .chain([crate::view::PAINT_REFUSED, crate::view::OBJECT_REFUSED, crate::view::ROAD_REFUSED, crate::view::PLACE_REFUSED])
            .chain(["Smooth curve", "Sharp corner", "Delete point", "Delete stretch", "A stretch of road would be too short or too long"])
            .chain([
                "Density (per 100 m²)",
                "Minimum spacing",
                "Facing",
                "Random rotation",
                "Smallest scale",
                "Largest scale",
                "Alignment",
                "Upright",
                "Follow slope",
                "Exclusions",
                "Steepest slope",
                "Not on water",
                "Not on objects",
                "Add asset",
                "Add at least one asset.",
                "Width",
                "Depth",
                "Level",
                "Preset",
                "Radius",
                "Edit brush",
                "Terrain",
                "Vegetation",
                "Water",
                "Objects",
                "Click points or drag a line downstream; Enter or double-click makes the river, Backspace takes a point back, Esc cancels",
                "Click to fill the basin; [ and ] change the water level",
                "Click points or drag a line; Enter, double-click or right-click makes the road, Backspace takes a point back, Esc cancels. Click an existing road to edit it, Ctrl+click to start on it",
                "Click points or drag a line; Enter, double-click or right-click makes the path, Backspace takes a point back, Esc cancels. Click an existing road to edit it, Ctrl+click to start on it",
                "Lanes",
                "One-way",
                "Sidewalks",
                "Map sidewalk",
                "Map max slope",
                "Smoothing",
                "Drag to paint; release to confirm, Esc to cancel",
                "Lake area",
                "Items to add",
                "off the ground",
                "in water",
                "too steep",
                "on objects",
                "too close",
            ])
            .chain([
                "Drag to paint the ground and the roads; [ and ] change the radius, Esc cancels",
                "Surface",
                "Zone",
                "Name",
                "Remove start point",
                "Remove bounds",
                "Delete zone",
                "Drag around the playable area, or click its corners and press Enter; Backspace takes a corner back, Esc cancels",
                "Drag around the zone, or click its corners and press Enter; Backspace takes a corner back, Esc cancels",
            ])
            .chain([
                "Roundabout (O)",
                "it needs at least two roads",
                "footpaths cannot join one",
                "radius below the minimum for its lanes",
                "a road is too short to reach it",
                "a branch does not reach the ring",
                "neighbouring roads are too close; use a larger radius",
                "no room for the splitter island; widen the opening",
            ])
            .chain([
                "Turn with the wheel; click or Shift+R to confirm, Esc to cancel",
                "Turn with the wheel; release to place, Esc to cancel",
                "Release to place, R or Shift+R to turn, Esc to cancel",
                "Drag to move, R or Shift+R to turn, Del to delete",
            ])
            .chain(["Sign in inside the terminal, then press Check again."]);
        let missing: Vec<&str> = used
            .chain(listed)
            .filter(|key| italian.catalogs().get(italian.lang(), "", key).is_none())
            .collect();
        assert_eq!(missing, Vec::<&str>::new());
    }
}
