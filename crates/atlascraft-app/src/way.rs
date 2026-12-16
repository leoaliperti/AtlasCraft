//! The road and path tools: their settings, the command a drawn line stands for, and what
//! the map would be with it.

use atlascraft_core::road_model::graph::{PATH_WIDTHS, control_points};
use atlascraft_core::road_model::stroke::{Point, StreamlineOptions, streamline};
use atlascraft_core::roads::{Walk, WalkName};
use atlascraft_core::{Command, CommandError, Document, Preview, RoadDraw, RoadIssue, RoadWarning};

use crate::i18n::Translator;
use crate::nature::Kind;

/// Distance within which the ends of a new road join what is there, in metres.
const SNAP: f64 = 4.0;
/// Tightest curves a freehand stroke is turned into, in metres.
const ROAD_RADIUS: f64 = 15.0;
const PATH_RADIUS: f64 = 3.0;

/// The settings of new roads and paths in the options bar.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Lanes per direction, a whole number.
    pub lanes: f64,
    pub one_way: bool,
    pub sidewalks: bool,
    pub path_width: f64,
    /// How strongly freehand strokes are cleaned, in percent.
    pub smoothing: f64,
    /// A sidewalk width of the map being chosen, not yet applied.
    pub sidewalk_width: Option<f64>,
    /// A slope limit of the map in percent being chosen, not yet applied.
    pub max_slope: Option<f64>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            lanes: 1.0,
            one_way: false,
            sidewalks: false,
            path_width: 1.5,
            smoothing: 40.0,
            sidewalk_width: None,
            max_slope: None,
        }
    }
}

impl Settings {
    /// Makes the tool in hand a step smaller or larger.
    pub fn resize(&mut self, kind: Kind, sign: f64) {
        if kind == Kind::Path {
            self.path_width =
                (self.path_width + 0.25 * sign).clamp(*PATH_WIDTHS.start(), *PATH_WIDTHS.end());
        } else {
            self.lanes = (self.lanes + sign).clamp(1.0, 3.0);
        }
    }
}

/// A freehand stroke as the straights and arcs it stands for.
pub fn clean(kind: Kind, settings: &Settings, stroke: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let raw: Vec<Point> = stroke.iter().map(|&[x, z]| Point { x, z }).collect();
    let options = StreamlineOptions {
        strength: settings.smoothing / 100.0,
        min_radius: if kind == Kind::Path {
            PATH_RADIUS
        } else {
            ROAD_RADIUS
        },
    };
    control_points(&streamline(&raw, &options))
        .iter()
        .map(|p| [p.x, p.z])
        .collect()
}

/// The command that makes a road or path through `points`.
pub fn command(kind: Kind, settings: &Settings, points: Vec<[f64; 2]>) -> Command {
    let path = kind == Kind::Path;
    let lanes = settings.lanes.round().clamp(1.0, 3.0) as u8;
    let walk = if !path && settings.sidewalks {
        Walk::Named(WalkName::Default)
    } else {
        Walk::Named(WalkName::Off)
    };
    Command::RoadDraw(RoadDraw {
        points,
        forward: lanes,
        backward: if settings.one_way { 0 } else { lanes },
        path_width: path.then_some(settings.path_width),
        level: 0,
        smoothing: None,
        min_radius: ROAD_RADIUS,
        snap: SNAP,
        sidewalk_left: walk,
        sidewalk_right: walk,
    })
}

/// A road or path not yet made.
pub struct Ghost {
    pub preview: Preview,
    /// What would newly not be as asked.
    pub warnings: Vec<RoadWarning>,
}

impl Ghost {
    pub fn new(document: &Document, command: &Command) -> Result<Self, CommandError> {
        let preview = document.preview(command)?;
        let old = document.road_warnings();
        let warnings = preview
            .road_warnings
            .iter()
            .filter(|w| !old.contains(w))
            .cloned()
            .collect();
        Ok(Self { preview, warnings })
    }

    /// The new warnings in the words of the interface, each kind once.
    pub fn warning_text(&self, translator: &Translator) -> Option<String> {
        let mut lines: Vec<String> = Vec::new();
        for warning in &self.warnings {
            let line = match warning.issue {
                RoadIssue::TooSteep => translator.t("A road is steeper than the limit"),
                RoadIssue::PathNeedsFill => {
                    translator.t("A footpath stands above the ground, which paths do not fill")
                }
                RoadIssue::RoundaboutSkipped => {
                    translator.t("A roundabout is drawn as a plain junction")
                }
                RoadIssue::CrampedJunction => {
                    translator.t("Roads are too cramped here for proper corners")
                }
                RoadIssue::ShortSegment => {
                    translator.t("A stretch is too short for the junctions at its ends")
                }
                RoadIssue::NoPillar => translator.t("Part of a bridge has no room for a pillar"),
                RoadIssue::Unbuildable => translator.t("The road cannot be built"),
            }
            .to_owned();
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shaky_stroke_becomes_a_few_points_and_one_way_drops_the_way_back() {
        let settings = Settings {
            one_way: true,
            lanes: 2.0,
            ..Settings::default()
        };
        let stroke: Vec<[f64; 2]> = (0..=60)
            .map(|i| [f64::from(i), if i % 2 == 0 { 0.3 } else { 0.0 }])
            .collect();
        let points = clean(Kind::Road, &settings, &stroke);
        assert!(points.len() < 5, "{points:?}");
        assert_eq!(points.first(), stroke.first());
        assert_eq!(points.last(), stroke.last());

        let mut document = Document::default();
        let road = command(Kind::Road, &settings, points);
        assert!(Ghost::new(&document, &road).is_ok());
        assert!(document.execute(&road).is_ok());
        let kinds: Vec<_> = document
            .road_network()
            .segments()
            .map(|(_, s)| s.kind)
            .collect();
        assert!(!kinds.is_empty());
        assert!(kinds.iter().all(|k| matches!(
            k,
            atlascraft_core::road_model::graph::SegmentKind::Road {
                forward: 2,
                backward: 0
            }
        )));
    }
}
