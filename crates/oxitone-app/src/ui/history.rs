//! Undo and redo of one pipeline's profile.
//!
//! Each step is a snapshot of the whole profile: profiles are a few
//! kilobytes, and a snapshot restores any kind of change (plugin settings,
//! bypass, channel grouping) without per-edit inverse operations.

use std::collections::VecDeque;

use oxitone_core::Profile;

use super::Target;

/// Steps kept per pipeline.
const LIMIT: usize = 200;

/// A continuously adjusted control of a plugin, such as one band's Q.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Control {
    pub name: &'static str,
    pub item: i32,
}

impl Control {
    pub const fn new(name: &'static str, item: i32) -> Self {
        Control { name, item }
    }
}

/// The control an edit adjusts, in a plugin, pipeline and channel group.
#[derive(Debug, Clone, PartialEq)]
pub struct EditKey {
    pub plugin: usize,
    pub target: Target,
    pub control: Control,
}

#[derive(Default)]
pub struct History {
    undo: VecDeque<Profile>,
    redo: Vec<Profile>,
    /// The control adjusted by the newest step. Further adjustments of it
    /// extend that step: a drag, scroll or pinch arrives as many edits but
    /// is undone as one.
    open: Option<EditKey>,
}

impl History {
    /// Whether an edit with `key` extends the newest step: edits with a key
    /// do while they adjust the same control.
    pub fn extends(&self, key: Option<&EditKey>) -> bool {
        key.is_some() && key == self.open.as_ref()
    }

    /// Adds a step that restores `before`, the profile as it was before an
    /// edit with `key`.
    pub fn push(&mut self, before: Profile, key: Option<EditKey>) {
        if self.undo.len() == LIMIT {
            self.undo.pop_front();
        }
        self.undo.push_back(before);
        self.redo.clear();
        self.open = key;
    }

    /// Ends the open step, so the next adjustment starts a new one, e.g.
    /// when a new drag begins on the control adjusted last.
    pub fn checkpoint(&mut self) {
        self.open = None;
    }

    /// The profile to restore, given the current one, or `None`.
    pub fn undo(&mut self, current: &Profile) -> Option<Profile> {
        let previous = self.undo.pop_back()?;
        self.redo.push(current.clone());
        self.open = None;
        Some(previous)
    }

    pub fn redo(&mut self, current: &Profile) -> Option<Profile> {
        let next = self.redo.pop()?;
        self.undo.push_back(current.clone());
        self.open = None;
        Some(next)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Forgets every step, when another profile becomes active.
    pub fn clear(&mut self) {
        *self = History::default();
    }
}

#[cfg(test)]
mod tests {
    use oxitone_core::groups::ALL;
    use oxitone_core::{Grouping, PipelineKind};

    use super::*;

    /// Two distinguishable profiles.
    fn profile(individual: bool) -> Profile {
        let mut p = Profile::flat();
        if individual {
            p.set_grouping(Grouping::Individual, &Default::default());
        }
        p
    }

    fn key(control: Control) -> Option<EditKey> {
        Some(EditKey {
            plugin: 0,
            target: Target {
                kind: PipelineKind::Output,
                group: ALL.to_owned(),
            },
            control,
        })
    }

    #[test]
    fn adjustments_of_one_control_are_one_step() {
        let (a, b) = (profile(false), profile(true));
        let mut h = History::default();
        h.push(a.clone(), key(Control::new("q", 0)));
        assert!(h.extends(key(Control::new("q", 0)).as_ref()));
        assert_eq!(h.undo(&b), Some(a.clone()));
        assert!(!h.can_undo());
        assert_eq!(h.redo(&a), Some(b));
    }

    #[test]
    fn another_control_or_a_checkpoint_starts_a_step() {
        let p = profile(false);
        let mut h = History::default();
        h.push(p.clone(), key(Control::new("q", 0)));
        assert!(!h.extends(key(Control::new("q", 1)).as_ref()));
        h.push(p.clone(), key(Control::new("q", 1)));
        h.checkpoint();
        assert!(!h.extends(key(Control::new("q", 1)).as_ref()));
        h.push(p, None);
        assert!(!h.extends(None));
    }

    #[test]
    fn an_edit_clears_redo() {
        let p = profile(false);
        let mut h = History::default();
        h.push(p.clone(), None);
        h.undo(&p);
        assert!(h.can_redo());
        h.push(p, None);
        assert!(!h.can_redo());
    }
}
