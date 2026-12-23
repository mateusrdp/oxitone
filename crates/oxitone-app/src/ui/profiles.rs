//! Choosing, creating, renaming, duplicating and deleting profiles. File
//! operations run on the saver's thread, after what it still has to write.

use oxitone_core::{PipelineKind, Profile};

use super::App;

impl App {
    pub(super) fn select_profile(&self, kind: PipelineKind, index: i32) {
        let name = {
            let model = self.model.borrow();
            let pipeline = model.pipeline(kind);
            match usize::try_from(index)
                .ok()
                .and_then(|i| pipeline.profiles.get(i))
            {
                Some(name) if *name != pipeline.profile_name => name.clone(),
                _ => return,
            }
        };
        self.switch_profile(kind, name);
    }

    /// Loads and activates a profile. The load goes through the saver, so
    /// changes to that profile still waiting to be written are on disk
    /// first.
    pub(super) fn switch_profile(&self, kind: PipelineKind, name: String) {
        let registry = self.registry.clone();
        let loaded = {
            let name = name.clone();
            self.saver
                .with_store(move |store| store.load(kind, &name, &registry))
        };
        match loaded {
            Ok(profile) => self.activate(kind, name, profile),
            Err(e) => {
                self.show_message(&format!("Cannot load the profile \"{name}\": {e}"));
                self.push_profiles_of(kind);
            }
        }
    }

    pub(super) fn activate(&self, kind: PipelineKind, name: String, profile: Profile) {
        {
            let mut model = self.model.borrow_mut();
            model.state.pipeline_mut(kind).active_profile = name.clone();
            let pipeline = model.pipeline_mut(kind);
            pipeline.profile_name = name;
            pipeline.profile = profile;
            pipeline.history.clear();
            pipeline.regroup();
            pipeline.select_first_enabled();
        }
        let profile = self.model.borrow().pipeline(kind).profile.clone();
        self.with_engine(|engine| engine.set_profile(kind, profile));
        self.save_state();
        self.push_profiles_of(kind);
        self.with_tab(kind, |window| {
            self.push_plugins(window);
            self.push_groups(window);
            self.push_history(window);
            self.refresh_plugin_state();
        });
    }

    /// Runs a file operation for the current tab's pipeline on the saver
    /// thread after pending writes, then re-reads its profile list. Returns
    /// whether it succeeded.
    pub(super) fn store_operation(
        &self,
        what: &str,
        op: impl FnOnce(
            &oxitone_core::ProfileStore,
            PipelineKind,
        ) -> Result<(), oxitone_core::StoreError>
        + Send
        + 'static,
    ) -> bool {
        let kind = self.tab();
        let (result, profiles) = self.saver.with_store(move |store| {
            let result = op(store, kind);
            (result, store.list(kind))
        });
        match profiles {
            Ok(profiles) => self.model.borrow_mut().pipeline_mut(kind).profiles = profiles,
            Err(e) => log::error!("cannot list profiles: {e}"),
        }
        match result {
            Ok(()) => true,
            Err(e) => {
                self.show_message(&format!("Cannot {what}: {e}"));
                self.push_profiles_of(kind);
                false
            }
        }
    }

    pub(super) fn create_profile(&self, name: &str) {
        let (name, profile) = (name.trim().to_owned(), Profile::flat());
        let created = {
            let (name, profile) = (name.clone(), profile.clone());
            self.store_operation("create the profile", move |store, kind| {
                store.create(kind, &name, &profile)
            })
        };
        if created {
            self.activate(self.tab(), name, profile);
        }
    }

    pub(super) fn rename_profile(&self, name: &str) {
        let (from, to) = (
            self.model.borrow().current().profile_name.clone(),
            name.trim().to_owned(),
        );
        if from == to {
            return;
        }
        let renamed = {
            let (from, to) = (from.clone(), to.clone());
            self.store_operation("rename the profile", move |store, kind| {
                store.rename(kind, &from, &to)
            })
        };
        if renamed {
            let kind = {
                let mut model = self.model.borrow_mut();
                let kind = model.tab;
                model.state.pipeline_mut(kind).active_profile = to.clone();
                model.current_mut().profile_name = to;
                kind
            };
            self.save_state();
            self.push_profiles_of(kind);
        }
    }

    pub(super) fn duplicate_profile(&self, name: &str) {
        let (from, to) = (
            self.model.borrow().current().profile_name.clone(),
            name.trim().to_owned(),
        );
        let duplicated = {
            let to = to.clone();
            self.store_operation("duplicate the profile", move |store, kind| {
                store.duplicate(kind, &from, &to)
            })
        };
        if duplicated {
            // The copy is identical to the profile in memory.
            let profile = self.model.borrow().current().profile.clone();
            self.activate(self.tab(), to, profile);
        }
    }

    pub(super) fn delete_profile(&self) {
        let (name, index) = {
            let model = self.model.borrow();
            let current = model.current();
            if current.profiles.len() < 2 {
                return;
            }
            let index = current
                .profiles
                .iter()
                .position(|p| *p == current.profile_name);
            (current.profile_name.clone(), index.unwrap_or(0))
        };
        let deleted = {
            let name = name.clone();
            self.store_operation("delete the profile", move |store, kind| {
                store.delete(kind, &name)
            })
        };
        if deleted {
            let kind = self.tab();
            let next = {
                let model = self.model.borrow();
                let profiles = &model.current().profiles;
                profiles
                    .get(index.min(profiles.len().saturating_sub(1)))
                    .cloned()
            };
            match next {
                Some(next) => self.switch_profile(kind, next),
                None => self.activate(kind, "Flat".to_owned(), Profile::flat()),
            }
        }
    }
}
