//! Profiles: every plugin's settings for one pipeline, per channel group.
//!
//! On disk a profile is one JSON object:
//!
//! ```json
//! { "version": 1, "grouping": "linked",
//!   "plugins": { "graphic_eq": { "settings_version": 1, "bypass": false,
//!                                "groups": { "all": { ... } } } },
//!   "order": ["parametric_eq", "graphic_eq"] }
//! ```
//!
//! `order` is optional: without it the plugins run in registry order. It is
//! a plain top-level field, so builds that predate it keep it verbatim.
//!
//! Each plugin owns its section under its stable id and decodes its own
//! group settings. Sections of plugins this build does not know, sections
//! that fail to decode (for example written by a newer version), and
//! unknown top-level fields are kept verbatim and written back unchanged.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::groups::{ChannelGroups, Grouping};
use crate::layout::ChannelLayout;
use crate::plugin::{Plugin, PluginSettings, Registry, SettingsError};
use crate::store::PipelineKind;

/// Schema version written by this build.
pub const PROFILE_VERSION: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    #[error("profile is not a JSON object")]
    NotAnObject,
    #[error("profile version {0} is newer than the supported version {PROFILE_VERSION}")]
    Newer(u64),
    #[error("malformed profile: {0}")]
    Malformed(String),
    #[error("unknown plugin {0}")]
    UnknownPlugin(String),
    #[error(transparent)]
    Settings(#[from] SettingsError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

/// Upgrades a profile written with schema `version` to [`PROFILE_VERSION`],
/// one version at a time. New schema versions add a step here.
pub fn migrate(version: u64, mut value: Value) -> Result<Value, ProfileError> {
    if version > u64::from(PROFILE_VERSION) {
        return Err(ProfileError::Newer(version));
    }
    for from in version..u64::from(PROFILE_VERSION) {
        value = match from {
            0 => migrate_v0(value)?,
            _ => unreachable!("every version below the current one has a step"),
        };
    }
    Ok(value)
}

/// v0, the unversioned pre-release format, held one linked settings object
/// per plugin: `{ "plugins": { "<id>": { ...settings } } }`.
fn migrate_v0(value: Value) -> Result<Value, ProfileError> {
    let Value::Object(mut root) = value else {
        return Err(ProfileError::NotAnObject);
    };
    let plugins = match root.remove("plugins") {
        Some(Value::Object(plugins)) => plugins,
        None => Map::new(),
        Some(_) => return Err(ProfileError::Malformed("plugins is not an object".into())),
    };
    let sections: Map<String, Value> = plugins
        .into_iter()
        .map(|(id, settings)| {
            let section = json!({
                "settings_version": 1,
                "bypass": false,
                "groups": { crate::groups::ALL: settings },
            });
            (id, section)
        })
        .collect();
    root.insert("version".into(), json!(1));
    root.insert("plugins".into(), Value::Object(sections));
    Ok(Value::Object(root))
}

/// One plugin's settings in a profile.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginSection {
    pub bypass: bool,
    /// Settings by group key. A group without an entry uses the broader
    /// groups it belongs to, and finally the plugin's defaults.
    pub groups: BTreeMap<String, Box<dyn PluginSettings>>,
    /// The plugin's settings version; settings are always held migrated.
    settings_version: u32,
}

#[derive(Debug, Clone, PartialEq)]
enum Section {
    Known(PluginSection),
    /// Written back verbatim.
    Preserved(Value),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Profile {
    grouping: Grouping,
    sections: BTreeMap<String, Section>,
    /// Plugin ids in the order the user arranged them, unknown ids
    /// included; `None` means registry order.
    order: Option<Vec<String>>,
    /// Unknown top-level fields.
    extra: Map<String, Value>,
}

impl Profile {
    /// A profile with every plugin at its defaults, linked.
    pub fn flat() -> Self {
        Profile::default()
    }

    pub fn grouping(&self) -> Grouping {
        self.grouping
    }

    /// Switches the grouping. Groups of `layout` that have no settings of
    /// their own start from the settings their channels used until now, so
    /// splitting never changes the sound by itself and each group then owns
    /// its settings. Settings of other groupings are kept.
    pub fn set_grouping(&mut self, grouping: Grouping, layout: &ChannelLayout) {
        if grouping == self.grouping {
            return;
        }
        let groups = ChannelGroups::new(grouping, layout);
        let old = self.grouping;
        for section in self.sections.values_mut() {
            let Section::Known(section) = section else {
                continue;
            };
            let seeds: Vec<(String, Box<dyn PluginSettings>)> = groups
                .keys
                .iter()
                .enumerate()
                .filter(|(_, key)| !section.groups.contains_key(*key))
                .filter_map(|(index, key)| {
                    let first = groups.channels(index).next()?;
                    let position = &layout.positions()[first];
                    let current = section.resolve(&old.fallback_keys(position))?;
                    Some((key.clone(), current.clone_box()))
                })
                .collect();
            section.groups.extend(seeds);
        }
        self.grouping = grouping;
    }

    /// Catalogue indices of the plugins pipeline `kind` runs, in chain
    /// order.
    ///
    /// Listed plugins come in the listed order. A plugin the list does not
    /// name (one added after the profile was arranged) goes right after the
    /// nearest plugin that precedes it in the pipeline's default order, or
    /// first, so new plugins land where the registry places them; the one
    /// given to [`Registry::place_last`] goes last. Listed ids the pipeline does not run are ignored here and kept in the profile.
    pub fn chain_order(&self, registry: &Registry, kind: PipelineKind) -> Vec<usize> {
        let defaults = registry.default_order(kind);
        let mut order: Vec<usize> = Vec::with_capacity(defaults.len());
        for index in self
            .order
            .iter()
            .flatten()
            .filter_map(|id| registry.index_of(id))
            .filter(|&index| defaults.contains(&index))
        {
            if !order.contains(&index) {
                order.push(index);
            }
        }
        for (rank, &index) in defaults.iter().enumerate() {
            if order.contains(&index) {
                continue;
            }
            if registry.last(kind) == Some(index) {
                order.push(index);
                continue;
            }
            let at = defaults[..rank]
                .iter()
                .rev()
                .find_map(|earlier| order.iter().position(|o| o == earlier))
                .map_or(0, |p| p + 1);
            order.insert(at, index);
        }
        order
    }

    /// Moves the plugin at position `from` of pipeline `kind`'s chain order
    /// to position `to`, shifting the plugins in between.
    pub fn move_plugin(&mut self, registry: &Registry, kind: PipelineKind, from: usize, to: usize) {
        let mut order = self.chain_order(registry, kind);
        if from >= order.len() || to >= order.len() || from == to {
            return;
        }
        let index = order.remove(from);
        order.insert(to, index);
        let defaults = registry.default_order(kind);
        // Ids this pipeline does not run (unknown, or another pipeline's)
        // stay in the list, after the ones it does.
        let others: Vec<String> = self
            .order
            .iter()
            .flatten()
            .filter(|id| registry.index_of(id).is_none_or(|i| !defaults.contains(&i)))
            .cloned()
            .collect();
        // The default order is stored as no order, so a profile moved back
        // compares equal to one never rearranged and keeps following the
        // registry.
        self.order = if others.is_empty() && order == defaults {
            None
        } else {
            let known = order
                .iter()
                .filter_map(|&i| registry.iter().nth(i))
                .map(|p| p.info().id.to_owned());
            Some(known.chain(others).collect())
        };
    }

    /// The section of a known plugin, if the profile has one.
    pub fn section(&self, plugin_id: &str) -> Option<&PluginSection> {
        match self.sections.get(plugin_id) {
            Some(Section::Known(section)) => Some(section),
            _ => None,
        }
    }

    /// Whether `plugin` is bypassed; without a section of its own, the
    /// plugin's default applies.
    pub fn is_bypassed(&self, plugin: &dyn Plugin) -> bool {
        let info = plugin.info();
        self.section(info.id)
            .map_or(info.bypassed_by_default, |s| s.bypass)
    }

    pub fn set_bypassed(
        &mut self,
        registry: &Registry,
        plugin_id: &str,
        bypass: bool,
    ) -> Result<(), ProfileError> {
        self.section_mut(registry, plugin_id)?.bypass = bypass;
        Ok(())
    }

    /// Settings owned by one group, without fallback.
    pub fn group_settings(&self, plugin_id: &str, group: &str) -> Option<&dyn PluginSettings> {
        self.section(plugin_id)?
            .groups
            .get(group)
            .map(|s| s.as_ref())
    }

    /// Typed access to one group's own settings.
    pub fn settings<S: 'static>(&self, plugin_id: &str, group: &str) -> Option<&S> {
        self.group_settings(plugin_id, group)?
            .as_any()
            .downcast_ref()
    }

    /// Replaces one group's settings. A section that was kept verbatim
    /// because it failed to decode is replaced by the new settings.
    pub fn set_group_settings(
        &mut self,
        registry: &Registry,
        plugin_id: &str,
        group: &str,
        settings: Box<dyn PluginSettings>,
    ) -> Result<(), ProfileError> {
        let plugin = registry
            .get(plugin_id)
            .ok_or_else(|| ProfileError::UnknownPlugin(plugin_id.into()))?;
        if !plugin.accepts(settings.as_ref()) {
            return Err(SettingsError::WrongType(plugin.info().id).into());
        }
        self.section_mut(registry, plugin_id)?
            .groups
            .insert(group.to_owned(), settings);
        Ok(())
    }

    fn section_mut(
        &mut self,
        registry: &Registry,
        plugin_id: &str,
    ) -> Result<&mut PluginSection, ProfileError> {
        let plugin = registry
            .get(plugin_id)
            .ok_or_else(|| ProfileError::UnknownPlugin(plugin_id.into()))?;
        let fresh = || Section::Known(PluginSection::new(plugin));
        let section = self
            .sections
            .entry(plugin_id.to_owned())
            .or_insert_with(fresh);
        if let Section::Preserved(_) = section {
            *section = fresh();
        }
        match section {
            Section::Known(section) => Ok(section),
            Section::Preserved(_) => unreachable!("replaced above"),
        }
    }

    /// The settings each group of `groups` uses for `plugin`, resolved
    /// through the group fallbacks; `None` means the plugin's defaults.
    pub fn resolve_groups(
        &self,
        plugin: &dyn Plugin,
        groups: &ChannelGroups,
        layout: &ChannelLayout,
    ) -> Vec<Option<&dyn PluginSettings>> {
        let section = self.section(plugin.info().id);
        (0..groups.keys.len())
            .map(|index| {
                let section = section?;
                let first = groups.channels(index).next()?;
                section.resolve(&self.grouping.fallback_keys(&layout.positions()[first]))
            })
            .collect()
    }

    /// Decodes a profile, migrating older schema versions.
    pub fn from_json(registry: &Registry, value: Value) -> Result<Profile, ProfileError> {
        let version = match value.get("version") {
            None => 0,
            Some(v) => v
                .as_u64()
                .ok_or_else(|| ProfileError::Malformed("version is not a number".into()))?,
        };
        let Value::Object(mut root) = migrate(version, value)? else {
            return Err(ProfileError::NotAnObject);
        };
        root.remove("version");
        let grouping = match root.remove("grouping") {
            Some(g) => serde_json::from_value(g)?,
            None => Grouping::default(),
        };
        let sections = match root.remove("plugins") {
            Some(Value::Object(plugins)) => plugins
                .into_iter()
                .map(|(id, raw)| {
                    let section = match registry.get(&id) {
                        Some(plugin) => match decode_section(plugin, &raw) {
                            Ok(section) => Section::Known(section),
                            Err(e) => {
                                log::warn!("keeping the {id} section unchanged: {e}");
                                Section::Preserved(raw)
                            }
                        },
                        None => Section::Preserved(raw),
                    };
                    (id, section)
                })
                .collect(),
            None => BTreeMap::new(),
            Some(_) => return Err(ProfileError::Malformed("plugins is not an object".into())),
        };
        let order = match root.remove("order") {
            Some(order) => Some(
                serde_json::from_value(order)
                    .map_err(|_| ProfileError::Malformed("order is not a list of ids".into()))?,
            ),
            None => None,
        };
        Ok(Profile {
            grouping,
            sections,
            order,
            extra: root,
        })
    }

    pub fn to_json(&self) -> Result<Value, ProfileError> {
        let mut plugins = Map::new();
        for (id, section) in &self.sections {
            let value = match section {
                Section::Preserved(raw) => raw.clone(),
                Section::Known(section) => {
                    let groups = section
                        .groups
                        .iter()
                        .map(|(key, s)| Ok((key.clone(), s.to_json()?)))
                        .collect::<Result<Map<_, _>, serde_json::Error>>()?;
                    json!({
                        "settings_version": section.settings_version,
                        "bypass": section.bypass,
                        "groups": groups,
                    })
                }
            };
            plugins.insert(id.clone(), value);
        }
        let mut root = self.extra.clone();
        root.insert("version".into(), json!(PROFILE_VERSION));
        root.insert("grouping".into(), serde_json::to_value(self.grouping)?);
        root.insert("plugins".into(), Value::Object(plugins));
        if let Some(order) = &self.order {
            root.insert("order".into(), json!(order));
        }
        Ok(Value::Object(root))
    }
}

impl PluginSection {
    fn new(plugin: &dyn Plugin) -> Self {
        PluginSection {
            bypass: plugin.info().bypassed_by_default,
            groups: BTreeMap::new(),
            settings_version: plugin.info().settings_version,
        }
    }

    /// The first of `keys` that has settings.
    fn resolve(&self, keys: &[std::borrow::Cow<'_, str>]) -> Option<&dyn PluginSettings> {
        keys.iter()
            .find_map(|key| self.groups.get(key.as_ref()))
            .map(|s| s.as_ref())
    }
}

fn decode_section(plugin: &dyn Plugin, raw: &Value) -> Result<PluginSection, ProfileError> {
    let malformed = |what: &str| ProfileError::Malformed(format!("{}: {what}", plugin.info().id));
    let version = raw
        .get("settings_version")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| malformed("missing settings_version"))?;
    let bypass = match raw.get("bypass") {
        None => plugin.info().bypassed_by_default,
        Some(b) => b
            .as_bool()
            .ok_or_else(|| malformed("bypass is not a boolean"))?,
    };
    let groups = match raw.get("groups") {
        None => BTreeMap::new(),
        Some(Value::Object(groups)) => groups
            .iter()
            .map(|(key, value)| Ok((key.clone(), plugin.decode_settings(version, value.clone())?)))
            .collect::<Result<_, ProfileError>>()?,
        Some(_) => return Err(malformed("groups is not an object")),
    };
    Ok(PluginSection {
        bypass,
        groups,
        settings_version: plugin.info().settings_version,
    })
}
