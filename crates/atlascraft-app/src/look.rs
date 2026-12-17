//! The look of the window: AtlasCraft's own theme and the appearance the user picks for it.

use std::path::PathBuf;
use std::sync::Arc;

use craft::theme::{ModeChoice, ThemeDef, format};
use craft::ui::runtime::env::RootEnv;

/// The bundled theme: slate surfaces that let the map stand out, with a violet accent that is
/// neither the water, the land nor the orange of what agents changed.
const THEME: &[u8] = include_bytes!("../assets/atlas-theme.json");

/// Light, dark or what the system uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance {
    Dark,
    Light,
    System,
}

impl Appearance {
    pub const ALL: [Appearance; 3] = [Appearance::Dark, Appearance::Light, Appearance::System];

    /// The English name, which is also the translation key.
    pub fn name(self) -> &'static str {
        match self {
            Appearance::Dark => "Dark",
            Appearance::Light => "Light",
            Appearance::System => "System",
        }
    }

    /// The word the choice is saved as.
    fn key(self) -> &'static str {
        match self {
            Appearance::Dark => "dark",
            Appearance::Light => "light",
            Appearance::System => "system",
        }
    }

    fn mode(self) -> ModeChoice {
        match self {
            Appearance::Dark => ModeChoice::Dark,
            Appearance::Light => ModeChoice::Light,
            Appearance::System => ModeChoice::System,
        }
    }
}

/// The file in the app's data folder that keeps the appearance between runs.
const FILE: &str = "appearance.txt";

/// The theme and the appearance in use.
pub struct Look {
    theme: Option<Arc<ThemeDef>>,
    pub appearance: Appearance,
    /// Where the appearance is kept; `None` keeps it for this run only.
    folder: Option<PathBuf>,
}

impl Look {
    /// The bundled theme, in the appearance saved in `folder`, else dark.
    pub fn load(folder: Option<PathBuf>) -> Self {
        let saved = folder
            .as_ref()
            .and_then(|dir| std::fs::read_to_string(dir.join(FILE)).ok())
            .and_then(|text| Appearance::ALL.into_iter().find(|a| a.key() == text.trim()));
        let mut look = Self::default();
        if let Some(appearance) = saved {
            look.appearance = appearance;
        }
        look.folder = folder;
        look
    }

    /// Keeps the appearance for the next run. A failure only costs the choice, so it is logged.
    pub fn save(&self) {
        let Some(dir) = &self.folder else {
            return;
        };
        let written = std::fs::create_dir_all(dir).and_then(|()| {
            craft_atomic::atomic_write(&dir.join(FILE), self.appearance.key().as_bytes())
        });
        if let Err(error) = written {
            log::warn!("cannot keep the appearance: {error}");
        }
    }
}

impl Default for Look {
    fn default() -> Self {
        let theme = match format::parse(THEME) {
            Ok(file) => Some(Arc::new(file.theme)),
            Err(errors) => {
                log::warn!("the bundled theme does not load: {errors}");
                None
            }
        };
        Self {
            theme,
            // A map editor is easier on the eyes in the dark, and the map stands out more.
            appearance: Appearance::Dark,
            folder: None,
        }
    }
}

impl Look {
    /// The root values each frame starts from.
    pub fn root(&self) -> RootEnv {
        let root = RootEnv::new().mode(self.appearance.mode());
        match &self.theme {
            Some(theme) => root.library_theme(Arc::clone(theme)),
            None => root,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::theme::{Appearance as Shown, Contrast, Mode, Size, TextSize, resolve};

    /// The appearance picked in one run is the one the next run starts with.
    #[test]
    fn the_appearance_lasts_from_one_run_to_the_next() {
        let dir = std::env::temp_dir().join(format!("atlascraft-look-{}", std::process::id()));
        assert_eq!(Look::load(Some(dir.clone())).appearance, Appearance::Dark);
        let mut look = Look::load(Some(dir.clone()));
        look.appearance = Appearance::Light;
        look.save();
        assert_eq!(Look::load(Some(dir.clone())).appearance, Appearance::Light);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The bundled theme loads, and every text and state colour reads on its surfaces in both
    /// modes, so a slip in the file shows up here and not as unreadable labels.
    #[test]
    fn the_theme_loads_and_reads_in_both_modes() {
        let file = format::parse(THEME).unwrap();
        for mode in [Mode::Dark, Mode::Light] {
            let appearance = Shown {
                mode,
                contrast: Contrast::Standard,
                size: Size::default(),
                text_size: TextSize::default(),
                reduced_motion: false,
            };
            let resolved = resolve(&file.theme, appearance, None);
            assert!(
                resolved.warnings.is_empty(),
                "{mode:?}: {:?}",
                resolved.warnings
            );
        }
    }
}
