//! Shows the state in the window: one function for each part, called when that
//! part changed.

use oxitone_core::groups::ALL;
use oxitone_core::{DeviceSelection, PipelineKind};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::curves::CurveSet;
use super::state::PipelineModel;
use super::{App, Curves, FOLLOW_ENTRIES, GROUPINGS, Host, Live, MainWindow, PluginItem, TABS};

impl App {
    /// Shows the current tab's pipeline in every host control and view.
    pub(super) fn push_all(&self, window: &MainWindow) {
        let tab = self.tab();
        let index = TABS.iter().position(|&k| k == tab).unwrap_or(0);
        window.global::<Host>().set_tab(index as i32);
        self.push_pipeline(window);
        self.push_devices(window);
        self.push_profiles(window);
        self.push_plugins(window);
        self.push_groups(window);
        self.push_settings(window);
        self.push_history(window);
        self.refresh_plugin_state();
    }

    pub(super) fn push_pipeline(&self, window: &MainWindow) {
        let model = self.model.borrow();
        let host = window.global::<Host>();
        host.set_enabled(model.state.pipeline(model.tab).enabled);
        host.set_device_status(model.current().status().into());
        window
            .global::<Live>()
            .set_streaming(model.current().streaming);
    }

    pub(super) fn push_history(&self, window: &MainWindow) {
        let model = self.model.borrow();
        let history = &model.current().history;
        let host = window.global::<Host>();
        host.set_can_undo(history.can_undo());
        host.set_can_redo(history.can_redo());
    }

    pub(super) fn push_devices(&self, window: &MainWindow) {
        let model = self.model.borrow();
        let current = model.current();
        let mut entries: Vec<SharedString> = FOLLOW_ENTRIES
            .iter()
            .map(|(label, _)| SharedString::from(*label))
            .collect();
        entries.extend(
            current
                .devices
                .iter()
                .map(|d| SharedString::from(d.description.as_str())),
        );
        let index = match model.state.pipeline(model.tab).selection() {
            DeviceSelection::Follow(follow) => FOLLOW_ENTRIES
                .iter()
                .position(|(_, f)| *f == follow)
                .unwrap_or_default(),
            DeviceSelection::Device(chosen) => {
                match current.devices.iter().position(|d| d.name == chosen.name) {
                    Some(i) => FOLLOW_ENTRIES.len() + i,
                    None => {
                        let label = chosen.description.as_deref().unwrap_or(&chosen.name);
                        entries.push(format!("{label} (not connected)").into());
                        entries.len() - 1
                    }
                }
            }
        };
        let host = window.global::<Host>();
        host.set_devices(string_model(entries));
        host.set_device_index(index as i32);
    }

    pub(super) fn push_profiles(&self, window: &MainWindow) {
        let model = self.model.borrow();
        let current = model.current();
        let index = current
            .profiles
            .iter()
            .position(|p| *p == current.profile_name);
        let host = window.global::<Host>();
        host.set_profiles(string_model(
            current.profiles.iter().map(|p| p.as_str().into()).collect(),
        ));
        host.set_profile_index(index.map_or(-1, |i| i as i32));
    }

    /// Shows pipeline `kind`'s profiles in the window (if it is the current
    /// tab) and in the tray.
    pub(super) fn push_profiles_of(&self, kind: PipelineKind) {
        self.with_tab(kind, |window| self.push_profiles(window));
        self.push_tray_profiles(kind);
    }

    pub(super) fn push_plugins(&self, window: &MainWindow) {
        let rows = self.rows();
        let model = self.model.borrow();
        let current = model.current();
        let items: Vec<PluginItem> = rows
            .iter()
            .filter_map(|&index| Some((self.plugin(index)?, self.views.get(index)?)))
            .map(|(plugin, view)| PluginItem {
                id: plugin.info().id.into(),
                name: plugin.info().name.into(),
                bypassed: current.profile.is_bypassed(plugin),
                has_view: view.is_some(),
            })
            .collect();
        let selected = rows
            .iter()
            .position(|&i| current.selected_plugin == Some(i));
        let host = window.global::<Host>();
        host.set_plugins(ModelRc::new(VecModel::from(items)));
        host.set_hide_bypassed(model.state.hide_bypassed);
        host.set_selected_plugin(selected.map_or(-1, |row| row as i32));
    }

    pub(super) fn push_groups(&self, window: &MainWindow) {
        let model = self.model.borrow();
        let current = model.current();
        let host = window.global::<Host>();
        let grouping = GROUPINGS
            .iter()
            .position(|&g| g == current.profile.grouping())
            .unwrap_or(0);
        host.set_grouping_index(grouping as i32);
        host.set_layout_known(!current.layout.is_empty());
        host.set_groups(string_model(
            current
                .groups
                .keys
                .iter()
                .map(|k| group_label(k).into())
                .collect(),
        ));
        host.set_group_index(current.group as i32);
    }

    /// Re-evaluates every curve of the current tab's edited group at its
    /// pipeline's rate, redraws, and shows the selected plugin's settings.
    pub(super) fn refresh_plugin_state(&self) {
        {
            let model = self.model.borrow();
            let current = model.current();
            let mut curves = self.curves.borrow_mut();
            if curves.rate() != current.rate {
                curves.set_rate(&self.registry, current.rate);
            }
            self.update_curves(&mut curves, current);
        }
        self.render_curves();
        let selected = self.model.borrow().current().selected_plugin;
        if let Some(selected) = selected {
            self.show_plugin(selected);
        }
    }

    pub(super) fn show_plugin(&self, index: usize) {
        let (Some(plugin), Some(Some(view))) = (self.plugin(index), self.views.get(index)) else {
            return;
        };
        let settings = self.model.borrow().current().shown(plugin);
        self.with_window(|window| view.show(window, settings.as_ref()));
    }

    pub(super) fn render_curves(&self) {
        let (selected, bypassed) = {
            let model = self.model.borrow();
            let current = model.current();
            // Plugins the pipeline does not run take no part in the curve.
            let bypassed: Vec<bool> = self
                .registry
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    current.profile.is_bypassed(p) || !self.registry.runs_in(model.tab, i)
                })
                .collect();
            (current.selected_plugin, bypassed)
        };
        let image = self.curves.borrow_mut().render(selected, &bypassed);
        if let Some(image) = image {
            self.with_window(|window| window.global::<Curves>().set_image(image));
        }
    }

    pub(super) fn resize_curves(&self, width: f32, height: f32) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let scale = window.window().scale_factor();
        let (width, height) = (
            width.round().max(0.0) as u32,
            height.round().max(0.0) as u32,
        );
        let mut curves = self.curves.borrow_mut();
        if curves.set_size(width, height, scale) {
            self.update_curves(&mut curves, self.model.borrow().current());
            drop(curves);
            self.render_curves();
        }
    }

    /// Re-evaluates every plugin's curve for `pipeline`'s edited group.
    pub(super) fn update_curves(&self, curves: &mut CurveSet, pipeline: &PipelineModel) {
        for (index, plugin) in self.registry.iter().enumerate() {
            curves.update(index, pipeline.shown(plugin).as_ref());
        }
    }
}

pub(super) fn string_model(items: Vec<SharedString>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(items))
}

fn group_label(key: &str) -> &str {
    match key {
        ALL => "All channels",
        "front" => "Front",
        "center" => "Center",
        "lfe" => "LFE",
        "surround" => "Surround",
        "rear" => "Rear",
        "other" => "Other",
        position => position,
    }
}
