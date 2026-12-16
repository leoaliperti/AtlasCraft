//! The water, preset and eraser commands.

use std::sync::Arc;

use super::Document;
use crate::Changes;
use crate::command::{Command, CommandError, within};
use crate::history::Step;
use crate::scatter::{self, MAX_PRESETS, builtin_presets};
use crate::terrain::{MAX_COORDINATE, MAX_HEIGHT};
use crate::water::{self, Lake, MAX_LAKES, MAX_RIVER_CUT, River};

fn is_builtin(name: &str) -> bool {
    builtin_presets().iter().any(|p| p.name == name)
}

impl Document {
    /// Checks and applies one of the commands that need no more than a step.
    pub(super) fn edit(&mut self, command: &Command) -> Result<Changes, CommandError> {
        let mut step = Step::default();
        let mut used_id = false;
        match command {
            Command::RiverAdd {
                points,
                width,
                depth,
            } => {
                let river = River {
                    id: self.next_id,
                    points: points.clone(),
                    width: *width,
                    depth: *depth,
                };
                river.validate()?;
                let all = self.rivers().chain(std::iter::once(&river));
                if !water::rivers_fit(self.base.cell_size(), all) {
                    return Err(CommandError::TooManyRivers);
                }
                let bed = water::bed(&self.base, &river);
                if bed.deepest > MAX_RIVER_CUT {
                    return Err(CommandError::RiverCut(bed.deepest));
                }
                if bed.chunks.keys().all(|&k| self.base.chunk(k).is_none())
                    || bed.profile.iter().all(|s| {
                        self.base
                            .height_at(s.at[0] as f32, s.at[1] as f32)
                            .is_none()
                    })
                {
                    return Err(CommandError::RiverOffMap);
                }
                used_id = true;
                step.rivers.insert(river.id, Some(Arc::new(river)));
            }
            Command::RiverDelete { id } => {
                if !self.rivers.contains_key(id) {
                    return Err(CommandError::UnknownRiver(*id));
                }
                step.rivers.insert(*id, None);
            }
            Command::LakeAdd { point, level } => {
                for value in point {
                    within("point", *value, -MAX_COORDINATE, MAX_COORDINATE)?;
                }
                let max = f64::from(MAX_HEIGHT);
                within("level", f64::from(*level), -max, max)?;
                if self.lakes.len() >= MAX_LAKES {
                    return Err(CommandError::TooManyLakes);
                }
                let lake = Lake {
                    id: self.next_id,
                    point: *point,
                    level: *level,
                };
                if let Some(problem) = water::fill(&self.carved, &lake).problem {
                    return Err(problem.into());
                }
                used_id = true;
                step.lakes.insert(lake.id, Some(Arc::new(lake)));
            }
            Command::LakeDelete { id } => {
                if !self.lakes.contains_key(id) {
                    return Err(CommandError::UnknownLake(*id));
                }
                step.lakes.insert(*id, None);
            }
            Command::BrushPresetCreate(preset) => {
                preset.validate()?;
                if is_builtin(&preset.name) {
                    return Err(CommandError::BuiltinPreset(preset.name.clone()));
                }
                if !self.presets.contains_key(&preset.name) && self.presets.len() >= MAX_PRESETS {
                    return Err(CommandError::TooManyPresets);
                }
                for choice in &preset.assets {
                    self.paintable(&choice.asset)?;
                }
                step.presets
                    .insert(preset.name.clone(), Some(Arc::new(preset.clone())));
            }
            Command::BrushPresetDelete { name } => {
                if is_builtin(name) {
                    return Err(CommandError::BuiltinPreset(name.clone()));
                }
                if !self.presets.contains_key(name) {
                    return Err(CommandError::UnknownPreset(name.clone()));
                }
                step.presets.insert(name.clone(), None);
            }
            Command::ScatterErase {
                points,
                radius,
                preset,
            } => {
                scatter::check_stroke(points, *radius)?;
                step = self.erase(points, *radius, preset.as_deref());
            }
            _ => return Err(CommandError::OutOfRange("command")),
        }
        if used_id {
            self.next_id += 1;
        }
        Ok(self.commit(step))
    }
}
