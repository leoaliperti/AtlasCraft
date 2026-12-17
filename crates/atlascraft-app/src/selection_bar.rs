//! The properties of the selected road, path or point, in the bar above the map.

use atlascraft_core::road_model::graph::{PATH_WIDTHS, SIDEWALK_WIDTHS, SegmentKind, Sidewalk};
use atlascraft_core::roads::{Walk, WalkName};
use atlascraft_core::{Command, Document};
use craft::ui::buttons::Button;
use craft::ui::choice::{Segmented, Switch};
use craft::ui::contract::{Bind, Entry, Props as _, Show as _};
use craft::ui::display::{Divider, Text};
use craft::ui::pickers::Select;
use craft::ui::style::TypeRole;
use craft::ui::value_drag::SliderScale;
use eframe::egui::Ui;

use crate::i18n::Translator;
use crate::reshape::Element;
use crate::shell::number;
use crate::way;

/// The most lanes one direction can have.
const MAX_LANES: u8 = 3;

/// What a sidewalk at a point is set to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Choice {
    Off,
    Default,
    Custom,
}

/// Slider values being chosen, not yet applied.
#[derive(Debug, Default)]
pub struct SelectionBar {
    of: Option<Element>,
    path_width: Option<f64>,
    left: Option<f64>,
    right: Option<f64>,
    radius: Option<f64>,
}

impl SelectionBar {
    /// Shows the values of `selected` and returns the commands of a change, which are one
    /// undo step together.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        document: &Document,
        selected: Element,
        translator: &Translator,
    ) -> Vec<Command> {
        if self.of != Some(selected) {
            *self = Self {
                of: Some(selected),
                ..Self::default()
            };
        }
        // A slider is applied once the user has let go of it.
        let settled = !ui.input(|i| i.pointer.any_down()) && !ui.ctx().text_edit_focused();
        match selected {
            Element::Segment(id) => self.stretch(ui, document, id.0, settled, translator),
            Element::Node(id) => self.point(ui, document, id.0, settled, translator),
        }
    }

    fn stretch(
        &mut self,
        ui: &mut Ui,
        document: &Document,
        id: u32,
        settled: bool,
        t: &Translator,
    ) -> Vec<Command> {
        let network = document.road_network();
        let Some((_, segment)) = network.segments().find(|(s, _)| s.0 == id) else {
            return Vec::new();
        };
        let set = |forward, backward, path_width| Command::RoadSetSegment {
            segment: id,
            forward,
            backward,
            path_width,
            level: None,
        };
        let (forward, backward) = match segment.kind {
            SegmentKind::Path { width } => {
                Text::new(t.t("Selected path").to_owned())
                    .role(TypeRole::BodyStrong)
                    .show(ui);
                Divider::vertical().show(ui);
                let mut value = self.path_width.unwrap_or(width);
                let before = value;
                let name = t.t("Width").to_owned();
                let range = (*PATH_WIDTHS.start(), *PATH_WIDTHS.end());
                number(ui, &name, "m", &mut value, range, 0.05, SliderScale::Linear);
                if value != before {
                    self.path_width = Some(value);
                }
                if settled
                    && let Some(chosen) = self.path_width.take()
                    && (chosen - width).abs() > 1e-6
                {
                    return vec![set(None, None, Some(chosen))];
                }
                return Vec::new();
            }
            SegmentKind::Road { forward, backward } => (forward, backward),
        };
        Text::new(t.t("Selected stretch").to_owned())
            .role(TypeRole::BodyStrong)
            .show(ui);
        Divider::vertical().show(ui);
        let mut commands = Vec::new();

        let one_way = forward == 0 || backward == 0;
        // Different counts in the two directions show as no choice.
        let current = if one_way || forward == backward {
            forward.max(backward)
        } else {
            0
        };
        let name = t.t("Lanes per direction").to_owned();
        Text::new(name.clone()).show(ui);
        let entries: Vec<_> = (1..=MAX_LANES)
            .map(|n| Entry::new(n, n.to_string()))
            .collect();
        let mut lanes = current;
        Segmented::new(name, Bind::bound(&mut lanes), &entries).show(ui);
        if current == 0 {
            Text::new(format!("{forward} + {backward}")).show(ui);
        }
        if lanes != current {
            let kept = |old: u8| if one_way && old == 0 { 0 } else { lanes };
            commands.push(set(Some(kept(forward)), Some(kept(backward)), None));
        }

        let mut single = one_way;
        Switch::new(Bind::bound(&mut single))
            .label(t.t("One-way").to_owned())
            .show(ui);
        if single != one_way {
            let lanes = forward.max(backward);
            let back = if single { 0 } else { lanes };
            commands.push(set(Some(lanes), Some(back), None));
        }
        if one_way
            && Button::new(t.t("Reverse direction").to_owned())
                .show(ui)
                .clicked()
        {
            commands.push(set(Some(backward), Some(forward), None));
        }

        // A stretch takes its sidewalks from the points at its ends.
        let ends: Vec<_> = network
            .nodes()
            .filter(|&(node, _)| node == segment.a || node == segment.b)
            .collect();
        let has = |side: Sidewalk| side != Sidewalk::Off;
        let walked = ends
            .iter()
            .all(|(_, n)| has(n.sidewalk_left) && has(n.sidewalk_right));
        let mut wanted = walked;
        Switch::new(Bind::bound(&mut wanted))
            .label(t.t("Sidewalks").to_owned())
            .show(ui);
        if wanted != walked {
            // Sides that have a width of their own keep it.
            let side = |old: Sidewalk| match (wanted, has(old)) {
                (false, _) => Some(Walk::Named(WalkName::Off)),
                (true, false) => Some(Walk::Named(WalkName::Default)),
                (true, true) => None,
            };
            commands.extend(ends.iter().map(|&(node, n)| {
                set_walks(node.0, side(n.sidewalk_left), side(n.sidewalk_right))
            }));
        }
        commands
    }

    fn point(
        &mut self,
        ui: &mut Ui,
        document: &Document,
        id: u32,
        settled: bool,
        t: &Translator,
    ) -> Vec<Command> {
        let network = document.road_network();
        let Some((key, node)) = network.nodes().find(|(n, _)| n.0 == id) else {
            return Vec::new();
        };
        Text::new(t.t("Selected point").to_owned())
            .role(TypeRole::BodyStrong)
            .show(ui);
        Divider::vertical().show(ui);
        let mut commands = Vec::new();
        if let Some(roundabout) = node.roundabout {
            let mut value = self.radius.unwrap_or(roundabout.radius);
            let before = value;
            let (min, max) = way::roundabout_radii();
            let name = t.t("Roundabout radius").to_owned();
            let range = (min, max.max(roundabout.radius));
            number(ui, &name, "m", &mut value, range, 0.25, SliderScale::Linear);
            if value != before {
                self.radius = Some(value);
            }
            if settled
                && let Some(chosen) = self.radius.take()
                && (chosen - roundabout.radius).abs() > 1e-6
            {
                commands.push(way::roundabout(key, chosen));
            }
            if Button::new(t.t("Remove roundabout").to_owned())
                .show(ui)
                .clicked()
            {
                commands.push(Command::RoadRoundaboutRemove { node: id });
            }
        }
        // Paths have no sidewalks.
        let on_road = network
            .arms(key)
            .iter()
            .any(|&arm| network.segment(arm).is_ok_and(|s| !s.kind.is_path()));
        if !on_road {
            return commands;
        }
        let entries = [
            Entry::new(Choice::Off, t.t("Off").to_owned()),
            Entry::new(Choice::Default, t.t("Map default").to_owned()),
            Entry::new(Choice::Custom, t.t("Custom width").to_owned()),
        ];
        let range = (*SIDEWALK_WIDTHS.start(), *SIDEWALK_WIDTHS.end());
        for (left, name, width_name, current, pending) in [
            (
                true,
                t.t("Left sidewalk"),
                t.t("Left width"),
                node.sidewalk_left,
                &mut self.left,
            ),
            (
                false,
                t.t("Right sidewalk"),
                t.t("Right width"),
                node.sidewalk_right,
                &mut self.right,
            ),
        ] {
            let now = match current {
                Sidewalk::Off => Choice::Off,
                Sidewalk::Default => Choice::Default,
                Sidewalk::Width(_) => Choice::Custom,
            };
            let mut choice = now;
            Text::new(name.to_owned()).show(ui);
            Select::new(name.to_owned(), Bind::bound(&mut choice), &entries).show(ui);
            let mut walk = (choice != now).then(|| match choice {
                Choice::Off => Walk::Named(WalkName::Off),
                Choice::Default => Walk::Named(WalkName::Default),
                Choice::Custom => Walk::Width(network.default_sidewalk()),
            });
            if let Sidewalk::Width(width) = current {
                let mut value = pending.unwrap_or(width);
                let before = value;
                number(
                    ui,
                    width_name,
                    "m",
                    &mut value,
                    range,
                    0.25,
                    SliderScale::Linear,
                );
                if value != before {
                    *pending = Some(value);
                }
                if settled
                    && let Some(chosen) = pending.take()
                    && (chosen - width).abs() > 1e-6
                {
                    walk = walk.or(Some(Walk::Width(chosen)));
                }
            }
            if walk.is_some() {
                let (l, r) = if left { (walk, None) } else { (None, walk) };
                commands.push(set_walks(id, l, r));
            }
        }
        commands
    }
}

fn set_walks(node: u32, left: Option<Walk>, right: Option<Walk>) -> Command {
    Command::RoadSetNode {
        node,
        level: None,
        elevation: None,
        corner: None,
        sidewalk_left: left,
        sidewalk_right: right,
    }
}
