//! The river, lake, forest, programmable brush, surface and place tools: what the pointer and
//! keys draw, and the commands that drawing stands for. Nothing changes the map until it is confirmed; until
//! then the same commands are tried on a copy of the map to show their result.

use atlascraft_core::places::MAX_CORNERS;
use atlascraft_core::road_model::graph::RoadError;
use atlascraft_core::scatter::{DENSITY_RANGE, builtin_presets};
use atlascraft_core::surface::Surface;
use atlascraft_core::{Command, CommandError, Document, Preset, water::LakeProblem};

use crate::i18n::Translator;
use crate::way;

/// Distance in metres under which a second click ends a river or road.
const FINISH_DISTANCE: f64 = 1.5;
/// Longest name a preset may have.
const NAME_LENGTH: usize = 64;

/// The tools that draw water, roads or outlines, scatter instances, or paint surfaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    River,
    Lake,
    Forest,
    Brush,
    Road,
    Path,
    /// What the ground and the roads are covered with.
    Surface,
    /// Where play starts.
    Start,
    /// The outline of the playable area.
    Bounds,
    /// The outline of a named zone.
    Zone,
}

impl Kind {
    /// Whether it draws a line that is confirmed: a river, road, path or outline.
    pub fn is_line(self) -> bool {
        matches!(self, Self::River | Self::Road | Self::Path) || self.is_outline()
    }

    /// Whether its line goes around an area and closes itself.
    pub fn is_outline(self) -> bool {
        matches!(self, Self::Bounds | Self::Zone)
    }
}

/// The settings of these tools in the options bar.
#[derive(Clone, Debug)]
pub struct Settings {
    pub river_width: f64,
    pub river_depth: f64,
    /// Height of the water of new lakes.
    pub lake_level: f64,
    /// Radius of the forest and programmable brushes in metres.
    pub radius: f64,
    pub forest: String,
    /// Trees per 100 square metres.
    pub density: f64,
    /// The preset of the programmable brush.
    pub preset: String,
    pub way: way::Settings,
    /// The surface to paint; `None` takes the paint off.
    pub surface: Option<Surface>,
    pub surface_radius: f64,
    pub zone: ZoneChoice,
}

/// The zone the zone tool works on.
#[derive(Clone, Debug, Default)]
pub struct ZoneChoice {
    /// The zone whose outline is drawn again; `None` draws a new one.
    pub id: Option<u64>,
    /// The name as it is being typed.
    pub name: String,
    /// The name the map had when it was last read.
    read: String,
}

impl ZoneChoice {
    /// Follows the map, and returns the command that gives the chosen zone the name typed for
    /// it. `typing` says that the name is still being typed; `word` starts the names of new
    /// zones.
    pub fn update(&mut self, document: &Document, typing: bool, word: &str) -> Option<Command> {
        let places = document.places();
        let Some(zone) = self.id.and_then(|id| places.zone(id)) else {
            // The zone was deleted or undone, or none is chosen.
            let left = self.id.take().is_some();
            let taken = |name: &str| places.zones().any(|zone| zone.name == name);
            if left || (!typing && (self.name.trim().is_empty() || taken(&self.name))) {
                let mut number = 1;
                while taken(&format!("{word} {number}")) {
                    number += 1;
                }
                self.name = format!("{word} {number}");
            }
            self.read.clear();
            return None;
        };
        if self.read != zone.name {
            self.read.clone_from(&zone.name);
            self.name.clone_from(&zone.name);
            return None;
        }
        if typing || self.name == self.read {
            return None;
        }
        let name = self.name.trim().to_owned();
        // Whatever the map makes of it, the field shows the name of the map again.
        self.read.clear();
        (!name.is_empty()).then_some(Command::ZoneSet {
            id: zone.id,
            name: Some(name),
            points: None,
        })
    }
}

impl Default for Settings {
    fn default() -> Self {
        let first = builtin_presets().into_iter().next();
        let (forest, density) = first.map_or_else(Default::default, |p| (p.name, p.density));
        Self {
            river_width: 8.0,
            river_depth: 2.0,
            lake_level: 2.0,
            radius: 15.0,
            preset: forest.clone(),
            forest,
            density,
            way: way::Settings::default(),
            surface: Some(Surface::BrokenAsphalt),
            surface_radius: 4.0,
            zone: ZoneChoice::default(),
        }
    }
}

/// The name of a surface as the user sees it; `None` is the one that takes paint off.
pub fn surface_label(translator: &Translator, surface: Option<Surface>) -> String {
    let name = match surface {
        None => translator.t("None (erase)"),
        Some(Surface::Asphalt) => translator.t("Asphalt"),
        Some(Surface::BrokenAsphalt) => translator.t("Broken asphalt"),
        Some(Surface::Grass) => translator.t("Grass"),
        Some(Surface::Gravel) => translator.t("Gravel"),
        Some(Surface::Mud) => translator.t("Mud"),
        Some(Surface::Slippery) => translator.t("Slippery"),
    };
    name.to_owned()
}

/// The name of a preset as the user sees it.
pub fn preset_label(translator: &Translator, name: &str) -> String {
    let built_in = match name {
        "forest_mixed" => translator.t("Mixed forest"),
        "forest_pine" => translator.t("Pine forest"),
        "forest_broadleaf" => translator.t("Broadleaf forest"),
        "forest_palm" => translator.t("Palm grove"),
        _ => name,
    };
    built_in.to_owned()
}

/// The presets the programmable brush can paint with: the built-in ones, then the map's.
pub fn presets(document: &Document) -> Vec<Preset> {
    builtin_presets()
        .into_iter()
        .chain(document.presets().cloned())
        .collect()
}

/// Why the map refused, in the words of the interface where it has them.
pub fn explain(translator: &Translator, error: &CommandError) -> String {
    let t = |key| translator.t(key).to_owned();
    match error {
        CommandError::RiverCut(depth) => format!(
            "{} ({depth:.0} m)",
            t("The river would cut too deep: draw it downhill, from the source to the mouth")
        ),
        CommandError::RiverOffMap => t("There is no ground along the river"),
        CommandError::RiverLength => t("The river is too short or too long"),
        CommandError::Lake(LakeProblem::NoGround) => t("There is no ground here"),
        CommandError::Lake(LakeProblem::NotBelowLevel { ground, .. }) => format!(
            "{} ({ground:.1} m)",
            t("The ground here is not below the water level")
        ),
        CommandError::Lake(LakeProblem::Leaks { .. }) => {
            t("The water would leak into the sea: lower the level or close the basin")
        }
        CommandError::Lake(LakeProblem::TooLarge) => t("The lake would be too large"),
        CommandError::PaintTooLarge => {
            t("Too much at once: use a smaller radius, a shorter stroke or a lower density")
        }
        CommandError::TooManyInstances => t("The map cannot hold more painted instances"),
        CommandError::RoadPoints => t("The road is too short"),
        CommandError::PointCount => t("The line has too many points"),
        CommandError::Road(RoadError::ArmsTooClose) => {
            t("Two roads would leave a junction almost on top of each other")
        }
        CommandError::Road(RoadError::Limit(_)) => t("The map cannot hold more roads"),
        CommandError::Road(RoadError::Invalid("segment length")) => {
            t("A stretch of road would be too short or too long")
        }
        CommandError::Road(RoadError::Invalid("stroke adds no road")) => {
            t("The line adds no new road")
        }
        CommandError::Road(RoadError::Roundabout(reason)) => {
            format!("{}: {}", t("The roundabout does not fit"), t(reason))
        }
        CommandError::Road(RoadError::Invalid(reason)) => {
            format!("{}: {}", t("The road cannot be built"), t(reason))
        }
        CommandError::Road(RoadError::UnknownNode | RoadError::UnknownSegment) => {
            t("That part of the road no longer exists")
        }
        CommandError::Road(RoadError::Format(detail)) => {
            format!("{}: {detail}", t("Cannot read the road network"))
        }
        CommandError::NotFinite(name) => format!("{}: {name}", t("A value is not a number")),
        CommandError::OutOfRange(name) => format!("{}: {name}", t("A value is out of range")),
        CommandError::StrokeTooLarge => {
            t("The stroke is too large: use a smaller radius or a shorter stroke")
        }
        CommandError::MapFull => t("The map cannot grow any further"),
        CommandError::NothingToContinue => t("There is no stroke to continue"),
        CommandError::GroupOpen => t("A group of changes is already open"),
        CommandError::NoGroup => t("No group of changes is open"),
        CommandError::NothingToUndo => t("Nothing to undo"),
        CommandError::NothingToRedo => t("Nothing to redo"),
        CommandError::UnknownAsset(id) => format!("{}: {id}", t("This asset is not available")),
        CommandError::UnknownObject(_) => t("That object no longer exists"),
        CommandError::MissingFoundation(id) => {
            format!(
                "{}: {id}",
                t("The foundation this asset needs is not available")
            )
        }
        CommandError::FoundationAlone(_) => {
            t("A foundation cannot be placed alone: it comes with the asset that stands on it")
        }
        CommandError::TooManyObjects => t("The map cannot hold more objects"),
        CommandError::RiverPoints => t("A river has too few or too many points"),
        CommandError::TooManyRivers => t("The map cannot hold more or longer rivers"),
        CommandError::UnknownRiver(_) => t("That river no longer exists"),
        CommandError::TooManyLakes => t("The map cannot hold more lakes"),
        CommandError::UnknownLake(_) => t("That lake no longer exists"),
        CommandError::NoRoundabout(_) => t("There is no roundabout here"),
        CommandError::PresetName => t("A brush name is 1 to 64 characters of a-z, 0-9 and _"),
        CommandError::PresetAssets => t("A brush has too few or too many assets"),
        CommandError::BuiltinPreset(name) => format!(
            "{}: {name}",
            t("A built-in brush cannot be replaced, choose another name")
        ),
        CommandError::TooManyPresets => t("The map cannot hold more brushes"),
        CommandError::UnknownPreset(name) => format!("{}: {name}", t("There is no such brush")),
        CommandError::OutlineCorners => t("The outline has too few or too many corners"),
        CommandError::OutlineShape => t("The outline crosses or touches itself, or is too small"),
        CommandError::ZoneName => t("A zone name is 1 to 64 characters"),
        CommandError::TooManyZones => t("The map cannot hold more zones"),
        CommandError::UnknownZone(_) => t("That zone no longer exists"),
        CommandError::NoStart => t("The map has no start"),
        CommandError::NoBounds => t("The map has no bounds"),
    }
}

/// The preset of the forest tool at the chosen density, if that is not the preset's own. It is
/// saved only for the time of one paint command, so that the map's presets stay as they are.
fn thinned(document: &Document, name: &str, density: f64) -> Option<Preset> {
    let mut preset = document.preset(name)?;
    let density = density.clamp(DENSITY_RANGE.0, DENSITY_RANGE.1);
    if (preset.density - density).abs() < 1e-9 {
        return None;
    }
    preset.density = density;
    let mut suffix = format!("_d{:.0}", density * 10.0);
    loop {
        let mut base = name.to_owned();
        base.truncate(NAME_LENGTH.saturating_sub(suffix.len()));
        let candidate = base + &suffix;
        if document.preset(&candidate).is_none() {
            preset.name = candidate;
            return Some(preset);
        }
        suffix.insert(0, '_');
        if suffix.len() >= NAME_LENGTH {
            return None;
        }
    }
}

/// The part of a freehand line that keeps its shape within `tolerance` metres.
fn simplify(points: &[[f64; 2]], tolerance: f64) -> Vec<[f64; 2]> {
    let (Some(&first), Some(&last)) = (points.first(), points.last()) else {
        return Vec::new();
    };
    if points.len() < 3 {
        return points.to_vec();
    }
    let off = |p: [f64; 2]| {
        let along = [last[0] - first[0], last[1] - first[1]];
        let to = [p[0] - first[0], p[1] - first[1]];
        let length = along[0] * along[0] + along[1] * along[1];
        let t = if length > 0.0 {
            ((to[0] * along[0] + to[1] * along[1]) / length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (to[0] - along[0] * t).hypot(to[1] - along[1] * t)
    };
    let inner = points.iter().enumerate().skip(1).take(points.len() - 2);
    let furthest = inner
        .map(|(i, &p)| (i, off(p)))
        .max_by(|a, b| a.1.total_cmp(&b.1));
    match furthest {
        Some((i, distance)) if distance > tolerance => {
            let (before, after) = points.split_at(i);
            let mut head = simplify(&points[..=before.len()], tolerance);
            head.pop();
            head.extend(simplify(after, tolerance));
            head
        }
        _ => vec![first, last],
    }
}

fn distance(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// What is being drawn with one of these tools.
#[derive(Debug, Default)]
pub struct Drawing {
    /// The points of the river clicked so far.
    clicked: Vec<[f64; 2]>,
    /// The line followed by the pressed pointer.
    freehand: Vec<[f64; 2]>,
    pressed: bool,
    dragged: bool,
    /// Varies from stroke to stroke, so that painting the same place again adds to it.
    seed: u64,
}

impl Drawing {
    pub fn is_pressed(&self) -> bool {
        self.pressed
    }

    /// Whether something waits that Esc would drop.
    pub fn is_pending(&self) -> bool {
        self.pressed || !self.clicked.is_empty()
    }

    pub fn cancel(&mut self) {
        (self.pressed, self.dragged) = (false, false);
        self.clicked.clear();
        self.freehand.clear();
    }

    /// Takes back the last clicked point of a river.
    pub fn step_back(&mut self) {
        self.clicked.pop();
    }

    /// The button went down over the ground at `at`.
    pub fn press(&mut self, at: [f64; 2]) {
        (self.pressed, self.dragged) = (true, false);
        self.freehand = vec![at];
    }

    /// The pressed pointer is over `at`; `far` says it has left the place of the press.
    pub fn move_to(&mut self, at: [f64; 2], far: bool) {
        if !self.pressed {
            return;
        }
        self.dragged |= far;
        let step = self.freehand.last().map_or(1.0, |&last| distance(last, at));
        if self.dragged && step >= 1.0 && self.freehand.len() < atlascraft_core::MAX_POINTS {
            self.freehand.push(at);
        }
    }

    /// The button came up. Returns true when what is drawn should now be applied: for a line
    /// after a drag or a second click on its last point, for the others at once.
    pub fn release(&mut self, kind: Kind, settings: &Settings) -> bool {
        if !std::mem::take(&mut self.pressed) {
            return false;
        }
        if !kind.is_line() {
            return true;
        }
        if self.dragged {
            let line = shaped(kind, settings, &self.freehand);
            self.freehand.clear();
            self.dragged = false;
            // A line dragged after clicked points goes on from them and waits to be confirmed.
            let alone = self.clicked.is_empty();
            self.clicked.extend(line);
            return alone;
        }
        let Some(&at) = self.freehand.first() else {
            return false;
        };
        self.freehand.clear();
        if self
            .clicked
            .last()
            .is_some_and(|&last| distance(last, at) < FINISH_DISTANCE)
        {
            return self.clicked.len() >= 2;
        }
        self.clicked.push(at);
        false
    }

    /// The line of the river or road as drawn so far, up to the pointer at `hover`.
    pub fn line(&self, kind: Kind, settings: &Settings, hover: Option<[f64; 2]>) -> Vec<[f64; 2]> {
        let mut line = self.clicked.clone();
        if self.pressed && self.dragged {
            line.extend(shaped(kind, settings, &self.freehand));
        } else if !self.clicked.is_empty()
            && let Some(at) = hover
            && line
                .last()
                .is_some_and(|&l| distance(l, at) >= FINISH_DISTANCE)
        {
            line.push(at);
        }
        line
    }

    /// The commands that applying the drawing runs, with the pointer at `hover`; none if there
    /// is nothing to apply yet.
    pub fn commands(
        &self,
        kind: Kind,
        settings: &Settings,
        document: &Document,
        hover: Option<[f64; 2]>,
    ) -> Vec<Command> {
        match kind {
            Kind::River => {
                let points = self.line(kind, settings, hover);
                if points.len() < 2 {
                    return Vec::new();
                }
                vec![Command::RiverAdd {
                    points,
                    width: settings.river_width,
                    depth: settings.river_depth,
                }]
            }
            Kind::Road | Kind::Path => {
                let points = self.line(kind, settings, hover);
                if points.len() < 2 {
                    return Vec::new();
                }
                vec![way::command(kind, &settings.way, points)]
            }
            Kind::Lake => {
                let point = self.freehand.first().copied().filter(|_| self.pressed);
                point.or(hover).map_or_else(Vec::new, |point| {
                    vec![Command::LakeAdd {
                        point,
                        level: settings.lake_level as f32,
                    }]
                })
            }
            Kind::Surface => {
                // Until the button goes down, what a click would do.
                let points = if self.freehand.is_empty() {
                    hover.map_or_else(Vec::new, |at| vec![at])
                } else {
                    self.freehand.clone()
                };
                if points.is_empty() {
                    return Vec::new();
                }
                let radius = settings.surface_radius;
                vec![match settings.surface {
                    Some(surface) => Command::SurfacePaint {
                        surface,
                        points,
                        radius,
                    },
                    None => Command::SurfaceErase { points, radius },
                }]
            }
            Kind::Start => {
                let Some(&position) = self.freehand.first() else {
                    return Vec::new();
                };
                // A click keeps the direction; a drag points it.
                let old = document.places().start().map_or(0.0, |start| start.yaw);
                let yaw = self
                    .freehand
                    .last()
                    .map(|to| [to[0] - position[0], to[1] - position[1]])
                    .filter(|d| d[0] != 0.0 || d[1] != 0.0)
                    .map_or(old, |d| {
                        d[0].atan2(d[1]).to_degrees().round().rem_euclid(360.0)
                    });
                vec![Command::StartSet { position, yaw }]
            }
            Kind::Bounds | Kind::Zone => {
                let points = self.line(kind, settings, hover);
                if points.len() < 3 {
                    return Vec::new();
                }
                vec![match (kind, settings.zone.id) {
                    (Kind::Bounds, _) => Command::BoundsSet { points },
                    (_, Some(id)) => Command::ZoneSet {
                        id,
                        name: None,
                        points: Some(points),
                    },
                    (_, None) => Command::ZoneAdd {
                        name: settings.zone.name.trim().to_owned(),
                        points,
                    },
                }]
            }
            Kind::Forest | Kind::Brush => {
                // Until the button goes down, what a click would do.
                let points = if self.freehand.is_empty() {
                    hover.map_or_else(Vec::new, |at| vec![at])
                } else {
                    self.freehand.clone()
                };
                if points.is_empty() {
                    return Vec::new();
                }
                let paint = |preset: String| Command::BrushPaint {
                    preset,
                    points,
                    radius: settings.radius,
                    seed: self.seed,
                };
                if kind == Kind::Brush {
                    return vec![paint(settings.preset.clone())];
                }
                match thinned(document, &settings.forest, settings.density) {
                    Some(preset) => {
                        let name = preset.name.clone();
                        vec![
                            Command::BrushPresetCreate(preset),
                            paint(name.clone()),
                            Command::BrushPresetDelete { name },
                        ]
                    }
                    None => vec![paint(settings.forest.clone())],
                }
            }
        }
    }

    /// The drawing was applied.
    pub fn applied(&mut self) {
        self.cancel();
        self.seed = self
            .seed
            .wrapping_add(1)
            .wrapping_mul(0x2545_F491_4F6C_DD1D);
    }
}

/// A freehand line around an area, which ends near where it began: its corners, each once.
fn around(freehand: &[[f64; 2]]) -> Vec<[f64; 2]> {
    /// Metres between the ends of a line under which they are one corner.
    const GAP: f64 = 6.0;
    let mut tolerance = 1.0;
    loop {
        let mut corners = simplify(freehand, tolerance);
        if let (Some(&first), Some(&last)) = (corners.first(), corners.last())
            && corners.len() > 3
            && distance(first, last) < GAP
        {
            corners.pop();
        }
        if corners.len() <= MAX_CORNERS {
            return corners;
        }
        tolerance *= 2.0;
    }
}

/// A freehand line as the tool keeps it.
fn shaped(kind: Kind, settings: &Settings, freehand: &[[f64; 2]]) -> Vec<[f64; 2]> {
    if kind == Kind::River {
        simplify(freehand, (settings.river_width / 4.0).max(1.5))
    } else if kind.is_outline() {
        around(freehand)
    } else {
        way::clean(kind, &settings.way, freehand)
    }
}

#[cfg(test)]
mod tests {
    use atlascraft_core::Library;

    use super::*;

    #[test]
    fn refusals_are_told_in_the_chosen_language() {
        let (Ok(english), Ok(italian)) = (Translator::new(Some("en")), Translator::new(Some("it")))
        else {
            panic!("a language is missing");
        };
        let mut errors = vec![
            CommandError::NotFinite("radius"),
            CommandError::OutOfRange("radius"),
            CommandError::PointCount,
            CommandError::StrokeTooLarge,
            CommandError::MapFull,
            CommandError::NothingToContinue,
            CommandError::GroupOpen,
            CommandError::NoGroup,
            CommandError::NothingToUndo,
            CommandError::NothingToRedo,
            CommandError::UnknownAsset("a".into()),
            CommandError::UnknownObject(1),
            CommandError::MissingFoundation("a".into()),
            CommandError::FoundationAlone("a".into()),
            CommandError::TooManyObjects,
            CommandError::RiverPoints,
            CommandError::RiverLength,
            CommandError::TooManyRivers,
            CommandError::UnknownRiver(1),
            CommandError::RiverCut(9.0),
            CommandError::RiverOffMap,
            CommandError::TooManyLakes,
            CommandError::UnknownLake(1),
            CommandError::Lake(LakeProblem::NoGround),
            CommandError::RoadPoints,
            CommandError::NoRoundabout(1),
            CommandError::PresetName,
            CommandError::PresetAssets,
            CommandError::BuiltinPreset("a".into()),
            CommandError::TooManyPresets,
            CommandError::UnknownPreset("a".into()),
            CommandError::PaintTooLarge,
            CommandError::TooManyInstances,
            CommandError::OutlineCorners,
            CommandError::OutlineShape,
            CommandError::ZoneName,
            CommandError::TooManyZones,
            CommandError::UnknownZone(1),
            CommandError::NoStart,
            CommandError::NoBounds,
            CommandError::Road(RoadError::UnknownNode),
            CommandError::Road(RoadError::ArmsTooClose),
            CommandError::Road(RoadError::Invalid("stroke adds no road")),
        ];
        errors.push(CommandError::Road(RoadError::Limit("ids")));
        for error in &errors {
            assert_ne!(
                explain(&italian, error),
                explain(&english, error),
                "{error:?}"
            );
        }
        // The reason inside a message is translated too, not only the words before it.
        for reason in [
            "the node has none",
            "maximum slope",
            "lane count",
            "path width",
        ] {
            let error = CommandError::Road(RoadError::Roundabout(reason));
            assert!(!explain(&italian, &error).contains(reason), "{reason}");
        }
    }

    fn click(drawing: &mut Drawing, kind: Kind, at: [f64; 2]) -> bool {
        drawing.press(at);
        drawing.release(kind, &Settings::default())
    }

    #[test]
    fn a_river_is_clicked_point_by_point_or_dragged_as_one_line() {
        let settings = Settings::default();
        let mut drawing = Drawing::default();
        assert!(!click(&mut drawing, Kind::River, [0.0, 0.0]));
        assert!(!click(&mut drawing, Kind::River, [30.0, 0.0]));
        assert_eq!(
            drawing
                .line(Kind::River, &settings, Some([30.0, 20.0]))
                .len(),
            3
        );
        assert!(click(&mut drawing, Kind::River, [30.5, 0.0]));
        assert_eq!(
            drawing.line(Kind::River, &settings, None),
            [[0.0, 0.0], [30.0, 0.0]]
        );

        drawing.applied();
        drawing.press([0.0, 0.0]);
        for i in 1..=60 {
            // A bend with a little unsteadiness of the hand.
            let x = f64::from(i);
            drawing.move_to(
                [x, if i % 2 == 0 { 0.3 } else { 0.0 } + (x - 30.0).max(0.0)],
                true,
            );
        }
        assert!(drawing.release(Kind::River, &settings));
        let line = drawing.line(Kind::River, &settings, None);
        assert!((3..6).contains(&line.len()), "{line:?}");
        assert_eq!(line.first(), Some(&[0.0, 0.0]));
        assert_eq!(line.last(), Some(&[60.0, 30.3]));
    }

    #[test]
    fn places_are_dragged_onto_the_map_and_a_zone_is_renamed_by_typing() {
        let mut document = Document::default();
        let mut settings = Settings::default();
        let mut drawing = Drawing::default();
        // Every metre of a square loop that ends a little short of where it began.
        let loop_around = |drawing: &mut Drawing| {
            drawing.press([0.0, 0.0]);
            for (dx, dz, x, z) in [(1, 0, 0, 0), (0, 1, 40, 0), (-1, 0, 40, 40), (0, -1, 0, 40)] {
                for i in 1..=(if dz == -1 { 37 } else { 40 }) {
                    drawing.move_to([f64::from(x + dx * i), f64::from(z + dz * i)], true);
                }
            }
        };
        let finish = |drawing: &mut Drawing, document: &mut Document, kind, settings: &_| {
            assert!(drawing.release(kind, settings));
            for command in drawing.commands(kind, settings, document, None) {
                assert_eq!(document.execute(&command).map(|_| ()), Ok(()));
            }
            drawing.applied();
        };
        assert_eq!(settings.zone.update(&document, false, "Zone"), None);
        loop_around(&mut drawing);
        finish(&mut drawing, &mut document, Kind::Zone, &settings);
        loop_around(&mut drawing);
        finish(&mut drawing, &mut document, Kind::Bounds, &settings);
        assert_eq!(document.places().bounds().map(<[_]>::len), Some(4));
        let first = document.places().zone_at([20.0, 20.0]).cloned();
        let Some(zone) = first else {
            panic!("no zone was made");
        };
        assert_eq!((zone.name.as_str(), zone.points.len()), ("Zone 1", 4));

        // The next one gets a free name; choosing the first loads its name to be changed.
        assert_eq!(settings.zone.update(&document, false, "Zone"), None);
        assert_eq!(settings.zone.name, "Zone 2");
        settings.zone.id = Some(zone.id);
        assert_eq!(settings.zone.update(&document, false, "Zone"), None);
        assert_eq!(settings.zone.name, "Zone 1");
        settings.zone.name = "Old mill ".to_owned();
        assert_eq!(settings.zone.update(&document, true, "Zone"), None);
        let Some(rename) = settings.zone.update(&document, false, "Zone") else {
            panic!("the new name was dropped");
        };
        assert!(document.execute(&rename).is_ok());
        assert_eq!(settings.zone.update(&document, false, "Zone"), None);
        assert_eq!(settings.zone.name, "Old mill");

        // Dragging points the start; a click moves it without turning it.
        drawing.press([5.0, 5.0]);
        drawing.move_to([15.0, 5.0], true);
        let commands = drawing.commands(Kind::Start, &settings, &document, None);
        assert!(commands.iter().all(|c| document.execute(c).is_ok()));
        drawing.applied();
        drawing.press([8.0, 8.0]);
        let commands = drawing.commands(Kind::Start, &settings, &document, None);
        assert!(commands.iter().all(|c| document.execute(c).is_ok()));
        let start = document.places().start().map(|s| (s.position, s.yaw));
        assert_eq!(start, Some(([8.0, 8.0], 90.0)));
    }

    #[test]
    fn a_forest_at_another_density_leaves_no_preset_behind() {
        let mut document = Document::default();
        document.set_library(std::sync::Arc::new(Library::builtin(None)));
        let ground = atlascraft_core::Stroke {
            mode: atlascraft_core::Mode::Raise,
            radius: 40.0,
            hardness: 0.8,
            shape: atlascraft_core::Shape::Circle,
            strength: 1.0,
            points: vec![[32.0, 32.0]],
            height: None,
            continues: false,
        };
        assert!(document.execute(&Command::Stroke(ground)).is_ok());
        let mut planted = Vec::new();
        for density in [2.0, 8.0] {
            let settings = Settings {
                density,
                ..Settings::default()
            };
            let mut copy = document.clone();
            let mut drawing = Drawing::default();
            drawing.press([32.0, 32.0]);
            for command in drawing.commands(Kind::Forest, &settings, &copy, None) {
                assert!(copy.execute(&command).is_ok());
            }
            assert_eq!(copy.presets().count(), 0);
            planted.push(copy.instance_count());
        }
        assert!(planted[0] > 0 && planted[1] > planted[0], "{planted:?}");
    }
}
