//! Undo and redo. A step keeps the earlier version of only the chunks it changed.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use crate::terrain::{CHUNK_LEN, Chunk, ChunkKey};

/// Default memory the undo and redo steps may use.
pub(crate) const DEFAULT_BUDGET: usize = 256 * 1024 * 1024;

/// Chunk versions to put back; `None` means the chunk did not exist.
pub(crate) type Step = BTreeMap<ChunkKey, Option<Arc<Chunk>>>;

fn bytes(step: &Step) -> usize {
    step.values()
        .map(|chunk| {
            let heights = chunk.as_ref().map_or(0, |_| CHUNK_LEN * size_of::<f32>());
            heights + size_of::<(ChunkKey, Option<Arc<Chunk>>)>()
        })
        .sum()
}

#[derive(Clone, Debug)]
pub(crate) struct History {
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    group: Option<Step>,
    budget: usize,
}

impl History {
    pub(crate) fn new(budget: usize) -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            group: None,
            budget,
        }
    }

    pub(crate) fn in_group(&self) -> bool {
        self.group.is_some()
    }

    /// Opens a group. Returns false if one is open already.
    pub(crate) fn begin_group(&mut self) -> bool {
        let opened = self.group.is_none();
        self.group.get_or_insert_with(Step::new);
        opened
    }

    /// Records a change, given the versions it replaced.
    pub(crate) fn record(&mut self, before: Step) {
        match &mut self.group {
            // The group keeps the oldest version of each chunk.
            Some(group) => {
                for (key, chunk) in before {
                    group.entry(key).or_insert(chunk);
                }
            }
            None => self.push(before),
        }
    }

    /// Closes the group into one undo step. Returns false if none is open.
    pub(crate) fn end_group(&mut self) -> bool {
        let group = self.group.take();
        let was_open = group.is_some();
        if let Some(step) = group {
            self.push(step);
        }
        was_open
    }

    /// Closes the group and hands back what must be restored.
    pub(crate) fn take_group(&mut self) -> Option<Step> {
        self.group.take()
    }

    /// Adds a new step, which ends the possibility to redo.
    fn push(&mut self, step: Step) {
        if step.is_empty() {
            return;
        }
        self.redo.clear();
        self.push_undo(step);
    }

    pub(crate) fn pop_undo(&mut self) -> Option<Step> {
        self.undo.pop_back()
    }

    pub(crate) fn pop_redo(&mut self) -> Option<Step> {
        self.redo.pop()
    }

    /// Keeps the inverse of an undone step.
    pub(crate) fn push_redo(&mut self, step: Step) {
        self.redo.push(step);
        self.trim();
    }

    /// Keeps a new step or the inverse of a redone one.
    pub(crate) fn push_undo(&mut self, step: Step) {
        self.undo.push_back(step);
        self.trim();
    }

    /// Forgets the steps furthest from the present until the budget is met. A step larger than
    /// the budget leaves none on its side, because steps behind it cannot be applied without it.
    fn trim(&mut self) {
        let mut used: usize = self.undo.iter().chain(&self.redo).map(bytes).sum();
        while used > self.budget
            && let Some(oldest) = self.undo.pop_front()
        {
            used -= bytes(&oldest);
        }
        while used > self.budget && !self.redo.is_empty() {
            used -= bytes(&self.redo.remove(0));
        }
    }
}
