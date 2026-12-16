//! Placing and editing objects with the pointer and keys: the drag from the Assets tab, moving
//! and turning the selected object, deleting it. It only decides which commands to run; the view
//! reads the pointer and draws the result.

use atlascraft_core::{Command, CommandError, Document};

use crate::session::Session;

/// What the user is in the middle of.
#[derive(Clone, Debug, PartialEq)]
enum Gesture {
    /// An asset dragged from the Assets tab.
    Add {
        asset: String,
        yaw: f64,
    },
    /// The button went down on an object; moving the pointer makes it a drag.
    Press {
        id: u64,
        grab: [f64; 2],
    },
    Move {
        id: u64,
        grab: [f64; 2],
        yaw: f64,
    },
    /// Free rotation of the selected object, not applied yet.
    Turn {
        id: u64,
        yaw: f64,
    },
}

#[derive(Debug, Default)]
pub struct Editing {
    selected: Option<u64>,
    gesture: Option<Gesture>,
    /// The wheel turns instead of zooming.
    free: bool,
}

impl Editing {
    pub fn selected(&self) -> Option<u64> {
        self.selected
    }

    /// Whether the wheel turns the object instead of zooming.
    pub fn turns_freely(&self) -> bool {
        self.free
    }

    /// Whether a button is held down on something.
    pub fn is_dragging(&self) -> bool {
        matches!(
            self.gesture,
            Some(Gesture::Add { .. } | Gesture::Press { .. } | Gesture::Move { .. })
        )
    }

    /// Whether a free rotation waits to be confirmed.
    pub fn is_turning(&self) -> bool {
        matches!(self.gesture, Some(Gesture::Turn { .. }))
    }

    pub fn start_add(&mut self, asset: String) {
        *self = Self {
            gesture: Some(Gesture::Add { asset, yaw: 0.0 }),
            ..Self::default()
        };
    }

    /// The button went down on `hit`, with the ground under the pointer at `ground`.
    pub fn press(&mut self, document: &Document, hit: Option<u64>, ground: Option<[f64; 2]>) {
        *self = Self::default();
        let Some(object) = hit.and_then(|id| document.placed(id)) else {
            return;
        };
        let at = object.object.position;
        // Keeps the object where it is under the pointer, so that it does not jump.
        let grab = ground.map_or([0.0; 2], |g| [g[0] - at[0], g[1] - at[1]]);
        self.selected = hit;
        self.gesture = Some(Gesture::Press {
            id: object.object.id,
            grab,
        });
    }

    /// The pointer moved far enough from where it was pressed.
    pub fn start_move(&mut self, document: &Document) {
        if let Some(Gesture::Press { id, grab }) = self.gesture
            && let Some(placed) = document.placed(id)
        {
            self.gesture = Some(Gesture::Move {
                id,
                grab,
                yaw: placed.object.yaw,
            });
        }
    }

    /// The command that ending the gesture now would run, with the ground under the pointer at
    /// `ground`; `None` if there is nothing to show or do.
    pub fn command(&self, ground: Option<[f64; 2]>, adapt_terrain: bool) -> Option<Command> {
        match self.gesture.as_ref()? {
            Gesture::Add { asset, yaw } => Some(Command::ObjectPlace {
                asset: asset.clone(),
                position: ground?,
                yaw: *yaw,
                adapt_terrain,
            }),
            Gesture::Press { .. } => None,
            Gesture::Move { id, grab, yaw } => ground.map(|g| Command::ObjectMove {
                id: *id,
                position: [g[0] - grab[0], g[1] - grab[1]],
                yaw: Some(*yaw),
            }),
            Gesture::Turn { id, yaw } => Some(Command::ObjectRotate { id: *id, yaw: *yaw }),
        }
    }

    /// The button came up, over the ground at `ground` or outside the view.
    pub fn release(
        &mut self,
        session: &mut Session,
        ground: Option<[f64; 2]>,
        adapt_terrain: bool,
        select_new: bool,
    ) -> Result<(), CommandError> {
        if !self.is_dragging() {
            return Ok(());
        }
        let command = self.command(ground, adapt_terrain);
        let adding = matches!(self.gesture, Some(Gesture::Add { .. }));
        (self.gesture, self.free) = (None, false);
        let Some(command) = command else {
            return Ok(());
        };
        session.edit(&command)?;
        if adding && select_new {
            // A new object has the highest id of all.
            self.selected = session.document().objects().map(|o| o.id).max();
        }
        Ok(())
    }

    /// Drops the gesture without changing anything; with none, drops the selection.
    pub fn cancel(&mut self) {
        if self.gesture.take().is_none() {
            self.selected = None;
        }
        self.free = false;
    }

    /// Applies a free rotation that waits.
    pub fn confirm_turn(&mut self, session: &mut Session) -> Result<(), CommandError> {
        if let Some(Gesture::Turn { id, yaw }) = self.gesture {
            (self.gesture, self.free) = (None, false);
            session.edit(&Command::ObjectRotate { id, yaw })?;
        }
        Ok(())
    }

    /// Turns what is dragged or selected by 90 degrees.
    pub fn quarter_turn(&mut self, session: &mut Session) -> Result<(), CommandError> {
        match &mut self.gesture {
            Some(
                Gesture::Add { yaw, .. } | Gesture::Move { yaw, .. } | Gesture::Turn { yaw, .. },
            ) => {
                *yaw = (*yaw + 90.0).rem_euclid(360.0);
            }
            Some(Gesture::Press { .. }) | None => {
                if let Some(placed) = self.selected.and_then(|id| session.document().placed(id)) {
                    session.edit(&Command::ObjectRotate {
                        id: placed.object.id,
                        yaw: placed.object.yaw + 90.0,
                    })?;
                }
            }
        }
        Ok(())
    }

    /// Switches free rotation with the wheel on or off.
    pub fn toggle_free(&mut self, session: &mut Session) -> Result<(), CommandError> {
        match self.gesture {
            Some(Gesture::Add { .. } | Gesture::Move { .. }) => self.free = !self.free,
            Some(Gesture::Turn { .. }) => return self.confirm_turn(session),
            // A press that has not moved turns into a rotation.
            Some(Gesture::Press { .. }) | None => {
                if let Some(placed) = self.selected.and_then(|id| session.document().placed(id)) {
                    self.gesture = Some(Gesture::Turn {
                        id: placed.object.id,
                        yaw: placed.object.yaw,
                    });
                    self.free = true;
                }
            }
        }
        Ok(())
    }

    /// Turns by `degrees` while free rotation is on.
    pub fn turn(&mut self, degrees: f64) {
        if !self.free {
            return;
        }
        if let Some(
            Gesture::Add { yaw, .. } | Gesture::Move { yaw, .. } | Gesture::Turn { yaw, .. },
        ) = &mut self.gesture
        {
            *yaw = (*yaw + degrees).rem_euclid(360.0);
        }
    }

    pub fn delete(&mut self, session: &mut Session) -> Result<(), CommandError> {
        if let Some(id) = self.selected.take() {
            (self.gesture, self.free) = (None, false);
            session.edit(&Command::ObjectDelete { id })?;
        }
        Ok(())
    }

    /// Forgets an object that is gone, as after an undo.
    pub fn check(&mut self, document: &Document) {
        if self
            .selected
            .is_some_and(|id| document.placed(id).is_none())
        {
            self.cancel();
            self.selected = None;
        }
    }

    /// How to use what is going on, to translate.
    pub fn hint(&self) -> Option<&'static str> {
        Some(match &self.gesture {
            Some(Gesture::Turn { .. }) => {
                "Turn with the wheel; click or Shift+R to confirm, Esc to cancel"
            }
            Some(Gesture::Add { .. } | Gesture::Move { .. }) if self.free => {
                "Turn with the wheel; release to place, Esc to cancel"
            }
            Some(Gesture::Add { .. } | Gesture::Move { .. }) => {
                "Release to place, R or Shift+R to turn, Esc to cancel"
            }
            _ if self.selected.is_some() => "Drag to move, R or Shift+R to turn, Del to delete",
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use atlascraft_core::{Document, Library};

    use super::*;

    fn session() -> Session {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/library");
        let mut session = Session::new(Document::default());
        session.use_library(&Arc::new(Library::load(&dir)));
        session
    }

    fn house(session: &Session) -> Option<(u64, [f64; 2], f64)> {
        let object = session.document().objects().next()?;
        Some((object.id, object.position, object.yaw))
    }

    #[test]
    fn dragging_places_and_moves_in_one_undo_step_each() {
        let mut session = session();
        let mut editing = Editing::default();
        editing.start_add("house_small".to_owned());
        assert!(editing.quarter_turn(&mut session).is_ok());
        assert!(
            editing
                .release(&mut session, Some([5.0, 6.0]), true, true)
                .is_ok()
        );
        let placed = house(&session);
        assert_eq!(placed.map(|h| (h.1, h.2)), Some(([5.0, 6.0], 90.0)));
        assert_eq!(editing.selected(), placed.map(|h| h.0));

        // Grabbed off centre, the object keeps its distance from the pointer.
        editing.press(session.document(), editing.selected(), Some([7.0, 6.0]));
        editing.start_move(session.document());
        assert!(
            editing
                .release(&mut session, Some([27.0, 16.0]), true, true)
                .is_ok()
        );
        assert_eq!(house(&session).map(|h| h.1), Some([25.0, 16.0]));

        assert!(session.undo().is_ok());
        assert_eq!(house(&session), placed);
        assert!(session.undo().is_ok());
        assert_eq!(session.document().object_count(), 0);
        editing.check(session.document());
        assert_eq!(editing.selected(), None);
    }

    #[test]
    fn a_free_rotation_changes_the_map_only_when_confirmed() {
        let mut session = session();
        let mut editing = Editing::default();
        editing.start_add("house_small".to_owned());
        assert!(
            editing
                .release(&mut session, Some([0.0, 0.0]), true, true)
                .is_ok()
        );
        for confirm in [false, true] {
            assert!(editing.toggle_free(&mut session).is_ok());
            editing.turn(30.0);
            assert_eq!(house(&session).map(|h| h.2), Some(0.0));
            if confirm {
                assert!(editing.toggle_free(&mut session).is_ok());
            } else {
                editing.cancel();
            }
        }
        assert_eq!(house(&session).map(|h| h.2), Some(30.0));
        assert!(editing.delete(&mut session).is_ok());
        assert_eq!(session.document().object_count(), 0);
    }

    #[test]
    fn a_drop_outside_the_view_places_nothing() {
        let mut session = session();
        let mut editing = Editing::default();
        editing.start_add("bench".to_owned());
        assert!(editing.release(&mut session, None, true, true).is_ok());
        assert_eq!(session.document().object_count(), 0);
        assert!(!editing.is_dragging());
    }
}
