//! Profile and application-state files.
//!
//! Layout under the root (`$XDG_CONFIG_HOME/oxitone`):
//!
//! ```text
//! profiles/output/<name>.json
//! profiles/input/<name>.json
//! state.json
//! ```
//!
//! Every write is atomic: the content goes to a hidden temporary file in the
//! same directory, is synced, and then renamed over the target. Writes are
//! meant to come from one thread (see [`crate::saver::Saver`]), so the
//! temporary name is fixed per target.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::plugin::Registry;
use crate::presets::builtin_profiles;
use crate::profile::{Profile, ProfileError};

/// Profile names become file names; this leaves room for the `.json`
/// suffix and the temporary-file affixes within `NAME_MAX` (255 bytes).
const MAX_NAME_BYTES: usize = 200;

/// Schema version of `state.json`.
pub const STATE_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PipelineKind {
    Output,
    Input,
}

impl PipelineKind {
    pub const ALL: [PipelineKind; 2] = [PipelineKind::Output, PipelineKind::Input];

    /// Position in [`PipelineKind::ALL`], to index per-pipeline tables.
    pub fn index(self) -> usize {
        match self {
            PipelineKind::Output => 0,
            PipelineKind::Input => 1,
        }
    }

    fn dir_name(self) -> &'static str {
        match self {
            PipelineKind::Output => "output",
            PipelineKind::Input => "input",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{}: {source}", path.display())]
    Json {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("{}: {source}", path.display())]
    Profile { path: PathBuf, source: ProfileError },
    #[error("invalid profile name {0:?}")]
    InvalidName(String),
    #[error("profile {0:?} already exists")]
    Exists(String),
    #[error("profile {0:?} does not exist")]
    NotFound(String),
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> StoreError + '_ {
    move |source| StoreError::Io {
        path: path.to_owned(),
        source,
    }
}

/// Per-pipeline application state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PipelineState {
    #[serde(default = "enabled_default")]
    pub enabled: bool,
    #[serde(default = "active_profile_default")]
    pub active_profile: String,
    /// Target device's node name; `None` follows what `follow` says.
    #[serde(default)]
    pub device: Option<String>,
    /// The chosen device's card (`device.name`), to follow it through card
    /// profile changes, which rename its node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_card: Option<String>,
    /// The chosen device's description, shown while it is missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_description: Option<String>,
    /// What to follow while no device is chosen. A separate key, so that
    /// older versions still read `device`.
    #[serde(default)]
    pub follow: Follow,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// What a pipeline follows while no device is chosen in the app.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Follow {
    /// The device the session manager would make the default if OxiTone's
    /// node were not there: it tracks hotplug and the user's past choices.
    #[default]
    Active,
    /// The system default device, kept until the user picks another one.
    Default,
}

/// Which device a pipeline uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceSelection {
    Follow(Follow),
    /// A device chosen in the app. While it is missing, the pipeline
    /// follows its card's current device, or else the active device.
    Device(ChosenDevice),
}

/// A device chosen in the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenDevice {
    /// PipeWire node name.
    pub name: String,
    /// The card's `device.name`, if the device belongs to one.
    pub card: Option<String>,
    pub description: Option<String>,
}

impl ChosenDevice {
    /// A device known only by its node name.
    pub fn named(name: impl Into<String>) -> Self {
        ChosenDevice {
            name: name.into(),
            card: None,
            description: None,
        }
    }
}

impl Default for DeviceSelection {
    fn default() -> Self {
        DeviceSelection::Follow(Follow::default())
    }
}

impl PipelineState {
    pub fn selection(&self) -> DeviceSelection {
        match &self.device {
            Some(name) => DeviceSelection::Device(ChosenDevice {
                name: name.clone(),
                card: self.device_card.clone(),
                description: self.device_description.clone(),
            }),
            None => DeviceSelection::Follow(self.follow),
        }
    }

    pub fn set_selection(&mut self, selection: DeviceSelection) {
        match selection {
            DeviceSelection::Follow(follow) => {
                self.device = None;
                self.device_card = None;
                self.device_description = None;
                self.follow = follow;
            }
            DeviceSelection::Device(device) => {
                self.device = Some(device.name);
                self.device_card = device.card;
                self.device_description = device.description;
            }
        }
    }
}

fn enabled_default() -> bool {
    true
}

fn active_profile_default() -> String {
    "Flat".to_owned()
}

impl Default for PipelineState {
    fn default() -> Self {
        PipelineState {
            enabled: enabled_default(),
            active_profile: active_profile_default(),
            device: None,
            device_card: None,
            device_description: None,
            follow: Follow::default(),
            extra: Map::new(),
        }
    }
}

/// Contents of `state.json`. Unknown fields are kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppState {
    pub version: u32,
    #[serde(default)]
    pub output: PipelineState,
    #[serde(default = "input_default")]
    pub input: PipelineState,
    /// Main window geometry; `None` until the window was first closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowState>,
    #[serde(default)]
    pub color_scheme: ColorScheme,
    /// Every launch starts with only the tray icon, as with `--hidden`.
    #[serde(default)]
    pub start_hidden: bool,
    /// A system tray appeared during the last run.
    #[serde(default)]
    pub tray_seen: bool,
    /// The plugin list leaves out bypassed plugins (except the selected one).
    #[serde(default)]
    pub hide_bypassed: bool,
    #[serde(default)]
    pub visualizer: VisualizerState,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The UI's colour scheme.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorScheme {
    /// Follows the desktop's light or dark preference.
    #[default]
    System,
    Light,
    Dark,
}

/// Main window geometry in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
}

/// The live spectrum and waveform at the top of the window.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VisualizerState {
    pub shown: bool,
    /// In logical pixels.
    pub height: f32,
}

impl Default for VisualizerState {
    fn default() -> Self {
        VisualizerState {
            shown: true,
            height: 130.0,
        }
    }
}

/// Processing the microphone is opt-in.
fn input_default() -> PipelineState {
    PipelineState {
        enabled: false,
        ..PipelineState::default()
    }
}

impl Default for AppState {
    fn default() -> Self {
        AppState {
            version: STATE_VERSION,
            output: PipelineState::default(),
            input: input_default(),
            window: None,
            color_scheme: ColorScheme::default(),
            start_hidden: false,
            tray_seen: false,
            hide_bypassed: false,
            visualizer: VisualizerState::default(),
            extra: Map::new(),
        }
    }
}

impl AppState {
    pub fn pipeline(&self, kind: PipelineKind) -> &PipelineState {
        match kind {
            PipelineKind::Output => &self.output,
            PipelineKind::Input => &self.input,
        }
    }

    pub fn pipeline_mut(&mut self, kind: PipelineKind) -> &mut PipelineState {
        match kind {
            PipelineKind::Output => &mut self.output,
            PipelineKind::Input => &mut self.input,
        }
    }
}

/// Checks that a profile name is usable as a file name and unambiguous.
pub fn validate_name(name: &str) -> Result<(), StoreError> {
    let valid = !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && name.trim() == name
        && !name.starts_with('.')
        && !name.chars().any(|c| c == '/' || c.is_control());
    if valid {
        Ok(())
    } else {
        Err(StoreError::InvalidName(name.to_owned()))
    }
}

#[derive(Debug, Clone)]
pub struct ProfileStore {
    root: PathBuf,
}

impl ProfileStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        ProfileStore { root: root.into() }
    }

    pub fn profile_dir(&self, kind: PipelineKind) -> PathBuf {
        self.root.join("profiles").join(kind.dir_name())
    }

    pub fn state_path(&self) -> PathBuf {
        self.root.join("state.json")
    }

    fn profile_path(&self, kind: PipelineKind, name: &str) -> Result<PathBuf, StoreError> {
        validate_name(name)?;
        Ok(self.profile_dir(kind).join(format!("{name}.json")))
    }

    /// Profile names, sorted case-insensitively. A missing directory has
    /// no profiles.
    pub fn list(&self, kind: PipelineKind) -> Result<Vec<String>, StoreError> {
        let dir = self.profile_dir(kind);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io_error(&dir)(e)),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(io_error(&dir))?;
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str().and_then(|n| n.strip_suffix(".json")) else {
                continue;
            };
            if validate_name(name).is_ok() {
                names.push(name.to_owned());
            }
        }
        names.sort_by_cached_key(|n| (n.to_lowercase(), n.clone()));
        Ok(names)
    }

    pub fn exists(&self, kind: PipelineKind, name: &str) -> bool {
        self.profile_path(kind, name).is_ok_and(|p| p.is_file())
    }

    pub fn load(
        &self,
        kind: PipelineKind,
        name: &str,
        registry: &Registry,
    ) -> Result<Profile, StoreError> {
        let path = self.profile_path(kind, name)?;
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(StoreError::NotFound(name.to_owned()));
            }
            Err(e) => return Err(io_error(&path)(e)),
        };
        let value: Value = serde_json::from_slice(&bytes).map_err(|source| StoreError::Json {
            path: path.clone(),
            source,
        })?;
        Profile::from_json(registry, value).map_err(|source| StoreError::Profile { path, source })
    }

    /// Writes a profile, replacing any existing one of that name.
    pub fn save(
        &self,
        kind: PipelineKind,
        name: &str,
        profile: &Profile,
    ) -> Result<(), StoreError> {
        write_profile(&self.profile_path(kind, name)?, profile)
    }

    /// Writes a new profile; fails if the name is taken.
    pub fn create(
        &self,
        kind: PipelineKind,
        name: &str,
        profile: &Profile,
    ) -> Result<(), StoreError> {
        if self.exists(kind, name) {
            return Err(StoreError::Exists(name.to_owned()));
        }
        self.save(kind, name, profile)
    }

    /// Copies a profile file byte for byte, so sections this build cannot
    /// decode survive too.
    pub fn duplicate(&self, kind: PipelineKind, from: &str, to: &str) -> Result<(), StoreError> {
        let (source, target) = (self.profile_path(kind, from)?, self.profile_path(kind, to)?);
        if !source.is_file() {
            return Err(StoreError::NotFound(from.to_owned()));
        }
        if target.exists() {
            return Err(StoreError::Exists(to.to_owned()));
        }
        let bytes = fs::read(&source).map_err(io_error(&source))?;
        write_atomic(&target, &bytes).map_err(io_error(&target))
    }

    pub fn rename(&self, kind: PipelineKind, from: &str, to: &str) -> Result<(), StoreError> {
        let (source, target) = (self.profile_path(kind, from)?, self.profile_path(kind, to)?);
        if !source.is_file() {
            return Err(StoreError::NotFound(from.to_owned()));
        }
        if target.exists() {
            return Err(StoreError::Exists(to.to_owned()));
        }
        fs::rename(&source, &target).map_err(io_error(&target))?;
        sync_dir(&target).map_err(io_error(&target))
    }

    pub fn delete(&self, kind: PipelineKind, name: &str) -> Result<(), StoreError> {
        let path = self.profile_path(kind, name)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                Err(StoreError::NotFound(name.to_owned()))
            }
            Err(e) => Err(io_error(&path)(e)),
        }
    }

    /// Writes the built-in profiles the first time a pipeline's profile
    /// directory is created. Afterwards they are ordinary profiles, so a
    /// deleted built-in stays deleted. Returns whether anything was written.
    pub fn seed_builtin(
        &self,
        kind: PipelineKind,
        registry: &Registry,
    ) -> Result<bool, StoreError> {
        let dir = self.profile_dir(kind);
        if dir.exists() {
            return Ok(false);
        }
        // Written elsewhere and renamed as a whole: an interrupted first
        // start would otherwise leave the rest of them missing for good.
        let partial = dir.with_extension("new");
        if partial.exists() {
            fs::remove_dir_all(&partial).map_err(io_error(&partial))?;
        }
        fs::create_dir_all(&partial).map_err(io_error(&partial))?;
        for (name, profile) in builtin_profiles(registry, kind) {
            write_profile(&partial.join(format!("{name}.json")), &profile)?;
        }
        fs::rename(&partial, &dir).map_err(io_error(&dir))?;
        sync_dir(&dir).map_err(io_error(&dir))?;
        Ok(true)
    }

    /// Reads `state.json`; a missing file gives the defaults.
    pub fn load_state(&self) -> Result<AppState, StoreError> {
        let path = self.state_path();
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(AppState::default()),
            Err(e) => return Err(io_error(&path)(e)),
        };
        let state: AppState =
            serde_json::from_slice(&bytes).map_err(|source| StoreError::Json { path, source })?;
        if state.version > STATE_VERSION {
            log::warn!(
                "state.json has version {}, newer than {STATE_VERSION}; unknown fields are kept",
                state.version
            );
        }
        Ok(state)
    }

    pub fn save_state(&self, state: &AppState) -> Result<(), StoreError> {
        let path = self.state_path();
        let mut state = state.clone();
        state.version = state.version.max(STATE_VERSION);
        let value = serde_json::to_value(&state).map_err(|source| StoreError::Json {
            path: path.clone(),
            source,
        })?;
        write_json(&path, &value)
    }
}

fn write_profile(path: &Path, profile: &Profile) -> Result<(), StoreError> {
    let value = profile.to_json().map_err(|source| StoreError::Profile {
        path: path.to_owned(),
        source,
    })?;
    write_json(path, &value)
}

fn write_json(path: &Path, value: &Value) -> Result<(), StoreError> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|source| StoreError::Json {
        path: path.to_owned(),
        source,
    })?;
    bytes.push(b'\n');
    write_atomic(path, &bytes).map_err(io_error(path))
}

/// Replaces `path` with `bytes` atomically: readers and crashes see either
/// the old or the new content, never a partial file. A symbolic link stays
/// one: the file it points to is replaced.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let resolved = fs::canonicalize(path);
    let path = resolved.as_deref().unwrap_or(path);
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
    fs::create_dir_all(dir)?;
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(file_name);
    tmp_name.push(".tmp");
    let tmp = dir.join(tmp_name);

    let written = (|| {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        // The data must be on disk before the rename makes it visible.
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written?;
    sync_dir(path)
}

/// Makes a rename or creation in `path`'s directory durable.
fn sync_dir(path: &Path) -> io::Result<()> {
    match path.parent() {
        Some(dir) => File::open(dir)?.sync_all(),
        None => Ok(()),
    }
}
