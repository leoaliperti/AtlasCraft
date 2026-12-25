//! The central 3D view: input, camera, painting and the picture of the map.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use atlascraft_core::preview::{BOUNDS_COLOR, START_COLOR, ZONE_COLOR, start_arrow};
use atlascraft_core::road_model::graph::{CornerStyle, NodeId};
use atlascraft_core::scatter::SQUARE_SIZE;
use atlascraft_core::{
    ChunkKey, Command, CommandError, Document, Mode, PaintReport, Shape, Terrain,
    terrain::CHUNK_SAMPLES,
};
use atlascraft_render::{BrushOutline, Camera, Look, Viewport, objects};
use craft::behavior::IconId;
use craft::theme::variant::Variant;
use craft::ui::buttons::Button;
use craft::ui::choice::Segmented;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _};
use craft::ui::display::Divider;
use eframe::egui::{self, Key, Modifiers, PointerButton, Pos2, Rect, Sense, Ui};
use eframe::egui_wgpu::RenderState;
use eframe::wgpu;
use glam::{Vec2, Vec3};

use crate::agent_area::Area;
use crate::brush::Brush;
use crate::i18n::Translator;
use crate::kit;
use crate::nature::{Drawing, Kind, Settings, explain};
use crate::place::Editing;
use crate::plan::Plan;
use crate::player_view::Visit;
use crate::reshape::{self, Element, Press, Reshape};
use crate::session::{Erase, Session};
use crate::way::{self, Ghost};

/// The outline of agent changes.
const AGENT_COLOR: egui::Color32 = egui::Color32::from_rgb(255, 160, 30);
/// Radians of orbit per point of pointer movement.
const ORBIT_SPEED: f32 = 0.006;
/// Zoom strength per point of wheel movement.
const ZOOM_SPEED: f32 = 0.002;
const PICK_DISTANCE: f32 = 4000.0;
const START_DISTANCE: f32 = 175.0;
/// Points the pointer travels before a press on an object becomes a drag.
const DRAG_THRESHOLD: f32 = 6.0;
/// Degrees of free rotation per wheel notch.
const TURN_PER_NOTCH: f64 = 5.0;
/// Pixels within which the pointer takes a node to put a roundabout on.
const ROUNDABOUT_SNAP: f32 = 28.0;
/// Shortest time between two previews of a drawing.
const PLAN_EVERY: Duration = Duration::from_millis(40);

/// Where the roads of a preview are drawn: they come as one mesh of the whole network.
const PREVIEW_ROADS: ChunkKey = (i32::MAX, i32::MAX);

/// What the interface around the view says about editing.
#[derive(Clone, Copy)]
pub struct Options<'a> {
    pub translator: &'a Translator,
    pub brush: Brush,
    /// The select tool is in use instead of a brush.
    pub selecting: bool,
    /// New objects may change the ground.
    pub adapt_terrain: bool,
    /// Something else is being asked of the user; the map does not react to input.
    pub blocked: bool,
    /// The water or scatter tool in use instead of a brush.
    pub tool: Option<Kind>,
    pub settings: &'a Settings,
    pub erase: Erase,
}

/// An edit the core refused: what was being done, to translate, and why.
pub type Refused = (&'static str, CommandError);
pub const PAINT_REFUSED: &str = "Could not paint";
pub const OBJECT_REFUSED: &str = "Could not change the object";
pub const PLACE_REFUSED: &str = "Could not change the place";
pub const ROAD_REFUSED: &str = "Could not change the road";

/// What the user sees, for an agent.
pub struct Seen {
    pub eye: [f64; 3],
    /// The point in the middle of the picture.
    pub target: [f64; 3],
    pub direction: [f32; 3],
    /// Vertical field of view in degrees.
    pub fov_y: f64,
    pub pixels: [u32; 2],
    /// `"editor"`, or the way of moving in Player View.
    pub mode: &'static str,
    /// The point of the map under the pointer.
    pub pointer: Option<[f32; 3]>,
}

/// What the picture on screen was drawn from.
type Drawn = (Camera, Option<BrushOutline>);

pub struct MapView {
    render_state: RenderState,
    viewport: Viewport,
    camera: Camera,
    drawn: Option<Drawn>,
    texture: Option<egui::TextureId>,
    /// The point the current orbit drag turns around.
    pivot: Option<Vec3>,
    /// The map as it was when the brush went down. The pointer is placed on it, so that terrain
    /// rising under a still pointer does not drag the stroke towards the camera.
    held: Option<Terrain>,
    hover: Option<Vec3>,
    /// Surface height under the pointer.
    height: Option<f32>,
    draw_ms: f64,
    /// Size of the picture on screen.
    pixels: [u32; 2],
    /// Set while in Player View.
    visit: Option<Visit>,
    editing: Editing,
    /// Where the button went down on an object.
    pressed_at: Option<Pos2>,
    /// What the drawn objects were made from: the pending command, the map's revision, the
    /// selection and the number of the preview. `None` to make them again.
    shown: Option<(Option<Command>, u64, Option<u64>, u64)>,
    /// Chunks drawn as a pending command would leave them.
    previewed: BTreeSet<ChunkKey>,
    tool: Option<Kind>,
    drawing: Drawing,
    /// The roads being edited.
    reshape: Reshape,
    /// Where the button went down to draw.
    drawn_from: Option<Pos2>,
    preview: Preview,
    /// The roads on screen are those of a preview.
    roads_previewed: bool,
    /// Something to tell the user about what was just applied, already translated.
    note: Option<String>,
    /// Metres the wheel asks to widen the next roundabout by.
    radius_turn: f64,
}

/// The preview of what is being drawn.
#[derive(Default)]
struct Preview {
    /// The commands and the map revision the preview was made for.
    of: Option<(Vec<Command>, u64)>,
    plan: Option<Result<Plan, CommandError>>,
    /// In place of the plan for a road or path.
    road: Option<Result<Ghost, CommandError>>,
    /// Counts the previews, so that each is uploaded once.
    number: u64,
    /// When the last one was made and how long it took.
    made: Option<(Instant, Duration)>,
}

impl Preview {
    fn clear(&mut self) {
        let had = (self.plan.take(), self.road.take());
        if had.0.is_some() || had.1.is_some() {
            self.number += 1;
        }
        self.of = None;
    }

    /// Brings the preview up to date with `commands`, no more often than its cost allows.
    fn update(&mut self, context: &egui::Context, session: &Session, commands: Vec<Command>) {
        if commands.is_empty() {
            self.clear();
            return;
        }
        let wanted = (commands, session.revision());
        if self.of.as_ref() == Some(&wanted) {
            return;
        }
        if let Some((at, took)) = self.made {
            let wait = (took * 3).max(PLAN_EVERY).saturating_sub(at.elapsed());
            if !wait.is_zero() {
                context.request_repaint_after(wait);
                return;
            }
        }
        let start = Instant::now();
        (self.plan, self.road) = match wanted.0.as_slice() {
            [
                road @ (Command::RoadDraw(_)
                | Command::RoadInsertNode { .. }
                | Command::RoadMoveNode { .. }
                | Command::RoadRoundabout { .. }),
            ] => (None, Some(Ghost::new(session.document(), road))),
            commands => (Some(Plan::new(session.document(), commands)), None),
        };
        self.made = Some((start, start.elapsed()));
        self.of = Some(wanted);
        self.number += 1;
    }
}

impl MapView {
    pub fn new(render_state: RenderState) -> Self {
        let viewport = Viewport::new(&render_state.device);
        Self {
            render_state,
            viewport,
            camera: start_camera(None),
            drawn: None,
            texture: None,
            pivot: None,
            held: None,
            hover: None,
            height: None,
            draw_ms: 0.0,
            pixels: [1, 1],
            visit: None,
            editing: Editing::default(),
            pressed_at: None,
            shown: None,
            previewed: BTreeSet::new(),
            tool: None,
            drawing: Drawing::default(),
            reshape: Reshape::default(),
            drawn_from: None,
            preview: Preview::default(),
            roads_previewed: false,
            note: None,
            radius_turn: 0.0,
        }
    }

    /// Takes what there is to tell about the last drawing applied.
    pub fn take_note(&mut self) -> Option<String> {
        self.note.take()
    }

    /// Takes how much the wheel asked to widen the next roundabout, in metres.
    pub fn take_radius_turn(&mut self) -> f64 {
        std::mem::take(&mut self.radius_turn)
    }

    /// The road, path or point that is selected.
    pub fn selected_road(&self) -> Option<Element> {
        self.reshape.selected
    }

    /// The user started to drag an asset out of the library.
    pub fn start_add(&mut self, context: &egui::Context, asset: String) {
        if self.visit.is_none() {
            surrender_focus(context);
            self.editing.start_add(asset);
        }
    }

    /// Applies a free rotation that waits, before the map is used for something else.
    pub fn confirm_turn(&mut self, session: &mut Session) -> Result<(), CommandError> {
        self.editing.confirm_turn(session)
    }

    /// Drops whatever is being dragged or turned.
    pub fn cancel_gesture(&mut self) {
        self.drawing.cancel();
        self.reshape.press = None;
        if self.editing.is_dragging() || self.editing.is_turning() {
            self.editing.cancel();
        }
    }

    /// Whether the view is in Player View, where the map cannot be edited.
    pub fn is_inside(&self) -> bool {
        self.visit.is_some()
    }

    /// Whether Player View holds the cursor.
    pub fn holds_cursor(&self) -> bool {
        self.visit.as_ref().is_some_and(Visit::is_captured)
    }

    /// Gives the cursor back without leaving Player View.
    pub fn release_cursor(&mut self, context: &egui::Context) {
        if let Some(visit) = &mut self.visit {
            visit.capture(context, false);
        }
    }

    /// Enters Player View where the middle of the picture looks, or leaves it.
    pub fn toggle_player_view(&mut self, context: &egui::Context, session: &mut Session) {
        if self.leave(context) {
            return;
        }
        session.end_stroke();
        self.held = None;
        self.pivot = None;
        self.hover = None;
        let (eye, forward) = (self.camera.eye, self.camera.forward());
        let at = session
            .terrain()
            .pick(eye, forward, PICK_DISTANCE)
            .unwrap_or(eye);
        self.editing = Editing::default();
        self.drawing.cancel();
        self.reshape = Reshape::default();
        self.preview.clear();
        let solids = session.document().solids();
        let mut visit = Visit::new(session.terrain(), solids, self.camera, at);
        visit.capture(context, true);
        self.visit = Some(visit);
        surrender_focus(context);
        context.request_repaint();
    }

    /// Goes back to the editor camera. Returns false if the view was not in Player View.
    fn leave(&mut self, context: &egui::Context) -> bool {
        let Some(mut visit) = self.visit.take() else {
            return false;
        };
        visit.capture(context, false);
        self.camera = visit.editor_camera;
        context.request_repaint();
        true
    }

    /// Shows the view.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        session: &mut Session,
        options: Options<'_>,
    ) -> Result<(), Refused> {
        let Options {
            translator,
            brush,
            selecting,
            adapt_terrain,
            blocked,
            tool,
            settings,
            erase,
        } = options;
        if tool != self.tool {
            self.tool = tool;
            self.drawing.cancel();
            self.reshape = Reshape::default();
            self.preview.clear();
        }
        let rect = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(rect, Sense::click_and_drag());
        if rect.width() < 1.0 || rect.height() < 1.0 {
            return Ok(());
        }
        self.upload(ui.ctx(), session);
        if self.visit.is_some() {
            self.show_visit(ui, rect, &response, session, blocked);
            return Ok(());
        }
        // Selecting belongs to the select tool.
        if !selecting && !self.editing.is_dragging() {
            self.editing = Editing::default();
        }

        let pointer = if blocked {
            None
        } else {
            self.pan(ui);
            self.navigate(ui, rect, &response);
            // During a drag out of the library, another widget holds the pointer.
            if self.editing.is_dragging() {
                self.pointer_over(ui, rect)
            } else {
                response.hover_pos()
            }
        };
        let mut result = Ok(());
        if !blocked {
            result = self.object_keys(ui, session);
        }
        // Roads are edited with their own tools and the select tool.
        let roads = !self.editing.is_dragging()
            && (selecting || matches!(tool, Some(Kind::Road | Kind::Path)));
        let mut reshaping = false;
        let rounding = tool == Some(Kind::Road)
            && settings.way.roundabout
            && !blocked
            && !self.editing.is_dragging();
        if roads && !blocked {
            self.reshape.check(session.document());
            if rounding {
                self.drawing.cancel();
                self.reshape.hover = None;
                self.roundabout_input(ui, rect, &response, session, options);
                reshaping = true;
            } else {
                reshaping = self.road_input(ui, rect, &response, session, options);
            }
        } else {
            self.reshape = Reshape::default();
        }
        let objects = selecting || self.editing.is_dragging();
        let edited = if reshaping {
            Ok(())
        } else if objects {
            self.object_input(ui, rect, &response, session, options)
        } else {
            Ok(())
        };
        result = result.and(edited);
        let mut result = result.map_err(|error| (OBJECT_REFUSED, error));
        if !objects && !reshaping {
            let painted = match tool {
                Some(kind) => self.draw_input(ui, rect, &response, session, kind, options),
                None => self.paint(ui, rect, &response, session, options),
            };
            result = result.and(painted.map_err(|error| (PAINT_REFUSED, error)));
        }
        self.upload(ui.ctx(), session);
        self.editing.check(session.document());

        self.hover = pointer.and_then(|at| self.pick(rect, at, session.terrain()));
        let target = pointer
            .filter(|_| rounding && self.pivot.is_none())
            .and_then(|at| self.roundabout_target(rect, at, session));
        // Over a junction that can take one, the wheel sizes the roundabout instead of zooming.
        let sizing = target.is_some_and(|(_, existing)| existing.is_none());
        let wheel = ui.input(|i| i.smooth_scroll_delta().y);
        if sizing {
            self.radius_turn += wheel_turn(ui) / TURN_PER_NOTCH;
            if self.radius_turn != 0.0 {
                ui.ctx().request_repaint();
            }
        } else if self.editing.turns_freely() {
            if pointer.is_some() {
                self.editing.turn(wheel_turn(ui));
            }
        } else if let Some(point) = self.hover
            && wheel != 0.0
        {
            self.camera.zoom(point, (-wheel * ZOOM_SPEED).exp());
        }
        let height = self
            .hover
            .and_then(|p| session.terrain().height_at(p.x, p.z));
        if height != self.height {
            // The status bar was laid out before the view.
            ui.ctx().request_repaint();
        }
        self.height = height;

        // The outline follows the brush, which during a stroke is placed on the held map.
        let center = match &self.held {
            Some(held) => pointer.and_then(|at| self.pick(rect, at, held)),
            None => self.hover,
        };
        let ground = self.hover.map(ground_position);
        let drawing = tool.filter(|_| !blocked && !self.editing.is_dragging());
        let dragged = ground.and_then(|at| self.reshape.drag_command(snapped(at)));
        match drawing {
            _ if self.reshape.press.is_some_and(|press| press.dragging) => {
                self.preview
                    .update(ui.ctx(), session, dragged.into_iter().collect());
            }
            Some(_) if rounding => {
                let radius = settings.way.roundabout_radius;
                let command = target
                    .filter(|(_, existing)| existing.is_none())
                    .map(|(node, _)| way::roundabout(node, radius));
                self.preview
                    .update(ui.ctx(), session, command.into_iter().collect());
            }
            Some(kind) => {
                let hover = ground.filter(|_| self.pivot.is_none()).map(snapped);
                let commands = self
                    .drawing
                    .commands(kind, settings, session.document(), hover);
                self.preview.update(ui.ctx(), session, commands);
            }
            None => self.preview.clear(),
        }
        let shown = self.show_objects(ui.ctx(), session, ground, adapt_terrain);
        let result = result.and(shown.map_err(|error| (OBJECT_REFUSED, error)));

        // The outline of the tool in hand: its radius, and how it fades and is shaped.
        let (radius, hardness, square) = match tool {
            None => (
                brush.radius(),
                if brush.mode == Mode::Erase {
                    0.0
                } else {
                    brush.hardness / 100.0
                },
                brush.shape == Shape::Square,
            ),
            Some(Kind::River) => (settings.river_width / 2.0, 0.0, false),
            Some(Kind::Lake) => (1.0, 0.0, false),
            Some(Kind::Forest | Kind::Brush) => (settings.radius, 0.0, false),
            // A lane is 3.25 m wide.
            Some(Kind::Road) => {
                let lanes = settings.way.lanes * if settings.way.one_way { 1.0 } else { 2.0 };
                (lanes * 3.25 / 2.0, 0.0, false)
            }
            Some(Kind::Path) => (settings.way.path_width / 2.0, 0.0, false),
            Some(Kind::Surface) => (settings.surface_radius, 0.0, false),
            Some(Kind::Start | Kind::Bounds | Kind::Zone) => (1.0, 0.0, false),
        };
        let outline = center
            .filter(|_| self.pivot.is_none() && !selecting && !self.editing.is_dragging())
            .filter(|_| self.reshape.hover.is_none() && self.reshape.press.is_none())
            .filter(|_| !rounding)
            .map(|p| BrushOutline {
                center: [p.x, p.z],
                radius: radius as f32,
                hardness: hardness as f32,
                square,
            });
        self.draw(ui, rect, outline);
        self.draw_places(ui, rect, session);
        if let Some(area) = session.agent_area() {
            self.draw_area(ui, rect, session, area);
        }
        if roads {
            self.draw_roads(ui, rect, session);
        }
        let editing_road = self.reshape.press.is_some() || self.reshape.selected.is_some();
        if rounding {
            self.draw_ring(ui, rect, session, target, settings.way.roundabout_radius);
            let hint = self.roundabout_hint(translator);
            show_hint(ui, rect, &hint);
        } else if editing_road {
            let mut hint = translator
                .t("Drag a point or the line to shape the road; click the selected line to add a point; Delete removes, C makes a sharp or smooth corner, Esc lets go")
                .to_owned();
            if let Some(shows) = self.road_shows(translator) {
                hint = format!("{shows}\n{hint}");
            }
            show_hint(ui, rect, &hint);
            self.road_buttons(ui, rect, session, translator);
        } else if let Some(kind) = drawing {
            if kind.is_line() {
                self.draw_line(ui, rect, kind, settings, session, ground.map(snapped));
            }
            let hint = self.drawing_hint(kind, translator);
            show_hint(ui, rect, &hint);
        } else if let Some(hint) = self.editing.hint() {
            show_hint(ui, rect, translator.t(hint));
        } else if tool.is_none()
            && !selecting
            && brush.mode == Mode::Erase
            && erase.water
            && let Some(at) = ground
        {
            let (rivers, lakes) = session.document().water_near(&[at], brush.radius());
            if !rivers.is_empty() || !lakes.is_empty() {
                let text = format!(
                    "{} · {}: {} · {}: {}",
                    translator.t("The eraser removes"),
                    translator.t("rivers"),
                    rivers.len(),
                    translator.t("lakes"),
                    lakes.len(),
                );
                show_hint(ui, rect, &text);
            }
        }
        result
    }

    /// Whether something is selected or dragged, which Esc lets go of.
    pub fn has_object(&self) -> bool {
        self.editing.selected().is_some()
            || self.editing.is_dragging()
            || self.drawing.is_pending()
            || self.reshape.selected.is_some()
            || self.reshape.press.is_some()
    }

    /// Drops the drag or the rotation, else the selection.
    pub fn escape(&mut self) {
        if self.reshape.press.take().is_some() || self.reshape.selected.take().is_some() {
            return;
        }
        if self.drawing.is_pending() {
            self.drawing.cancel();
            return;
        }
        self.editing.cancel();
        self.pressed_at = None;
    }

    /// The pointer's position while it is over the view and nothing covers it there.
    fn pointer_over(&self, ui: &Ui, rect: Rect) -> Option<Pos2> {
        ui.input(|i| i.pointer.latest_pos())
            .filter(|at| rect.contains(*at))
            .filter(|at| ui.ctx().layer_id_at(*at).is_none_or(|l| l == ui.layer_id()))
    }

    /// Delete, R and Shift+R, for what is selected or dragged.
    fn object_keys(&mut self, ui: &Ui, session: &mut Session) -> Result<(), CommandError> {
        if ui.ctx().text_edit_focused() {
            return Ok(());
        }
        let busy = self.editing.is_dragging() || self.editing.is_turning();
        if !busy && self.editing.selected().is_none() {
            return Ok(());
        }
        let pressed = |modifiers, key| ui.input_mut(|i| i.consume_key(modifiers, key));
        if pressed(Modifiers::NONE, Key::Delete) && !self.editing.is_dragging() {
            self.editing.delete(session)?;
        }
        // A shortcut without Shift also matches with it, so the shifted one comes first.
        if pressed(Modifiers::SHIFT, Key::R) {
            self.editing.toggle_free(session)?;
        }
        if pressed(Modifiers::NONE, Key::R) {
            self.editing.quarter_turn(session)?;
        }
        Ok(())
    }

    /// Where positions of the map appear in the view.
    fn projector<'a>(
        &self,
        rect: Rect,
        terrain: &'a Terrain,
    ) -> impl Fn([f64; 2]) -> Option<Pos2> + use<'a> {
        let view = self.camera.view_projection(rect.width() / rect.height());
        move |[x, z]: [f64; 2]| {
            let (x, z) = (x as f32, z as f32);
            let y = terrain.height_at(x, z).unwrap_or(0.0).max(0.0) + 0.5;
            let clip = view * Vec3::new(x, y, z).extend(1.0);
            (clip.w > 0.0).then(|| {
                Pos2::new(
                    rect.center().x + clip.x / clip.w * rect.width() * 0.5,
                    rect.center().y - clip.y / clip.w * rect.height() * 0.5,
                )
            })
        }
    }

    /// Selects and reshapes roads with the left button and keys. Returns true when the input
    /// of this frame belongs to a road, not to drawing or objects.
    fn road_input(
        &mut self,
        ui: &Ui,
        rect: Rect,
        response: &egui::Response,
        session: &mut Session,
        options: Options<'_>,
    ) -> bool {
        // A line being drawn may end on a road; Ctrl starts one there.
        let free = !self.drawing.is_pending()
            && !self.editing.is_turning()
            && !ui.input(|i| i.modifiers.command || i.modifiers.shift);
        self.reshape.hover = None;
        if free
            && self.reshape.press.is_none()
            && let Some(pos) = response.hover_pos()
        {
            self.reshape.hover = self.road_at(rect, pos, session, options.selecting);
        }
        let mut taken = self.reshape.press.is_some();
        for event in ui.input(|i| i.events.clone()) {
            match event {
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers,
                } if free
                    && !modifiers.shift
                    && !modifiers.command
                    && rect.contains(pos)
                    && response.contains_pointer() =>
                {
                    let element = self.road_at(rect, pos, session, options.selecting);
                    let ground = self.pick(rect, pos, session.terrain());
                    let (Some(element), Some(ground)) = (element, ground) else {
                        self.reshape.selected = None;
                        continue;
                    };
                    surrender_focus(ui.ctx());
                    self.editing = Editing::default();
                    taken = true;
                    self.reshape.press = Some(Press {
                        element,
                        from: pos,
                        at: ground_position(ground),
                        dragging: false,
                        again: self.reshape.selected == Some(element),
                    });
                }
                egui::Event::PointerMoved(pos) => {
                    if let Some(press) = &mut self.reshape.press {
                        press.dragging |= press.from.distance(pos) > DRAG_THRESHOLD;
                    }
                }
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    ..
                } if self.reshape.press.is_some() => {
                    let to = self
                        .pick(rect, pos, session.terrain())
                        .filter(|_| rect.contains(pos))
                        .map(|p| snapped(ground_position(p)));
                    if let Some(command) = self.reshape.release(to) {
                        self.change_road(session, &command, options.translator);
                    }
                }
                _ => {}
            }
        }
        // The release can be lost, for example when the window loses the focus.
        if !ui.input(|i| i.pointer.primary_down()) {
            self.reshape.press = None;
        }
        if self.reshape.selected.is_some() && !ui.ctx().text_edit_focused() {
            let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            if pressed(Key::Delete)
                && let Some(command) = self.reshape.delete_command()
            {
                self.change_road(session, &command, options.translator);
            }
            if pressed(Key::C)
                && let Some((node, corner)) = self.reshape.corner(session.document())
            {
                let other = match corner {
                    CornerStyle::Smooth => CornerStyle::Square,
                    CornerStyle::Square => CornerStyle::Smooth,
                };
                self.change_road(session, &set_corner(node, other), options.translator);
            }
        }
        taken
    }

    /// Places a roundabout on the junction clicked, or selects the one that is there.
    fn roundabout_input(
        &mut self,
        ui: &Ui,
        rect: Rect,
        response: &egui::Response,
        session: &mut Session,
        options: Options<'_>,
    ) {
        for event in ui.input(|i| i.events.clone()) {
            let egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers,
            } = event
            else {
                continue;
            };
            if modifiers.shift || !rect.contains(pos) || !response.contains_pointer() {
                continue;
            }
            surrender_focus(ui.ctx());
            match self.roundabout_target(rect, pos, session) {
                Some((node, Some(_))) => self.reshape.selected = Some(Element::Node(node)),
                Some((node, None)) => {
                    let command = way::roundabout(node, options.settings.way.roundabout_radius);
                    self.reshape.selected = None;
                    self.change_road(session, &command, options.translator);
                }
                None => self.reshape.selected = None,
            }
        }
        if let Some(Element::Node(node)) = self.reshape.selected
            && !ui.ctx().text_edit_focused()
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete))
        {
            let command = Command::RoadRoundaboutRemove { node: node.0 };
            self.change_road(session, &command, options.translator);
        }
    }

    /// The node a roundabout would go on under the pointer, with the radius of the one it has.
    /// An existing roundabout is taken anywhere inside its ring.
    fn roundabout_target(
        &self,
        rect: Rect,
        pos: Pos2,
        session: &Session,
    ) -> Option<(NodeId, Option<f64>)> {
        let screen = self.projector(rect, session.terrain());
        let ground = self.pick(rect, pos, session.terrain()).map(ground_position);
        session
            .document()
            .road_network()
            .nodes()
            .filter_map(|(id, node)| {
                let at = [node.position.x, node.position.z];
                let radius = node.roundabout.map(|r| r.radius);
                let gap = screen(at).map(|p| p.distance(pos));
                let inside = radius.zip(ground).is_some_and(|(radius, ground)| {
                    (ground[0] - at[0]).hypot(ground[1] - at[1]) <= radius
                });
                let near = gap.filter(|&gap| gap <= ROUNDABOUT_SNAP);
                let distance = near.or(inside.then_some(ROUNDABOUT_SNAP))?;
                Some((distance, id, radius))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, id, radius)| (id, radius))
    }

    /// The outline of where agent changes wait to be accepted, laid on the ground.
    fn draw_area(&self, ui: &Ui, rect: Rect, session: &Session, area: Area) {
        /// Pieces per side, so that the outline follows the ground.
        const PIECES: u32 = 48;
        let screen = self.projector(rect, session.terrain());
        let painter = ui.painter_at(rect);
        let stroke = egui::Stroke::new(2.5, AGENT_COLOR);
        let Area {
            min: [x0, z0],
            max: [x1, z1],
        } = area;
        let corners = [[x0, z0], [x1, z0], [x1, z1], [x0, z1], [x0, z0]];
        for side in corners.windows(2) {
            let &[a, b] = side else { continue };
            let points: Vec<Option<Pos2>> = (0..=PIECES)
                .map(|piece| {
                    let t = f64::from(piece) / f64::from(PIECES);
                    screen([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t])
                })
                .collect();
            for pair in points.windows(2) {
                // A piece behind the camera has no place on screen.
                if let &[Some(from), Some(to)] = pair {
                    painter.line_segment([from, to], stroke);
                }
            }
        }
    }

    /// The bounds, the zones with their names and the start, laid on the ground as they are or
    /// as the drawing would leave them.
    fn draw_places(&self, ui: &Ui, rect: Rect, session: &Session) {
        let planned = self.preview.plan.as_ref().and_then(|p| p.as_ref().ok());
        let document = planned.map_or(session.document(), |plan| &plan.document);
        let places = document.places();
        let screen = self.projector(rect, document.terrain());
        let painter = ui.painter_at(rect);
        let color = |[r, g, b]: [u8; 3]| egui::Color32::from_rgb(r, g, b);
        if let Some(bounds) = places.bounds() {
            let stroke = egui::Stroke::new(2.5, color(BOUNDS_COLOR));
            outline_on_ground(&painter, &screen, bounds, stroke);
        }
        for zone in places.zones() {
            let stroke = egui::Stroke::new(1.5, color(ZONE_COLOR));
            outline_on_ground(&painter, &screen, &zone.points, stroke);
            let count = zone.points.len().max(1) as f64;
            let middle = [0, 1].map(|i| zone.points.iter().map(|p| p[i]).sum::<f64>() / count);
            if let Some(at) = screen(middle) {
                let font = egui::TextStyle::Body.resolve(ui.style());
                let text = painter.layout_no_wrap(zone.name.clone(), font, color(ZONE_COLOR));
                let back = Rect::from_center_size(at, text.size());
                let shade = egui::Color32::from_black_alpha(150);
                painter.rect_filled(back.expand2(egui::vec2(6.0, 2.0)), 4.0, shade);
                painter.galley(back.min, text, color(ZONE_COLOR));
            }
        }
        if let Some(start) = places.start() {
            let arrow: Vec<Pos2> = start_arrow(start).into_iter().filter_map(&screen).collect();
            if let &[tip, left, tail, right] = arrow.as_slice() {
                // The arrow is hollow at the back, so it is filled as two triangles.
                for half in [[tip, left, tail], [tip, tail, right]] {
                    painter.add(egui::Shape::convex_polygon(
                        half.to_vec(),
                        color(START_COLOR),
                        egui::Stroke::NONE,
                    ));
                }
                // Far away the arrow is only a few pixels long.
                let ring = egui::Stroke::new(2.0, color(START_COLOR));
                let radius = tip.distance(tail).max(9.0) * 1.3;
                painter.circle_stroke(tail, radius, ring);
                let facing = (tip - tail).normalized();
                painter.line_segment([tail + facing * radius, tail + facing * radius * 2.0], ring);
            }
        }
    }

    /// The circle of the roundabout under the pointer or selected, red if it is refused.
    fn draw_ring(
        &self,
        ui: &Ui,
        rect: Rect,
        session: &Session,
        target: Option<(NodeId, Option<f64>)>,
        new_radius: f64,
    ) {
        let selected = match self.reshape.selected {
            Some(Element::Node(node)) => Some(node),
            _ => None,
        };
        let refused = matches!(self.preview.road, Some(Err(_)));
        let network = session.document().road_network();
        let screen = self.projector(rect, session.terrain());
        let painter = ui.painter_at(rect);
        for (id, node) in network.nodes() {
            let hovered = target.is_some_and(|(at, _)| at == id);
            let chosen = selected == Some(id) && node.roundabout.is_some();
            if !hovered && !chosen {
                continue;
            }
            let radius = node.roundabout.map_or(new_radius, |r| r.radius);
            let color = if refused && hovered {
                ui.visuals().error_fg_color
            } else {
                egui::Color32::WHITE
            };
            let ring: Vec<Pos2> = (0..=64)
                .filter_map(|step| {
                    let angle = f64::from(step) / 64.0 * std::f64::consts::TAU;
                    screen([
                        node.position.x + radius * angle.cos(),
                        node.position.z + radius * angle.sin(),
                    ])
                })
                .collect();
            painter.add(egui::Shape::line(ring, egui::Stroke::new(2.0, color)));
            if let Some(center) = screen([node.position.x, node.position.z]) {
                painter.circle_filled(center, 5.0, color);
            }
        }
    }

    /// How roundabouts are placed, and why the one under the pointer cannot be.
    fn roundabout_hint(&self, translator: &Translator) -> String {
        let how = translator.t(
            "Click a junction to make a roundabout; the wheel or [ and ] change the radius. Click a roundabout to change or remove it; Esc cancels",
        );
        match self.road_shows(translator) {
            Some(shows) => format!("{shows}\n{how}"),
            None => how.to_owned(),
        }
    }

    /// The road under the pointer; with the select tool, objects come first.
    fn road_at(
        &self,
        rect: Rect,
        pos: Pos2,
        session: &Session,
        selecting: bool,
    ) -> Option<Element> {
        let document = session.document();
        if selecting
            && document
                .pick_object(self.camera.eye, self.ray(rect, pos))
                .is_some()
        {
            return None;
        }
        let screen = self.projector(rect, session.terrain());
        reshape::pick(document.road_network(), &screen, pos)
    }

    /// Runs one change of a road as one undo step, saying so if it is refused.
    fn change_road(&mut self, session: &mut Session, command: &Command, translator: &Translator) {
        self.preview.clear();
        let old: BTreeSet<_> = session
            .document()
            .road_network()
            .nodes()
            .map(|(id, _)| id)
            .collect();
        if let Err(error) = session.edit(command) {
            self.refuse_road(translator, &error);
            return;
        }
        // An inserted point is selected, to be moved, squared or taken out again.
        if let Command::RoadInsertNode { point, to, .. } = command {
            let [x, z] = to.unwrap_or(*point);
            let gap = |p: [f64; 2]| (p[0] - x).hypot(p[1] - z);
            self.reshape.selected = session
                .document()
                .road_network()
                .nodes()
                .filter(|(id, _)| !old.contains(id))
                .map(|(id, node)| (id, gap([node.position.x, node.position.z])))
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(id, _)| Element::Node(id));
        }
        self.reshape.check(session.document());
        self.reshape.hover = None;
    }

    /// Runs the commands of one change of the selection as one undo step.
    pub fn change_selected(
        &mut self,
        session: &mut Session,
        commands: &[Command],
        translator: &Translator,
    ) {
        if commands.is_empty() {
            return;
        }
        self.preview.clear();
        if let Err(error) = session.edit_all(commands) {
            self.refuse_road(translator, &error);
        }
        self.reshape.check(session.document());
    }

    fn refuse_road(&mut self, translator: &Translator, error: &CommandError) {
        self.note = Some(format!(
            "{}: {}",
            translator.t(ROAD_REFUSED),
            explain(translator, error)
        ));
    }

    /// The centre lines and points of roads, as they are or as a drag would leave them.
    fn draw_roads(&self, ui: &Ui, rect: Rect, session: &Session) {
        let previewed = self
            .preview
            .road
            .as_ref()
            .and_then(|road| road.as_ref().ok())
            .filter(|_| self.reshape.press.is_some_and(|press| press.dragging))
            .map(|ghost| &ghost.preview);
        let network = previewed
            .and_then(|preview| preview.road_network.as_ref())
            .unwrap_or(session.document().road_network());
        let inserted = previewed
            .and_then(|preview| preview.changes.new_nodes.first())
            .map(|&id| NodeId(id));
        let terrain = previewed.map_or(session.terrain(), |preview| &preview.terrain);
        let screen = self.projector(rect, terrain);
        self.reshape
            .paint(&ui.painter_at(rect), network, &screen, inserted);
    }

    /// Why a drag would be refused, or what it would leave not as asked.
    fn road_shows(&self, translator: &Translator) -> Option<String> {
        match &self.preview.road {
            Some(Err(error)) => Some(explain(translator, error)),
            Some(Ok(ghost)) => ghost.warning_text(translator),
            None => None,
        }
    }

    /// What can be done with the selected point or stretch, as buttons over the map.
    fn road_buttons(
        &mut self,
        ui: &Ui,
        rect: Rect,
        session: &mut Session,
        translator: &Translator,
    ) {
        let Some(selected) = self.reshape.selected else {
            return;
        };
        let corner = self.reshape.corner(session.document());
        let mut command = None;
        egui::Area::new(egui::Id::unique("road_edit"))
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(rect.center_bottom() - egui::vec2(0.0, 16.0))
            .show(ui.ctx(), |ui| {
                kit::floating(ui, |ui| {
                    ui.horizontal(|ui| {
                        if let Some((node, current)) = corner {
                            let entries = [
                                (CornerStyle::Smooth, "Smooth curve"),
                                (CornerStyle::Square, "Sharp corner"),
                            ]
                            .map(|(style, label)| {
                                Entry::new(style, translator.t(label).to_owned())
                            });
                            let mut picked = current;
                            Segmented::new(
                                translator.t("Corner").to_owned(),
                                Bind::bound(&mut picked),
                                &entries,
                            )
                            .show(ui);
                            if picked != current {
                                command = Some(set_corner(node, picked));
                            }
                            Divider::vertical().show(ui);
                        }
                        let label = match selected {
                            Element::Node(_) => "Delete point",
                            Element::Segment(_) => "Delete stretch",
                        };
                        if Button::new(translator.t(label).to_owned())
                            .icon(IconId::new("trash"))
                            .variant(Variant::GHOST)
                            .show(ui)
                            .clicked()
                        {
                            command = self.reshape.delete_command();
                        }
                    });
                });
            });
        if let Some(command) = command {
            self.change_road(session, &command, translator);
        }
    }

    /// Selects, drags and drops objects with the left button.
    fn object_input(
        &mut self,
        ui: &Ui,
        rect: Rect,
        response: &egui::Response,
        session: &mut Session,
        options: Options<'_>,
    ) -> Result<(), CommandError> {
        let mut result = Ok(());
        for event in ui.input(|i| i.events.clone()) {
            match event {
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers,
                } if !options.blocked
                    && !modifiers.shift
                    && rect.contains(pos)
                    && response.contains_pointer() =>
                {
                    surrender_focus(ui.ctx());
                    if self.editing.is_turning() {
                        result = result.and(self.editing.confirm_turn(session));
                        continue;
                    }
                    let document = session.document();
                    let hit = document.pick_object(self.camera.eye, self.ray(rect, pos));
                    let ground = self.pick(rect, pos, session.terrain());
                    self.editing
                        .press(document, hit, ground.map(ground_position));
                    self.pressed_at = Some(pos);
                }
                egui::Event::PointerMoved(pos) => {
                    if self
                        .pressed_at
                        .is_some_and(|at| at.distance(pos) > DRAG_THRESHOLD)
                    {
                        self.editing.start_move(session.document());
                    }
                }
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    ..
                } => {
                    let ground = self
                        .pick(rect, pos, session.terrain())
                        .filter(|_| rect.contains(pos) && !options.blocked)
                        .map(ground_position);
                    result = result.and(self.editing.release(
                        session,
                        ground,
                        options.adapt_terrain,
                        options.selecting,
                    ));
                    self.pressed_at = None;
                }
                _ => {}
            }
        }
        // The release can be lost, for example when the window loses the focus.
        if self.editing.is_dragging()
            && (options.blocked || !ui.input(|i| i.pointer.primary_down()))
        {
            self.editing.cancel();
            self.pressed_at = None;
        }
        result
    }

    /// Draws rivers, lakes, forests, surfaces, places and brush strokes with the left button; the map changes only
    /// when a drawing is finished.
    fn draw_input(
        &mut self,
        ui: &Ui,
        rect: Rect,
        response: &egui::Response,
        session: &mut Session,
        kind: Kind,
        options: Options<'_>,
    ) -> Result<(), CommandError> {
        let settings = options.settings;
        let mut result = Ok(());
        if options.blocked {
            self.drawing.cancel();
            return result;
        }
        let events = ui.input(|i| i.events.clone());
        for event in events {
            match event {
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers,
                } if !modifiers.shift && rect.contains(pos) && response.contains_pointer() => {
                    surrender_focus(ui.ctx());
                    if let Some(point) = self.pick(rect, pos, session.terrain()) {
                        self.drawing.press(snapped(ground_position(point)));
                        self.drawn_from = Some(pos);
                    }
                }
                egui::Event::PointerMoved(pos) if self.drawing.is_pressed() => {
                    self.draw_to(rect, pos, session);
                }
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    ..
                } if self.drawing.is_pressed() => {
                    self.draw_to(rect, pos, session);
                    // A lake goes where the button went down.
                    let commands = self
                        .drawing
                        .commands(kind, settings, session.document(), None);
                    if self.drawing.release(kind, settings) {
                        let commands = if kind.is_line() {
                            self.drawing
                                .commands(kind, settings, session.document(), None)
                        } else {
                            commands
                        };
                        result = result.and(self.apply(session, kind, commands, options));
                    }
                }
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Secondary,
                    pressed: true,
                    ..
                } if kind.is_line() && rect.contains(pos) && response.contains_pointer() => {
                    result = result.and(self.finish_line(session, kind, options));
                }
                _ => {}
            }
        }
        // The release can be lost, for example when the window loses the focus.
        if self.drawing.is_pressed() && !ui.input(|i| i.pointer.primary_down()) {
            self.drawing.cancel();
        }
        if kind.is_line() && !ui.ctx().text_edit_focused() {
            let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            if pressed(Key::Backspace) {
                self.drawing.step_back();
            }
            if pressed(Key::Enter) {
                result = result.and(self.finish_line(session, kind, options));
            }
        }
        result
    }

    fn draw_to(&mut self, rect: Rect, pos: Pos2, session: &Session) {
        let far = self
            .drawn_from
            .is_some_and(|from| from.distance(pos) > DRAG_THRESHOLD);
        if let Some(point) = self.pick(rect, pos, session.terrain()) {
            self.drawing.move_to(snapped(ground_position(point)), far);
        }
    }

    fn finish_line(
        &mut self,
        session: &mut Session,
        kind: Kind,
        options: Options<'_>,
    ) -> Result<(), CommandError> {
        let commands = self
            .drawing
            .commands(kind, options.settings, session.document(), None);
        self.apply(session, kind, commands, options)
    }

    fn apply(
        &mut self,
        session: &mut Session,
        kind: Kind,
        commands: Vec<Command>,
        options: Options<'_>,
    ) -> Result<(), CommandError> {
        if commands.is_empty() {
            return Ok(());
        }
        let translator = options.translator;
        match session.edit_all(&commands) {
            Ok(painted) => {
                self.drawing.applied();
                // Short: the status bar is narrow, and the preview already said what was left out.
                self.note = painted.map(|report| {
                    let added = report.instances + report.objects;
                    format!("{}: {added}", translator.t("Items added"))
                });
                self.preview.clear();
                Ok(())
            }
            Err(error) => {
                // The points of a river or road stay, to be put right.
                if !kind.is_line() {
                    self.drawing.cancel();
                }
                self.note = Some(format!(
                    "{}: {}",
                    translator.t(PAINT_REFUSED),
                    explain(translator, &error)
                ));
                Ok(())
            }
        }
    }

    /// The line of the river or road being drawn, over the picture.
    fn draw_line(
        &self,
        ui: &Ui,
        rect: Rect,
        kind: Kind,
        settings: &Settings,
        session: &Session,
        hover: Option<[f64; 2]>,
    ) {
        let screen = self.projector(rect, session.terrain());
        let line = self.drawing.line(kind, settings, hover);
        let points: Vec<Pos2> = line.into_iter().filter_map(screen).collect();
        let painter = ui.painter_at(rect);
        let stroke = egui::Stroke::new(2.0, egui::Color32::WHITE);
        if kind.is_outline()
            && let [first, _, .., last] = points.as_slice()
        {
            let closing = egui::Stroke::new(1.0, egui::Color32::WHITE.gamma_multiply(0.6));
            painter.line_segment([*last, *first], closing);
        }
        for pair in points.windows(2) {
            if let &[a, b] = pair {
                painter.line_segment([a, b], stroke);
            }
        }
        for point in points {
            painter.circle_filled(point, 3.5, egui::Color32::WHITE);
        }
    }

    /// What can be done with the drawing tool, and what its preview shows.
    fn drawing_hint(&self, kind: Kind, translator: &Translator) -> String {
        let t = |key: &'static str| translator.t(key).to_owned();
        let how = match kind {
            Kind::River => t(
                "Click points or drag a line downstream; Enter or double-click makes the river, Backspace takes a point back, Esc cancels",
            ),
            Kind::Lake => t("Click to fill the basin; [ and ] change the water level"),
            Kind::Road => t(
                "Click points or drag a line; Enter, double-click or right-click makes the road, Backspace takes a point back, Esc cancels. Click an existing road to edit it, Ctrl+click to start on it",
            ),
            Kind::Path => t(
                "Click points or drag a line; Enter, double-click or right-click makes the path, Backspace takes a point back, Esc cancels. Click an existing road to edit it, Ctrl+click to start on it",
            ),
            Kind::Forest | Kind::Brush => t("Drag to paint; release to confirm, Esc to cancel"),
            Kind::Surface => {
                t("Drag to paint the ground and the roads; [ and ] change the radius, Esc cancels")
            }
            Kind::Start => t("Click where play starts, or drag from there towards where it faces"),
            Kind::Bounds => t(
                "Drag around the playable area, or click its corners and press Enter; Backspace takes a corner back, Esc cancels",
            ),
            Kind::Zone => t(
                "Drag around the zone, or click its corners and press Enter; Backspace takes a corner back, Esc cancels",
            ),
        };
        let shows = match &self.preview.plan {
            Some(Err(error)) => Some(explain(translator, error)),
            Some(Ok(plan)) => match (&plan.painted, plan.lake_area) {
                (Some(report), _) => Some(painted_note(translator, report)),
                (None, Some(area)) => Some(format!("{}: {area:.0} m²", t("Lake area"))),
                _ => None,
            },
            None => match &self.preview.road {
                Some(Err(error)) => Some(explain(translator, error)),
                Some(Ok(ghost)) => ghost.warning_text(translator),
                None => None,
            },
        };
        match shows {
            Some(shows) => format!("{shows}\n{how}"),
            None => how,
        }
    }

    /// Makes the drawn objects, the ghost and the previewed ground match the map and what is
    /// being dragged or drawn.
    fn show_objects(
        &mut self,
        context: &egui::Context,
        session: &Session,
        ground: Option<[f64; 2]>,
        adapt_terrain: bool,
    ) -> Result<(), CommandError> {
        let command = self.editing.command(ground, adapt_terrain);
        let wanted = Some((
            command,
            session.revision(),
            self.editing.selected(),
            self.preview.number,
        ));
        if self.shown == wanted {
            return Ok(());
        }
        let command = wanted.as_ref().and_then(|w| w.0.as_ref());
        let document = session.document();
        let (preview, result) = match command.map(|c| document.preview(c)) {
            Some(Ok(preview)) => (Some(preview), Ok(())),
            Some(Err(error)) => (None, Err(error)),
            None => (None, Ok(())),
        };
        let plan = self.preview.plan.as_ref().and_then(|p| p.as_ref().ok());
        let road = self.preview.road.as_ref().and_then(|p| p.as_ref().ok());
        let road = road.map(|ghost| &ghost.preview);
        let device = &self.render_state.device;
        let next = preview
            .as_ref()
            .map(|p| p.changes.remesh.clone())
            .or_else(|| plan.map(|p| p.chunks.clone()))
            .or_else(|| road.map(|p| p.changes.remesh.clone()))
            .unwrap_or_default();
        let stale: BTreeSet<ChunkKey> = self.previewed.union(&next).copied().collect();
        if !stale.is_empty() {
            let drawn = plan.map_or(document, |p| &p.document);
            let shown = preview.as_ref().or(road);
            let terrain = shown.map_or(drawn.terrain(), |p| &p.terrain);
            self.viewport
                .update(device, terrain, drawn.surfaces(), &stale);
            upload_water(&mut self.viewport, device, drawn, &stale);
            upload_roads(&mut self.viewport, device, drawn, &stale);
        }
        self.previewed = next;

        if let Some(meshes) = road.and_then(|p| p.road_meshes.as_ref()) {
            for (key, _) in document.road_chunks() {
                self.viewport
                    .set_roads(device, key, None, document.surfaces());
            }
            self.viewport
                .set_roads(device, PREVIEW_ROADS, Some(meshes), document.surfaces());
            self.roads_previewed = true;
        } else if std::mem::take(&mut self.roads_previewed) {
            let drawn = plan.map_or(document, |p| &p.document);
            let paved = drawn.road_chunks().map(|(key, _)| key).collect();
            self.viewport
                .set_roads(device, PREVIEW_ROADS, None, document.surfaces());
            upload_roads(&mut self.viewport, device, drawn, &paved);
        }

        let ghost_of = preview.as_ref().and_then(|p| p.object.as_ref());
        let hidden = ghost_of.map(|p| p.object.id);
        let selected = self.editing.selected();
        let mut solid = Vec::new();
        for placed in document.placements() {
            let id = Some(placed.object.id);
            if id != hidden {
                let look = if id == selected {
                    Look::Selected
                } else {
                    Look::Plain
                };
                objects::instances(&placed, look, &mut solid);
            }
        }
        let mut ghost = plan.map_or_else(Vec::new, |p| p.ghosts.clone());
        if let Some(placed) = ghost_of {
            objects::instances(placed, Look::Ghost, &mut ghost);
        }
        self.viewport.set_objects(device, solid, ghost);
        self.shown = wanted;
        self.drawn = None;
        // The status bar, laid out earlier, says what can be done now.
        context.request_repaint();
        result
    }

    /// One frame of Player View, which repaints continuously.
    fn show_visit(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        response: &egui::Response,
        session: &Session,
        blocked: bool,
    ) {
        // Nothing is pending in here, so this only follows what agents change.
        let shown = self.show_objects(ui.ctx(), session, None, false);
        debug_assert!(shown.is_ok());
        let Some(visit) = &mut self.visit else {
            return;
        };
        if response.clicked() && !blocked {
            visit.capture(ui.ctx(), true);
        }
        visit.advance(ui.ctx(), session.terrain(), blocked);
        self.camera = visit.camera();
        self.draw(ui, rect, None);
        ui.ctx().request_repaint();
    }

    /// Brings the meshes up to date with the map.
    fn upload(&mut self, context: &egui::Context, session: &mut Session) {
        let stale = session.take_stale();
        if stale.everything {
            // Another map: the character has nowhere to be.
            self.leave(context);
        }
        let device = &self.render_state.device;
        if stale.everything {
            self.viewport
                .load(device, session.terrain(), session.document().surfaces());
            let document = session.document();
            self.viewport
                .set_roads(device, PREVIEW_ROADS, None, document.surfaces());
            self.roads_previewed = false;
            let wet = document.water().chunks().map(|(key, _)| key).collect();
            upload_water(&mut self.viewport, device, document, &wet);
            let paved = document.road_chunks().map(|(key, _)| key).collect();
            upload_roads(&mut self.viewport, device, document, &paved);
            let squares = document.instance_squares().collect();
            upload_scatter(&mut self.viewport, device, document, &squares);
            self.camera = start_camera(self.viewport.bounds());
            self.held = None;
            self.editing = Editing::default();
            self.drawing.cancel();
            self.reshape = Reshape::default();
            self.preview.clear();
            self.previewed.clear();
        } else if !stale.chunks.is_empty()
            || !stale.road_chunks.is_empty()
            || stale.objects
            || !stale.squares.is_empty()
        {
            let document = session.document();
            self.viewport.update(
                device,
                session.terrain(),
                document.surfaces(),
                &stale.chunks,
            );
            upload_water(&mut self.viewport, device, document, &stale.chunks);
            upload_roads(&mut self.viewport, device, document, &stale.road_chunks);
            // Instances rest on the ground and give way to water, so theirs follow both.
            let side = f64::from(document.terrain().cell_size()) * f64::from(CHUNK_SAMPLES);
            let chunk = |square: i32| (f64::from(square) * SQUARE_SIZE / side).floor() as i32;
            let mut squares = stale.squares;
            squares.extend(
                document
                    .instance_squares()
                    .filter(|&(x, z)| stale.chunks.contains(&(chunk(x), chunk(z)))),
            );
            upload_scatter(&mut self.viewport, device, document, &squares);
            // Only an agent changes the map during Player View.
            if let Some(visit) = &mut self.visit {
                visit.set_solids(document.solids());
                visit.rest_on(session.terrain());
            }
        } else {
            return;
        }
        self.shown = None;
        self.drawn = None;
    }

    /// Orbits with a middle drag or a Shift drag.
    fn navigate(&mut self, ui: &Ui, rect: Rect, response: &egui::Response) {
        let (press, delta, shift) = ui.input(|i| {
            (
                i.pointer.press_origin(),
                i.pointer.delta(),
                i.modifiers.shift,
            )
        });
        let orbiting = response.drag_started_by(PointerButton::Middle)
            || (shift && self.held.is_none() && response.drag_started_by(PointerButton::Primary));
        if orbiting {
            // The pivot is what the drag started on.
            self.pivot = press.and_then(|at| {
                let (eye, direction) = (self.camera.eye, self.ray(rect, at));
                let distance = -eye.y / direction.y;
                (distance > 0.0 && distance < PICK_DISTANCE).then(|| eye + direction * distance)
            });
        }
        if response.drag_stopped() {
            self.pivot = None;
        }
        if let Some(pivot) = self.pivot
            && response.dragged()
        {
            self.camera
                .orbit(pivot, -delta.x * ORBIT_SPEED, -delta.y * ORBIT_SPEED);
        }
    }

    /// Turns the left button's presses, movements and releases into one stroke per drag. They
    /// are read one by one, so a drag shorter than a frame is not lost.
    fn paint(
        &mut self,
        ui: &Ui,
        rect: Rect,
        response: &egui::Response,
        session: &mut Session,
        options: Options<'_>,
    ) -> Result<(), CommandError> {
        let (brush, blocked) = (options.brush, options.blocked);
        let erase = (brush.mode == Mode::Erase).then_some(options.erase);
        let events = ui.input(|i| i.events.clone());
        let mut points = Vec::new();
        let mut result = Ok(());
        for event in events {
            match event {
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers,
                } if !blocked
                    && !modifiers.shift
                    && rect.contains(pos)
                    && response.contains_pointer() =>
                {
                    surrender_focus(ui.ctx());
                    self.held = Some(session.terrain().clone());
                    if let Some(point) = self.stroke_point(rect, pos) {
                        result = result.and(match erase {
                            Some(what) => session.begin_erase(brush, what, point),
                            None => session.begin_stroke(brush, point),
                        });
                    }
                }
                egui::Event::PointerMoved(pos) if session.is_painting() => {
                    points.extend(self.stroke_point(rect, pos));
                }
                egui::Event::PointerButton {
                    button: PointerButton::Primary,
                    pressed: false,
                    ..
                } => {
                    result = result.and(session.continue_stroke(std::mem::take(&mut points)));
                    session.end_stroke();
                    self.held = None;
                }
                _ => {}
            }
        }
        result = result.and(session.continue_stroke(points));
        // The release can be lost, for example when the window loses the focus.
        if !ui.input(|i| i.pointer.primary_down()) || blocked {
            session.end_stroke();
            self.held = None;
        }
        result
    }

    /// Where on the ground the pointer puts the brush.
    fn stroke_point(&self, rect: Rect, at: Pos2) -> Option<[f64; 2]> {
        let point = self.pick(rect, at, self.held.as_ref()?)?;
        Some([f64::from(point.x), f64::from(point.z)])
    }

    /// WASD moves over the ground while no text field has the keyboard.
    fn pan(&mut self, ui: &Ui) {
        if ui.ctx().text_edit_focused() {
            return;
        }
        let (direction, seconds) = ui.input(|i| {
            if i.modifiers.command {
                return (Vec2::ZERO, 0.0);
            }
            let axis = |positive, negative| {
                f32::from(u8::from(i.key_down(positive)))
                    - f32::from(u8::from(i.key_down(negative)))
            };
            // A long idle gap must not turn into one long jump.
            (
                Vec2::new(axis(Key::D, Key::A), axis(Key::W, Key::S)),
                i.stable_dt.min(0.05),
            )
        });
        if direction != Vec2::ZERO {
            // Metres per second grow with the height, so panning feels the same at any zoom.
            let speed = self.camera.eye.y.abs().max(20.0) * 0.6;
            self.camera.pan(direction.normalize() * speed * seconds);
            ui.ctx().request_repaint();
        }
    }

    fn ray(&self, rect: Rect, at: Pos2) -> Vec3 {
        let ndc = Vec2::new(
            (at.x - rect.center().x) / rect.width(),
            (rect.center().y - at.y) / rect.height(),
        ) * 2.0;
        self.camera.ray(ndc, rect.width() / rect.height())
    }

    /// The point seen at the screen position `at`: on the land, or on the surface of the sea.
    fn pick(&self, rect: Rect, at: Pos2, terrain: &Terrain) -> Option<Vec3> {
        let (eye, direction) = (self.camera.eye, self.ray(rect, at));
        let hit = terrain.pick(eye, direction, PICK_DISTANCE)?;
        if hit.y < 0.0 && eye.y > 0.0 && direction.y < 0.0 {
            return Some(eye + direction * (-eye.y / direction.y));
        }
        Some(hit)
    }

    /// Redraws the picture only when something in it changed, then shows it.
    fn draw(&mut self, ui: &Ui, rect: Rect, outline: Option<BrushOutline>) {
        let RenderState {
            device,
            queue,
            renderer,
            ..
        } = &self.render_state;
        let pixels = rect.size() * ui.ctx().pixels_per_point();
        let size = [pixels.x.round() as u32, pixels.y.round() as u32];
        self.pixels = size;
        if let Some(view) = self.viewport.resize(device, size) {
            let mut renderer = renderer.write();
            match self.texture {
                Some(id) => renderer.update_egui_texture_from_wgpu_texture(
                    device,
                    view,
                    wgpu::FilterMode::Linear,
                    id,
                ),
                None => {
                    self.texture = Some(renderer.register_native_texture(
                        device,
                        view,
                        wgpu::FilterMode::Linear,
                    ))
                }
            }
            self.drawn = None;
        }
        if self.drawn != Some((self.camera, outline)) {
            let start = Instant::now();
            self.viewport.render(device, queue, &self.camera, outline);
            self.draw_ms = start.elapsed().as_secs_f64() * 1000.0;
            self.drawn = Some((self.camera, outline));
        }
        if let Some(id) = self.texture {
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            ui.painter().image(id, rect, uv, egui::Color32::WHITE);
        }
    }

    pub fn seen(&self, terrain: &Terrain) -> Seen {
        let (eye, forward) = (self.camera.eye, self.camera.forward());
        let target = terrain
            .pick(eye, forward, PICK_DISTANCE)
            .filter(|hit| hit.distance(eye) >= 1.0)
            .unwrap_or_else(|| eye + forward * 100.0);
        let wide = |v: Vec3| v.to_array().map(f64::from);
        Seen {
            eye: wide(eye),
            target: wide(target),
            direction: forward.to_array(),
            fov_y: f64::from(self.camera.fov_y().to_degrees()),
            pixels: self.pixels,
            mode: self.visit.as_ref().map_or("editor", |v| v.mode_key()),
            pointer: self.hover.map(|p| p.to_array()),
        }
    }

    /// The readouts of the status bar.
    pub fn status(&self, translator: &Translator) -> Vec<String> {
        let format = translator.catalogs().format();
        let metres = |value: f32| format!("{} m", format.number(f64::from(value), 1));
        // In Player View the readouts are about the character, not the pointer.
        let feet = self.visit.as_ref().map(|visit| visit.player().feet());
        let coordinates = feet.or(self.hover).map_or_else(
            || "X —  Z —".to_owned(),
            |p| format!("X {}  Z {}", metres(p.x), metres(p.z)),
        );
        let height = feet
            .map(|p| p.y)
            .or(self.height)
            .map_or_else(|| "—".to_owned(), metres);
        let memory = resident_megabytes().map_or_else(
            || "—".to_owned(),
            |mb| format!("{} MB", format.number(mb, 0)),
        );
        let height = format!("{}: {height}", translator.t("Height"));
        if let Some(visit) = &self.visit {
            // The way of moving and how to get out take the place of the editor's readouts.
            let hint = if visit.is_captured() {
                translator.t("Press Esc to release the mouse, Tab to leave Player View")
            } else {
                translator.t("Click the view to look around, press Tab to leave Player View")
            };
            let mode = translator.t(visit.mode_name()).to_owned();
            return vec![mode, coordinates, height, hint.to_owned()];
        }
        vec![
            coordinates,
            height,
            format!(
                "{}: {} ms",
                translator.t("Viewport CPU time"),
                format.number(self.draw_ms, 2)
            ),
            format!("{}: {memory}", translator.t("Memory")),
            self.render_state.adapter.get_info().name,
        ]
    }
}

/// Draws a closed outline in pieces short enough to follow the ground.
fn outline_on_ground(
    painter: &egui::Painter,
    screen: &impl Fn([f64; 2]) -> Option<Pos2>,
    corners: &[[f64; 2]],
    stroke: egui::Stroke,
) {
    for (a, b) in corners.iter().zip(corners.iter().cycle().skip(1)) {
        let pieces = ((a[0] - b[0]).hypot(a[1] - b[1]) / 4.0)
            .ceil()
            .clamp(1.0, 64.0);
        let point = |i: u32| {
            let t = f64::from(i) / pieces;
            screen([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t])
        };
        for i in 0..pieces as u32 {
            // A piece behind the camera has no place on screen.
            if let (Some(from), Some(to)) = (point(i), point(i + 1)) {
                painter.line_segment([from, to], stroke);
            }
        }
    }
}

fn upload_water(
    viewport: &mut Viewport,
    device: &wgpu::Device,
    document: &Document,
    chunks: &BTreeSet<ChunkKey>,
) {
    for &key in chunks {
        viewport.set_water(device, key, &document.chunk_water_quads(key));
    }
}

fn upload_roads(
    viewport: &mut Viewport,
    device: &wgpu::Device,
    document: &Document,
    chunks: &BTreeSet<ChunkKey>,
) {
    for &key in chunks {
        let meshes = document.road_chunk_mesh(key);
        viewport.set_roads(device, key, meshes, document.surfaces());
    }
}

fn upload_scatter(
    viewport: &mut Viewport,
    device: &wgpu::Device,
    document: &Document,
    squares: &BTreeSet<(i32, i32)>,
) {
    let mut found: BTreeMap<(i32, i32), Vec<_>> =
        squares.iter().map(|&s| (s, Vec::new())).collect();
    for (square, instance) in document.instances_in(squares) {
        found.entry(square).or_default().push(instance);
    }
    for (square, instances) in found {
        viewport.set_scatter(device, square, &instances);
    }
}

/// What a paint command did, or would do.
fn painted_note(translator: &Translator, report: &PaintReport) -> String {
    let added = report.instances + report.objects;
    let mut text = format!("{}: {added}", translator.t("Items to add"));
    for (count, reason) in [
        (report.off_map, translator.t("off the ground")),
        (report.in_water, translator.t("in water")),
        (report.too_steep, translator.t("too steep")),
        (report.on_objects, translator.t("on objects")),
        (report.too_close, translator.t("too close")),
    ] {
        if count > 0 {
            text.push_str(&format!(" · {count} {reason}"));
        }
    }
    text
}

/// A point rounded to half a metre, so that the preview does not follow every tremor.
fn snapped(point: [f64; 2]) -> [f64; 2] {
    point.map(|v| (v * 2.0).round() / 2.0)
}

/// Says, on top of the map, what can be done with what is selected or dragged.
fn show_hint(ui: &Ui, rect: Rect, text: &str) {
    use craft::theme::ColorToken;
    let font = egui::TextStyle::Body.resolve(ui.style());
    let color = kit::token(ui, ColorToken::TextNormal);
    // A readable line length, centred over the map.
    let width = (rect.width() - 80.0).clamp(100.0, 640.0);
    let text = ui.painter().layout(text.to_owned(), font, color, width);
    let at = Pos2::new(rect.center().x - text.size().x * 0.5, rect.top() + 16.0);
    let back = Rect::from_min_size(at, text.size()).expand2(egui::vec2(14.0, 9.0));
    let radius = egui::CornerRadius::same(kit::CARD_RADIUS);
    let painter = ui.painter();
    let shadow = egui::Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: egui::Color32::from_black_alpha(80),
    };
    painter.add(shadow.as_shape(back, radius));
    let fill = kit::token(ui, ColorToken::SurfaceRaised).gamma_multiply(0.94);
    painter.rect_filled(back, radius, fill);
    let edge = egui::Stroke::new(1.0, kit::token(ui, ColorToken::LineDivider));
    painter.rect_stroke(back, radius, edge, egui::StrokeKind::Inside);
    painter.galley(at, text, color);
}

fn surrender_focus(context: &egui::Context) {
    // A text field keeps the keyboard until something else takes it.
    context.memory_mut(|m| {
        if let Some(focused) = m.focused() {
            m.surrender_focus(focused);
        }
    });
}

fn set_corner(node: NodeId, corner: CornerStyle) -> Command {
    Command::RoadSetNode {
        node: node.0,
        level: None,
        elevation: None,
        corner: Some(corner),
        sidewalk_left: None,
        sidewalk_right: None,
    }
}

/// `[x, z]` of a point of the map.
fn ground_position(point: Vec3) -> [f64; 2] {
    [f64::from(point.x), f64::from(point.z)]
}

/// Degrees the wheel asks to turn by in this frame.
fn wheel_turn(ui: &Ui) -> f64 {
    ui.input(|i| {
        i.events
            .iter()
            .filter_map(|event| match event {
                egui::Event::MouseWheel { unit, delta, .. } => {
                    // Some systems turn a wheel with Shift held into a sideways one.
                    let moved = if delta.y == 0.0 { delta.x } else { delta.y };
                    let notches = match unit {
                        egui::MouseWheelUnit::Point => moved / 50.0,
                        egui::MouseWheelUnit::Line | egui::MouseWheelUnit::Page => moved,
                    };
                    Some(f64::from(notches) * TURN_PER_NOTCH)
                }
                _ => None,
            })
            .sum()
    })
}

/// Looks at the middle of a map that has something on it, or at the origin of an empty one.
fn start_camera(bounds: Option<(Vec3, Vec3)>) -> Camera {
    let (target, distance) = bounds.map_or((Vec3::ZERO, START_DISTANCE), |(min, max)| {
        let middle = (min + max) * 0.5;
        let extent = (max.x - min.x).max(max.z - min.z);
        (
            Vec3::new(middle.x, 0.0, middle.z),
            (extent * 1.35).clamp(60.0, 1500.0),
        )
    });
    Camera::looking_at(target, 0.6, -0.75, distance)
}

/// Resident memory of this process; only read on Linux for now.
fn resident_megabytes() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?;
    let kilobytes: f64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
    Some(kilobytes / 1024.0)
}
