//! Painting with the programmable brush, its eraser and the instances it leaves.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use glam::Vec3;

use super::Document;
use crate::Changes;
use crate::asset::{Asset, Category, CollisionRule, TerrainRule};
use crate::command::CommandError;
use crate::history::Step;
use crate::object::{self, Object, Solid};
use crate::roads::RoadLines;
use crate::scatter::{
    self, Align, Footprints, Kind, MAX_PAINTED, MAX_SCATTERED, PaintReport, Preset, Scattered,
    Stored, builtin_presets, cell_of, under_water,
};
use crate::water::to_segment;

/// Room kept between an instance and the footprint of an object, in metres.
const OBJECT_MARGIN: f64 = 0.5;

impl Document {
    /// The presets saved in the map, by name. See also [`crate::scatter::builtin_presets`].
    pub fn presets(&self) -> impl Iterator<Item = &Preset> {
        self.presets.values().map(|p| &**p)
    }

    /// A saved or built-in preset.
    pub fn preset(&self, name: &str) -> Option<Preset> {
        match self.presets.get(name) {
            Some(preset) => Some(Preset::clone(preset)),
            None => builtin_presets().into_iter().find(|p| p.name == name),
        }
    }

    /// The kinds that have instances.
    pub fn live_kinds(&self) -> impl Iterator<Item = &Kind> {
        self.kinds
            .iter()
            .zip(&self.counts)
            .filter(|(_, count)| **count > 0)
            .map(|(kind, _)| &**kind)
    }

    /// How many instances are stored, shown or not.
    pub fn instance_count(&self) -> usize {
        self.counts.iter().sum()
    }

    pub(crate) fn stored_instances(&self) -> impl Iterator<Item = (&Stored, &Arc<Kind>)> {
        self.scatter
            .values()
            .flat_map(|list| list.iter())
            .filter_map(|s| Some((s, self.kinds.get(usize::from(s.kind))?)))
    }

    /// The instances as they are seen: not those without ground, or covered by water or an
    /// object against their preset.
    pub fn instances(&self) -> impl Iterator<Item = Scattered<'_>> {
        let footprints = Footprints::of(self.objects());
        self.stored_instances()
            .filter_map(move |(stored, kind)| self.shown(stored, kind, &footprints))
    }

    /// The squares of [`scatter::SQUARE_SIZE`] metres that hold instances, shown or not.
    pub fn instance_squares(&self) -> impl Iterator<Item = (i32, i32)> {
        self.scatter.keys().copied()
    }

    /// [`Document::instances`] of some squares only, each with its square.
    pub fn instances_in(
        &self,
        squares: &BTreeSet<(i32, i32)>,
    ) -> impl Iterator<Item = ((i32, i32), Scattered<'_>)> {
        let footprints = Footprints::of(self.objects());
        squares
            .iter()
            .filter_map(|square| Some((*square, self.scatter.get(square)?)))
            .flat_map(|(square, list)| list.iter().map(move |stored| (square, stored)))
            .filter_map(move |(square, stored)| {
                let kind = self.kinds.get(usize::from(stored.kind))?;
                Some((square, self.shown(stored, kind, &footprints)?))
            })
    }

    fn shown<'a>(
        &'a self,
        stored: &Stored,
        kind: &'a Kind,
        footprints: &Footprints,
    ) -> Option<Scattered<'a>> {
        let position = stored.position();
        let ground = self
            .effective
            .height_at(position[0] as f32, position[1] as f32)?;
        if (kind.avoid_water && under_water(ground, &self.water, position))
            || (kind.avoid_objects && footprints.near(position, 0.0))
            || self.on_road(position, 0.0)
        {
            return None;
        }
        let info = kind.asset.info();
        let scale = f32::from(stored.scale) / 1000.0;
        let sunk = match info.terrain {
            TerrainRule::Embed => info.embed_depth * scale,
            _ => 0.0,
        };
        Some(Scattered {
            kind,
            position,
            y: ground - sunk,
            yaw: f64::from(stored.yaw) * 360.0 / 65536.0,
            scale,
            up: match kind.align {
                Align::Upright | Align::Road => Vec3::Y,
                Align::Slope => self.normal_at(position),
            },
        })
    }

    fn normal_at(&self, p: [f64; 2]) -> Vec3 {
        let cell = f64::from(self.effective.cell_size());
        let [ix, iz] = p.map(|v| (v / cell).round() as i32);
        self.effective.normal(ix, iz)
    }

    /// What is solid of the instances.
    pub(super) fn instance_solids(&self, into: &mut Vec<Solid>) {
        for instance in self.instances() {
            let info = instance.kind.asset.info();
            if info.collision == CollisionRule::None {
                continue;
            }
            if info.collision == CollisionRule::Mesh {
                object::mesh_solids(
                    &instance.kind.asset,
                    instance.position,
                    instance.yaw,
                    instance.y,
                    instance.scale,
                    into,
                );
                continue;
            }
            into.push(Solid {
                polygon: instance
                    .footprint()
                    .iter()
                    .map(|p| p.map(|c| c as f32))
                    .collect(),
                bottom: instance.y,
                top: instance.y + info.height * instance.scale,
            });
        }
    }

    /// An asset that a preset may paint.
    pub(super) fn paintable(&self, id: &str) -> Result<&Arc<Asset>, CommandError> {
        let asset = self
            .asset(id)
            .ok_or_else(|| CommandError::UnknownAsset(id.to_owned()))?;
        match asset.info().category {
            Category::Foundations => Err(CommandError::FoundationAlone(id.to_owned())),
            _ => Ok(asset),
        }
    }

    pub(super) fn paint(
        &mut self,
        name: &str,
        points: &[[f64; 2]],
        radius: f64,
        seed: u64,
    ) -> Result<Changes, CommandError> {
        scatter::check_stroke(points, radius)?;
        let preset = self
            .preset(name)
            .ok_or_else(|| CommandError::UnknownPreset(name.to_owned()))?;
        let spacing = (100.0 / preset.density).sqrt();
        let candidates = scatter::candidates(points, radius, spacing, seed)?;

        // Each choice with its asset and, if it has a ground rule, its foundation.
        let mut choices = Vec::new();
        for choice in &preset.assets {
            let asset = Arc::clone(self.paintable(&choice.asset)?);
            let foundation = match &asset.info().foundation {
                None => None,
                Some(id) => Some(Arc::clone(
                    self.asset(id)
                        .filter(|a| a.info().category == Category::Foundations)
                        .ok_or_else(|| CommandError::MissingFoundation(id.clone()))?,
                )),
            };
            choices.push((choice.weight, asset, foundation));
        }
        let total: f64 = choices.iter().map(|c| c.0).sum();

        let mut report = PaintReport::default();
        let roads = (preset.align == Align::Road).then(|| RoadLines::new(&self.roads.geometry));
        let mut footprints = Footprints::of(self.objects());
        // Positions to keep the spacing from: stored instances, painted objects and new ones.
        let gap = preset.min_spacing;
        let grid = |p: [f64; 2]| p.map(|v| (v / gap.max(1.0)).floor() as i32);
        let mut taken: HashMap<[i32; 2], Vec<[f64; 2]>> = HashMap::new();
        if gap > 0.0 && !candidates.is_empty() {
            let (mut low, mut high) = ([f64::MAX; 2], [f64::MIN; 2]);
            for (p, _) in &candidates {
                for axis in 0..2 {
                    low[axis] = low[axis].min(p[axis] - gap);
                    high[axis] = high[axis].max(p[axis] + gap);
                }
            }
            let (first, last) = (cell_of(low), cell_of(high));
            let stored = self
                .scatter
                .iter()
                .filter(|((x, z), _)| {
                    (first.0..=last.0).contains(x) && (first.1..=last.1).contains(z)
                })
                .flat_map(|(_, list)| list.iter().map(Stored::position));
            let painted = self
                .objects()
                .filter(|o| o.preset.is_some())
                .map(|o| o.position);
            for p in stored.chain(painted) {
                taken.entry(grid(p)).or_default().push(p);
            }
        }

        // Each candidate with the asset picked for it. Objects take their room first, so that
        // nothing is added below a building of the same stroke.
        let is_object = |asset: &Asset| {
            matches!(
                asset.info().terrain,
                TerrainRule::Adapt | TerrainRule::Foundation
            )
        };
        let mut picked: Vec<_> = candidates
            .into_iter()
            .filter_map(|(position, mut random)| {
                let mut pick = random.next() * total;
                let choice = choices.iter().find(|c| {
                    pick -= c.0;
                    pick < 0.0
                })?;
                Some((position, random, choice))
            })
            .collect();
        picked.sort_by_key(|(_, _, choice)| !is_object(&choice.1));

        let mut added: BTreeMap<(i32, i32), Vec<Stored>> = BTreeMap::new();
        let mut kinds: Vec<Arc<Kind>> = Vec::new();
        let mut objects: Vec<Object> = Vec::new();
        for (position, mut random, (_, asset, foundation)) in picked {
            let turn = random.next() - 0.5;
            let toward = roads.as_ref().and_then(|roads| roads.facing(position));
            // Facing a road, a full random turn would undo the facing, so it is left out.
            let variation = match toward {
                Some(_) if preset.yaw_variation >= 360.0 => 0.0,
                _ => preset.yaw_variation,
            };
            let yaw = (toward.unwrap_or(0.0) + preset.yaw + turn * variation).rem_euclid(360.0);
            let scale = preset.scale[0] + random.next() * (preset.scale[1] - preset.scale[0]);
            let info = asset.info();
            let object = is_object(asset);
            // The position as it will be stored.
            let position = position.map(|v| (v * 100.0).round() / 100.0);
            let Some(ground) = self
                .effective
                .height_at(position[0] as f32, position[1] as f32)
            else {
                report.off_map += 1;
                continue;
            };
            if preset.avoid_water && under_water(ground, &self.water, position) {
                report.in_water += 1;
                continue;
            }
            let steep = self
                .normal_at(position)
                .y
                .clamp(-1.0, 1.0)
                .acos()
                .to_degrees();
            if f64::from(steep) > preset.max_slope + 1e-3 {
                report.too_steep += 1;
                continue;
            }
            // An object needs room for its whole footprint.
            let reach = info
                .footprint
                .iter()
                .map(|p| f64::from(p[0].hypot(p[1])))
                .fold(0.0, f64::max);
            let margin = if object { reach } else { OBJECT_MARGIN };
            // An object may not stand with a corner in the water or beyond the ground either.
            if object && preset.avoid_water {
                let dry = info.footprint.iter().all(|&corner| {
                    let at = crate::to_world(position, yaw, corner);
                    self.effective
                        .height_at(at[0] as f32, at[1] as f32)
                        .is_some_and(|ground| !under_water(ground, &self.water, at))
                });
                if !dry {
                    report.in_water += 1;
                    continue;
                }
            }
            if self.on_road(position, margin) {
                report.on_roads += 1;
                continue;
            }
            if preset.avoid_objects && footprints.near(position, margin) {
                report.on_objects += 1;
                continue;
            }
            let [gx, gz] = grid(position);
            let close = gap > 0.0
                && (gz - 1..=gz + 1).any(|z| {
                    (gx - 1..=gx + 1).any(|x| {
                        taken.get(&[x, z]).is_some_and(|list| {
                            list.iter()
                                .any(|p| (p[0] - position[0]).hypot(p[1] - position[1]) < gap)
                        })
                    })
                });
            if close {
                report.too_close += 1;
                continue;
            }
            if report.instances + report.objects >= MAX_PAINTED {
                return Err(CommandError::PaintTooLarge);
            }
            taken.entry([gx, gz]).or_default().push(position);
            if object {
                let object = Object {
                    id: self.next_id + objects.len() as u64,
                    asset: Arc::clone(asset),
                    foundation: foundation.clone(),
                    position,
                    yaw: if yaw < 360.0 { yaw } else { 0.0 },
                    adapt_terrain: true,
                    preset: Some(preset.name.clone()),
                };
                if preset.avoid_objects {
                    footprints.add(object.footprint());
                }
                objects.push(object);
                if objects.len() > crate::MAX_OBJECTS {
                    return Err(CommandError::TooManyObjects);
                }
                report.objects += 1;
                continue;
            }
            let kind = Kind {
                preset: preset.name.clone(),
                asset: Arc::clone(asset),
                align: preset.align,
                avoid_water: preset.avoid_water,
                avoid_objects: preset.avoid_objects,
            };
            let index = self
                .kinds
                .iter()
                .chain(&kinds)
                .position(|k| **k == kind)
                .unwrap_or_else(|| {
                    kinds.push(Arc::new(kind));
                    self.kinds.len() + kinds.len() - 1
                });
            let stored = Stored {
                kind: u16::try_from(index).map_err(|_| CommandError::TooManyInstances)?,
                x: (position[0] * 100.0).round() as i32,
                z: (position[1] * 100.0).round() as i32,
                yaw: (yaw / 360.0 * 65536.0).round() as u32 as u16,
                scale: (scale * 1000.0).round() as u16,
            };
            added.entry(stored.cell()).or_default().push(stored);
            report.instances += 1;
        }

        if self.instance_count() + report.instances > MAX_SCATTERED {
            return Err(CommandError::TooManyInstances);
        }
        let used: BTreeSet<u16> = added.values().flatten().map(|s| s.kind).collect();
        let painted = self.live_kinds().map(|k| &k.asset).chain(
            self.kinds
                .iter()
                .chain(&kinds)
                .enumerate()
                .filter(|(i, _)| used.iter().any(|&u| usize::from(u) == *i))
                .map(|(_, k)| &k.asset),
        );
        let every = self.objects().chain(&objects);
        if !self.fits(every, painted) {
            return Err(match objects.is_empty() {
                true => CommandError::TooManyInstances,
                false => CommandError::TooManyObjects,
            });
        }

        let mut step = Step::default();
        for (key, more) in added {
            let mut list = self.scatter.get(&key).map_or_else(Vec::new, |l| l.to_vec());
            list.extend(more);
            step.scatter.insert(key, Some(Arc::new(list)));
        }
        self.counts.resize(self.kinds.len() + kinds.len(), 0);
        self.kinds.extend(kinds);
        self.next_id += objects.len() as u64;
        for object in objects {
            step.objects.insert(object.id, Some(Arc::new(object)));
        }
        let mut changes = self.commit(step);
        changes.painted = Some(report);
        Ok(changes)
    }

    /// The step that removes what a preset (or any) painted near a stroke.
    pub(super) fn erase(&self, points: &[[f64; 2]], radius: f64, preset: Option<&str>) -> Step {
        let segments: Vec<_> = scatter::segments(points).collect();
        // The segments that can reach into each square that holds instances.
        let mut near: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();
        for (i, (a, b)) in segments.iter().enumerate() {
            let low = cell_of([a[0].min(b[0]) - radius, a[1].min(b[1]) - radius]);
            let high = cell_of([a[0].max(b[0]) + radius, a[1].max(b[1]) + radius]);
            for (key, _) in self.scatter.range((low.0, low.1)..=(high.0, high.1)) {
                if (low.1..=high.1).contains(&key.1) {
                    near.entry(*key).or_default().push(i);
                }
            }
        }
        let hit = |p: [f64; 2], which: &mut dyn Iterator<Item = usize>| {
            which
                .filter_map(|i| segments.get(i))
                .any(|&(a, b)| to_segment(p, a, b).0 <= radius)
        };
        let matches = |name: &str| preset.is_none_or(|wanted| wanted == name);
        let mut step = Step::default();
        for (key, which) in near {
            let Some(list) = self.scatter.get(&key) else {
                continue;
            };
            let kept: Vec<Stored> = list
                .iter()
                .filter(|s| {
                    let chosen = self
                        .kinds
                        .get(usize::from(s.kind))
                        .is_some_and(|k| matches(&k.preset));
                    !(chosen && hit(s.position(), &mut which.iter().copied()))
                })
                .copied()
                .collect();
            if kept.len() != list.len() {
                let kept = (!kept.is_empty()).then(|| Arc::new(kept));
                step.scatter.insert(key, kept);
            }
        }
        for object in self.objects() {
            if object.preset.as_deref().is_some_and(matches)
                && hit(object.position, &mut (0..segments.len()))
            {
                step.objects.insert(object.id, None);
            }
        }
        step
    }
}
