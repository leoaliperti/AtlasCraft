//! Editing the geometry of roads and paths that exist: picking their points and stretches,
//! and the commands that move, insert, remove and square them.

use atlascraft_core::road_model::graph::{CornerStyle, Network, NodeId, SegmentId};
use atlascraft_core::{Command, Document};
use eframe::egui::{self, Color32, Pos2, Stroke};

/// Distance within which a press takes a point, in points of the screen.
const NODE_REACH: f32 = 10.0;
/// Distance within which a press takes a centre line.
const LINE_REACH: f32 = 8.0;

/// Where a position of the map appears on screen, if in front of the camera.
pub type Screen<'a> = dyn Fn([f64; 2]) -> Option<Pos2> + 'a;

/// A part of the network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Element {
    Node(NodeId),
    Segment(SegmentId),
}

/// The left button held on a part of the network.
#[derive(Clone, Copy, Debug)]
pub struct Press {
    pub element: Element,
    /// Where on screen and on the map the button went down.
    pub from: Pos2,
    pub at: [f64; 2],
    pub dragging: bool,
    /// The element was already selected, so that a click on its line inserts a point.
    pub again: bool,
}

#[derive(Debug, Default)]
pub struct Reshape {
    pub selected: Option<Element>,
    pub hover: Option<Element>,
    pub press: Option<Press>,
}

impl Reshape {
    /// Lets go of what no longer exists, after an undo or a change by an agent.
    pub fn check(&mut self, document: &Document) {
        let network = document.road_network();
        let gone = |element: Element| match element {
            Element::Node(id) => network.node(id).is_err(),
            Element::Segment(id) => network.segment(id).is_err(),
        };
        if self.selected.is_some_and(gone) {
            self.selected = None;
        }
        if self.hover.is_some_and(gone) {
            self.hover = None;
        }
        if self.press.is_some_and(|press| gone(press.element)) {
            self.press = None;
        }
    }

    /// The command a drag to `to` stands for.
    pub fn drag_command(&self, to: [f64; 2]) -> Option<Command> {
        let press = self.press.filter(|press| press.dragging)?;
        Some(match press.element {
            Element::Node(id) => Command::RoadMoveNode {
                node: id.0,
                position: to,
            },
            Element::Segment(id) => Command::RoadInsertNode {
                segment: id.0,
                point: press.at,
                to: Some(to),
            },
        })
    }

    /// Releases the button over `to`: the change to make, if any. Selects what was pressed.
    pub fn release(&mut self, to: Option<[f64; 2]>) -> Option<Command> {
        let command = to.and_then(|to| self.drag_command(to));
        let press = self.press.take()?;
        self.selected = Some(press.element);
        if press.dragging {
            return command;
        }
        match press.element {
            Element::Segment(id) if press.again => Some(Command::RoadInsertNode {
                segment: id.0,
                point: press.at,
                to: None,
            }),
            _ => None,
        }
    }

    /// The command that removes what is selected.
    pub fn delete_command(&self) -> Option<Command> {
        Some(match self.selected? {
            Element::Node(id) => Command::RoadDeleteNode { node: id.0 },
            Element::Segment(id) => Command::RoadDeleteSegment { segment: id.0 },
        })
    }

    /// The selected point where roads meet or go on, and how they do.
    pub fn corner(&self, document: &Document) -> Option<(NodeId, CornerStyle)> {
        let Some(Element::Node(id)) = self.selected else {
            return None;
        };
        let network = document.road_network();
        let node = network.node(id).ok()?;
        (network.arms(id).len() > 1).then_some((id, node.corner))
    }

    /// Draws the centre line and points of the roads under the pointer and selected.
    /// `inserted` is the point a drag on a line is making, in the network it would leave.
    pub fn paint(
        &self,
        painter: &egui::Painter,
        network: &Network,
        screen: &Screen<'_>,
        inserted: Option<NodeId>,
    ) {
        let inserted = inserted.map(Element::Node);
        let marked = [
            inserted.or(self.press.map(|p| p.element)),
            self.selected,
            self.hover,
        ];
        let mut shown: Vec<SegmentId> = Vec::new();
        for element in marked.iter().flatten() {
            let starts = match *element {
                Element::Node(id) => network.arms(id).to_vec(),
                Element::Segment(id) => vec![id],
            };
            for start in starts {
                for id in road_of(network, start) {
                    if !shown.contains(&id) {
                        shown.push(id);
                    }
                }
            }
        }
        let selected = self.selected;
        let line = Stroke::new(2.0, Color32::WHITE);
        let strong = Stroke::new(4.0, Color32::YELLOW);
        let mut nodes = Vec::new();
        for id in shown {
            let (Ok(segment), Ok(points)) = (network.segment(id), network.centerline(id)) else {
                continue;
            };
            let points: Vec<_> = points.iter().map(|p| screen([p.x, p.z])).collect();
            let stroke = if selected == Some(Element::Segment(id)) {
                strong
            } else {
                line
            };
            for pair in points.windows(2) {
                if let &[Some(a), Some(b)] = pair {
                    painter.line_segment([a, b], stroke);
                }
            }
            nodes.extend([segment.a, segment.b]);
        }
        nodes.sort_unstable();
        nodes.dedup();
        for id in nodes {
            let Ok(node) = network.node(id) else {
                continue;
            };
            let Some(at) = screen([node.position.x, node.position.z]) else {
                continue;
            };
            let color = if [selected, inserted].contains(&Some(Element::Node(id))) {
                Color32::YELLOW
            } else {
                Color32::WHITE
            };
            let radius = if self.hover == Some(Element::Node(id)) {
                7.0
            } else {
                5.0
            };
            let outline = Stroke::new(1.5, Color32::BLACK);
            if node.corner == CornerStyle::Square {
                let square = egui::Rect::from_center_size(at, egui::Vec2::splat(radius * 2.0));
                painter.rect(square, 0.0, color, outline, egui::StrokeKind::Outside);
            } else {
                painter.circle(at, radius, color, outline);
            }
        }
    }
}

/// The stretches that go on from `start` through points where only two meet.
fn road_of(network: &Network, start: SegmentId) -> Vec<SegmentId> {
    let mut road = vec![start];
    let mut next = 0;
    while let Some(&id) = road.get(next) {
        next += 1;
        let Ok(segment) = network.segment(id) else {
            continue;
        };
        for node in [segment.a, segment.b] {
            let arms = network.arms(node);
            if arms.len() == 2 {
                road.extend(
                    arms.iter()
                        .filter(|arm| !road.contains(arm))
                        .copied()
                        .collect::<Vec<_>>(),
                );
            }
        }
    }
    road
}

/// The point, else the centre line, under the pointer.
pub fn pick(network: &Network, screen: &Screen<'_>, pointer: Pos2) -> Option<Element> {
    let node = network
        .nodes()
        .filter_map(|(id, node)| {
            let at = screen([node.position.x, node.position.z])?;
            Some((id, at.distance(pointer)))
        })
        .filter(|&(_, gap)| gap <= NODE_REACH)
        .min_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((id, _)) = node {
        return Some(Element::Node(id));
    }
    network
        .segments()
        .filter_map(|(id, _)| {
            let points = network.centerline(id).ok()?;
            let points: Vec<_> = points.iter().map(|p| screen([p.x, p.z])).collect();
            let gap = points
                .windows(2)
                .filter_map(|pair| match *pair {
                    [Some(a), Some(b)] => Some(gap_to(a, b, pointer)),
                    _ => None,
                })
                .min_by(f32::total_cmp)?;
            Some((id, gap))
        })
        .filter(|&(_, gap)| gap <= LINE_REACH)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(id, _)| Element::Segment(id))
}

/// Distance of `p` from the straight piece from `a` to `b`.
fn gap_to(a: Pos2, b: Pos2, p: Pos2) -> f32 {
    let along = b - a;
    let t = ((p - a).dot(along) / along.length_sq().max(f32::EPSILON)).clamp(0.0, 1.0);
    p.distance(a + along * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use atlascraft_core::RoadDraw;

    fn map() -> Document {
        let mut document = Document::default();
        let draw: RoadDraw = serde_json::from_str(r#"{"points": [[0, 0], [100, 0]]}"#).unwrap();
        document.execute(&Command::RoadDraw(draw)).unwrap();
        document
    }

    #[test]
    fn pressing_a_line_selects_it_then_inserts_and_shapes_a_point_in_one_step() {
        let mut document = map();
        let screen = |[x, z]: [f64; 2]| Some(Pos2::new(x as f32, z as f32));
        let element = pick(document.road_network(), &screen, Pos2::new(50.0, 3.0)).unwrap();
        assert!(matches!(element, Element::Segment(_)));
        let mut reshape = Reshape::default();
        let press = Press {
            element,
            from: Pos2::ZERO,
            at: [50.0, 0.0],
            dragging: false,
            again: false,
        };
        reshape.press = Some(press);
        assert_eq!(reshape.release(Some([50.0, 0.0])), None);
        assert_eq!(reshape.selected, Some(element));

        reshape.press = Some(Press {
            dragging: true,
            ..press
        });
        let command = reshape.release(Some([50.0, 20.0])).unwrap();
        assert!(document.preview(&command).is_ok());
        document.execute(&command).unwrap();
        assert_eq!(document.road_network().segments().count(), 2);
        assert!(
            document
                .road_network()
                .nodes()
                .any(|(_, n)| (n.position.z - 20.0).abs() < 1e-6)
        );
        document.execute(&Command::Undo).unwrap();
        assert_eq!(document.road_network().segments().count(), 1);
    }
}
