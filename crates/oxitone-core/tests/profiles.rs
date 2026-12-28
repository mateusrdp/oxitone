//! Profile schema, persistence and debounced saving.

use std::path::Path;
use std::time::Duration;

use oxitone_core::groups::{ALL, ChannelGroups};
use oxitone_core::plugins::{
    Amount, AutoGain, AutoGainSettings, BassEnhancer, Compressor, CompressorSettings, Detector,
    GateSettings, GraphicEq, Limiter, LimiterSettings, Lookahead, NoiseGate, NoiseReduction,
    NoiseReductionSettings, ParametricEq, Speed, Target,
};
use oxitone_core::presets::{builtin_names, builtin_profiles};
use oxitone_core::store::validate_name;
use oxitone_core::{
    AppState, BiquadPlugin, ChannelLayout, ChosenDevice, ColorScheme, Debounce, DeviceSelection,
    Follow, Grouping, PipelineKind, Profile, ProfileError, ProfileStore, Registry, Saver,
    StoreError, VisualizerState,
};
use oxitone_dsp::bass::BassSettings;
use oxitone_dsp::{FilterKind, GraphicSettings, ParametricBand, ParametricSettings};
use serde_json::{Value, json};

const OUT: PipelineKind = PipelineKind::Output;
const GRAPHIC: &str = GraphicEq::INFO.id;
const PARAMETRIC: &str = ParametricEq::INFO.id;

fn fixture(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn sample_profile(registry: &Registry) -> Profile {
    let mut profile = Profile::flat();
    let mut graphic = GraphicSettings::default();
    graphic.gains_db[10] = 6.5;
    graphic.preamp_db = -6.5;
    profile
        .set_group_settings(registry, GRAPHIC, "front", Box::new(graphic))
        .unwrap();
    let parametric = ParametricSettings {
        bands: vec![
            ParametricBand::new(FilterKind::LowShelf, 105.0, 4.0, 0.7),
            ParametricBand::new(FilterKind::Notch, 3000.0, 0.0, 8.0),
        ],
        preamp_db: -4.0,
    };
    profile
        .set_group_settings(registry, PARAMETRIC, ALL, Box::new(parametric))
        .unwrap();
    profile.set_bypassed(registry, PARAMETRIC, true).unwrap();
    profile.set_grouping(Grouping::Roles, &ChannelLayout::parse("FL,FR"));
    profile
}

#[test]
fn profile_round_trips_through_json_and_disk() {
    let registry = Registry::builtin();
    let profile = sample_profile(&registry);

    let json = profile.to_json().unwrap();
    assert_eq!(json["version"], 1);
    assert_eq!(json["grouping"], "roles");
    assert_eq!(json["plugins"][PARAMETRIC]["bypass"], true);
    assert_eq!(Profile::from_json(&registry, json).unwrap(), profile);

    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path());
    store.save(OUT, "Mine", &profile).unwrap();
    assert_eq!(store.load(OUT, "Mine", &registry).unwrap(), profile);
}

#[test]
fn unknown_sections_and_fields_are_kept() {
    let registry = Registry::builtin();
    let original = fixture("profile_future.json");
    let profile = Profile::from_json(&registry, original.clone()).unwrap();

    // The newer graphic section is kept but not used; parametric decoded.
    assert!(profile.section(GRAPHIC).is_none());
    let front = profile
        .settings::<ParametricSettings>(PARAMETRIC, "front")
        .unwrap();
    assert_eq!(front.bands[0].gain_db, -4.0);

    let written = profile.to_json().unwrap();
    assert_eq!(written, original);
}

#[test]
fn editing_a_preserved_known_section_replaces_it() {
    let registry = Registry::builtin();
    let mut profile = Profile::from_json(&registry, fixture("profile_future.json")).unwrap();
    profile
        .set_group_settings(
            &registry,
            GRAPHIC,
            ALL,
            Box::new(GraphicSettings::default()),
        )
        .unwrap();
    let written = profile.to_json().unwrap();
    assert_eq!(written["plugins"][GRAPHIC]["settings_version"], 1);
    assert_eq!(written["plugins"]["convolver"]["settings_version"], 3);
}

#[test]
fn v0_profiles_are_migrated() {
    let registry = Registry::builtin();
    let profile = Profile::from_json(&registry, fixture("profile_v0.json")).unwrap();
    assert_eq!(profile.grouping(), Grouping::Linked);
    let graphic = profile.settings::<GraphicSettings>(GRAPHIC, ALL).unwrap();
    assert_eq!(graphic.gains_db[3], 3.0);
    assert_eq!(graphic.preamp_db, -3.0);
    let parametric = profile
        .settings::<ParametricSettings>(PARAMETRIC, ALL)
        .unwrap();
    assert_eq!(parametric.bands[0].kind, FilterKind::HighPass);
    assert!(!profile.is_bypassed(registry.get(GRAPHIC).unwrap()));
    assert!(!profile.is_bypassed(registry.get(PARAMETRIC).unwrap()));

    let json = profile.to_json().unwrap();
    assert_eq!(json["version"], 1);
    assert_eq!(json["plugins"][GRAPHIC]["settings_version"], 1);
}

#[test]
fn newer_profiles_and_bad_settings_are_rejected() {
    let registry = Registry::builtin();
    let err = Profile::from_json(&registry, json!({ "version": 2 })).unwrap_err();
    assert!(matches!(err, ProfileError::Newer(2)));
    assert!(Profile::from_json(&registry, json!([1, 2])).is_err());
    let mut profile = Profile::flat();
    let err = profile
        .set_group_settings(
            &registry,
            GRAPHIC,
            ALL,
            Box::new(ParametricSettings::default()),
        )
        .unwrap_err();
    assert!(matches!(err, ProfileError::Settings(_)));
    assert!(profile.set_bypassed(&registry, "nope", true).is_err());
}

#[test]
fn only_the_graphic_eq_runs_by_default() {
    let registry = Registry::builtin();
    let (graphic, parametric) = (
        registry.get(GRAPHIC).unwrap(),
        registry.get(PARAMETRIC).unwrap(),
    );
    let mut profile = Profile::flat();
    assert!(!profile.is_bypassed(graphic));
    assert!(profile.is_bypassed(parametric));

    // Editing the parametric EQ does not switch it on by itself.
    profile
        .set_group_settings(
            &registry,
            PARAMETRIC,
            ALL,
            Box::new(ParametricSettings::default()),
        )
        .unwrap();
    assert!(profile.is_bypassed(parametric));
    profile.set_bypassed(&registry, PARAMETRIC, false).unwrap();
    let reloaded = Profile::from_json(&registry, profile.to_json().unwrap()).unwrap();
    assert!(!reloaded.is_bypassed(parametric));

    // A section written without the field takes the plugin's default.
    let json = json!({ "version": 1, "plugins": {
        PARAMETRIC: { "settings_version": 1, "groups": {} } } });
    let profile = Profile::from_json(&registry, json).unwrap();
    assert!(profile.is_bypassed(parametric));
}

#[test]
fn splitting_seeds_groups_from_current_settings() {
    let registry = Registry::builtin();
    let layout = ChannelLayout::parse("FL,FR,FC,LFE,RL,RR,SL,SR");
    let mut linked = GraphicSettings::default();
    linked.gains_db[5] = 3.0;
    let mut profile = Profile::flat();
    profile
        .set_group_settings(&registry, GRAPHIC, ALL, Box::new(linked.clone()))
        .unwrap();

    profile.set_grouping(Grouping::Individual, &layout);
    for position in ["FL", "FR", "FC", "LFE", "RL", "RR", "SL", "SR"] {
        assert_eq!(
            profile.settings::<GraphicSettings>(GRAPHIC, position),
            Some(&linked)
        );
    }
    let mut fl = linked.clone();
    fl.gains_db[5] = -3.0;
    profile
        .set_group_settings(&registry, GRAPHIC, "FL", Box::new(fl.clone()))
        .unwrap();

    let groups = ChannelGroups::new(Grouping::Individual, &layout);
    let plugin = registry.get(GRAPHIC).unwrap();
    let resolved = profile.resolve_groups(plugin, &groups, &layout);
    assert!(resolved[0].unwrap().eq_dyn(&fl));
    assert!(resolved[1].unwrap().eq_dyn(&linked));
    // The parametric EQ has no section: every group uses its defaults.
    let plugin = registry.get(PARAMETRIC).unwrap();
    assert!(
        profile
            .resolve_groups(plugin, &groups, &layout)
            .iter()
            .all(Option::is_none)
    );

    // A layout with positions the profile has no groups for falls back.
    let aux = ChannelLayout::parse("AUX0,FL");
    let groups = ChannelGroups::new(Grouping::Individual, &aux);
    let resolved = profile.resolve_groups(registry.get(GRAPHIC).unwrap(), &groups, &aux);
    assert!(resolved[0].unwrap().eq_dyn(&linked));
    assert!(resolved[1].unwrap().eq_dyn(&fl));
}

#[test]
fn store_manages_profiles() {
    let registry = Registry::builtin();
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path());
    assert!(store.list(OUT).unwrap().is_empty());

    assert!(store.seed_builtin(OUT, &registry).unwrap());
    let mut builtins: Vec<_> = builtin_names(OUT).collect();
    builtins.sort();
    assert_eq!(store.list(OUT).unwrap(), builtins);
    assert!(store.list(PipelineKind::Input).unwrap().is_empty());

    // Deleted built-ins stay deleted.
    store.delete(OUT, "Game").unwrap();
    assert!(!store.seed_builtin(OUT, &registry).unwrap());
    assert!(!store.exists(OUT, "Game"));

    let profile = sample_profile(&registry);
    store.create(OUT, "alpha", &profile).unwrap();
    assert!(matches!(
        store.create(OUT, "alpha", &profile),
        Err(StoreError::Exists(_))
    ));
    store.duplicate(OUT, "alpha", "Alpha copy").unwrap();
    store.rename(OUT, "Alpha copy", "beta").unwrap();
    assert!(matches!(
        store.rename(OUT, "beta", "Music"),
        Err(StoreError::Exists(_))
    ));
    assert!(matches!(
        store.rename(OUT, "gone", "x"),
        Err(StoreError::NotFound(_))
    ));
    assert_eq!(store.load(OUT, "beta", &registry).unwrap(), profile);
    assert_eq!(
        store.list(OUT).unwrap(),
        ["alpha", "beta", "Flat", "Movie", "Music", "Voice"]
    );
    assert!(matches!(
        store.delete(OUT, "gone"),
        Err(StoreError::NotFound(_))
    ));

    // Atomic writes leave no temporary files behind.
    let leftovers = std::fs::read_dir(store.profile_dir(OUT))
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with('.')
        })
        .count();
    assert_eq!(leftovers, 0);
}

#[test]
fn duplicates_keep_undecodable_sections() {
    let registry = Registry::builtin();
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path());
    let path = store.profile_dir(OUT).join("future.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, fixture("profile_future.json").to_string()).unwrap();
    store.duplicate(OUT, "future", "copy").unwrap();
    let copy = store.load(OUT, "copy", &registry).unwrap();
    assert_eq!(copy.to_json().unwrap(), fixture("profile_future.json"));
}

#[test]
fn profile_names_must_be_safe_file_names() {
    for bad in [
        "",
        ".hidden",
        "a/b",
        " padded",
        "tab\there",
        "..",
        &"x".repeat(201),
    ] {
        assert!(validate_name(bad).is_err(), "{bad:?}");
    }
    for good in [
        "Music",
        "Late night (quiet)",
        "Kopfhörer",
        "x".repeat(200).as_str(),
    ] {
        assert!(validate_name(good).is_ok(), "{good:?}");
    }
}

#[test]
fn state_round_trips_and_keeps_unknown_fields() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path());
    let defaults = store.load_state().unwrap();
    assert_eq!(defaults, AppState::default());
    assert!(defaults.output.enabled && !defaults.input.enabled);

    std::fs::write(
        store.state_path(),
        r#"{ "version": 1, "theme": { "accent": 900 },
             "window": { "width": 900, "height": 600 },
             "output": { "active_profile": "Music", "device": "alsa_output.usb", "zoom": 2 } }"#,
    )
    .unwrap();
    let mut state = store.load_state().unwrap();
    assert_eq!(state.output.active_profile, "Music");
    assert_eq!(state.output.device.as_deref(), Some("alsa_output.usb"));
    assert_eq!(state.input.active_profile, "Flat");
    let window = state.window.unwrap();
    assert_eq!(
        (window.width, window.height, window.maximized),
        (900.0, 600.0, false)
    );
    assert_eq!(state.color_scheme, ColorScheme::System);
    assert!(!state.start_hidden);
    assert!(!state.hide_bypassed);
    assert!(!state.tray_seen);
    assert_eq!(state.visualizer, VisualizerState::default());
    state.pipeline_mut(PipelineKind::Input).enabled = true;
    state.color_scheme = ColorScheme::Dark;
    state.start_hidden = true;
    state.tray_seen = true;
    state.visualizer.shown = false;
    store.save_state(&state).unwrap();

    let raw: Value = serde_json::from_slice(&std::fs::read(store.state_path()).unwrap()).unwrap();
    assert_eq!(raw["color_scheme"], "dark");
    assert_eq!(raw["start_hidden"], true);
    assert_eq!(raw["tray_seen"], true);
    assert_eq!(raw["visualizer"]["shown"], false);
    assert_eq!(raw["theme"]["accent"], 900);
    assert_eq!(raw["window"]["width"], 900.0);
    assert_eq!(raw["output"]["zoom"], 2);
    assert_eq!(store.load_state().unwrap(), state);
}

#[test]
fn device_selection_defaults_to_the_active_device_and_keeps_old_files_readable() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path());
    // Written before `follow` existed: a null device follows the new default.
    std::fs::write(
        store.state_path(),
        r#"{ "version": 1, "output": { "device": null }, "input": { "device": "mic" } }"#,
    )
    .unwrap();
    let mut state = store.load_state().unwrap();
    assert_eq!(
        state.output.selection(),
        DeviceSelection::Follow(Follow::Active)
    );
    assert_eq!(
        state.input.selection(),
        DeviceSelection::Device(ChosenDevice::named("mic"))
    );

    state
        .output
        .set_selection(DeviceSelection::Follow(Follow::Default));
    state
        .input
        .set_selection(DeviceSelection::Device(ChosenDevice {
            name: "alsa_input.analog-stereo".into(),
            card: Some("alsa_card.pci".into()),
            description: Some("Built-in Audio Analog Stereo".into()),
        }));
    store.save_state(&state).unwrap();
    let raw: Value = serde_json::from_slice(&std::fs::read(store.state_path()).unwrap()).unwrap();
    assert_eq!(raw["output"]["follow"], "default");
    assert_eq!(raw["output"]["device"], Value::Null);
    assert_eq!(raw["input"]["device_card"], "alsa_card.pci");
    assert_eq!(store.load_state().unwrap(), state);
    state
        .input
        .set_selection(DeviceSelection::Follow(Follow::Active));
    assert_eq!(state.input.device_card, None);
    assert_eq!(state.input.device_description, None);
}

#[test]
fn saver_debounces_and_orders_file_operations() {
    let registry = Registry::builtin();
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path());
    let debounce = Debounce {
        quiet: Duration::from_millis(50),
        max_delay: Duration::from_secs(10),
    };
    let saver = Saver::spawn(store.clone(), debounce, |e| panic!("{e}"));

    let mut profile = sample_profile(&registry);
    for step in 0..20 {
        let mut graphic = GraphicSettings::default();
        graphic.gains_db[0] = f64::from(step);
        profile
            .set_group_settings(&registry, GRAPHIC, ALL, Box::new(graphic))
            .unwrap();
        saver.save_profile(OUT, "live", profile.clone());
    }
    // Nothing is written during the quiet period.
    assert!(!store.exists(OUT, "live"));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(store.load(OUT, "live", &registry).unwrap(), profile);

    // A pending save is written before a rename, so it cannot reappear
    // under the old name afterwards.
    saver.save_profile(OUT, "live", Profile::flat());
    saver
        .with_store(|s| s.rename(OUT, "live", "renamed"))
        .unwrap();
    assert!(!store.exists(OUT, "live"));
    assert_eq!(
        store.load(OUT, "renamed", &registry).unwrap(),
        Profile::flat()
    );

    // Dropping the saver writes what is pending.
    let mut state = AppState::default();
    state.output.active_profile = "renamed".into();
    saver.save_state(state.clone());
    drop(saver);
    assert_eq!(store.load_state().unwrap(), state);
}

/// A third plugin, to place one that a stored order does not name.
struct Extra;

impl BiquadPlugin for Extra {
    type Settings = ParametricSettings;
    type Designer = ();
    const INFO: oxitone_core::PluginInfo = oxitone_core::PluginInfo {
        id: "extra",
        name: "Extra",
        settings_version: 1,
        bypassed_by_default: true,
    };

    fn clamped(settings: Self::Settings) -> Self::Settings {
        settings
    }

    fn designer(_sample_rate: f64) {}

    fn stages(_designer: &(), _settings: &ParametricSettings) -> Vec<oxitone_dsp::Coefficients> {
        Vec::new()
    }
}

fn ids(registry: &Registry, profile: &Profile) -> Vec<&'static str> {
    profile
        .chain_order(registry, PipelineKind::Output)
        .into_iter()
        .map(|i| registry.iter().nth(i).unwrap().info().id)
        .collect()
}

/// The two EQs in both pipelines. The ordering tests do not depend on what
/// else ships.
fn eq_registry() -> Registry {
    let mut registry = Registry::new();
    registry.register(oxitone_core::Biquad::<GraphicEq>::new());
    registry.register(oxitone_core::Biquad::<ParametricEq>::new());
    for kind in PipelineKind::ALL {
        registry.place(kind, GRAPHIC);
        registry.place(kind, PARAMETRIC);
    }
    registry
}

#[test]
fn plugins_run_in_registry_order_until_moved() {
    let registry = eq_registry();
    let mut profile = Profile::flat();
    assert_eq!(ids(&registry, &profile), [GRAPHIC, PARAMETRIC]);
    assert!(profile.to_json().unwrap().get("order").is_none());

    profile.move_plugin(&registry, PipelineKind::Output, 1, 0);
    assert_eq!(ids(&registry, &profile), [PARAMETRIC, GRAPHIC]);
    let json = profile.to_json().unwrap();
    assert_eq!(json["order"], json!([PARAMETRIC, GRAPHIC]));
    let decoded = Profile::from_json(&registry, json).unwrap();
    assert_eq!(decoded, profile);

    // Moving back stores no order, so it equals a profile never moved.
    profile.move_plugin(&registry, PipelineKind::Output, 0, 1);
    assert_eq!(profile, Profile::flat());
    // Out-of-range moves change nothing.
    profile.move_plugin(&registry, PipelineKind::Output, 0, 5);
    assert_eq!(profile, Profile::flat());
}

#[test]
fn unlisted_plugins_follow_their_registry_neighbour_and_unknown_ids_are_kept() {
    let mut registry = eq_registry();
    registry.register(oxitone_core::Biquad::<Extra>::new());
    registry.place(PipelineKind::Output, "extra");
    let raw = json!({
        "version": 1,
        "plugins": {},
        "order": ["future_plugin", PARAMETRIC, GRAPHIC, PARAMETRIC],
    });
    let mut profile = Profile::from_json(&registry, raw).unwrap();
    // "extra" follows the parametric EQ, its registry predecessor; the
    // duplicate and the unknown id are ignored for processing.
    assert_eq!(ids(&registry, &profile), [PARAMETRIC, "extra", GRAPHIC]);

    profile.move_plugin(&registry, PipelineKind::Output, 2, 0);
    assert_eq!(ids(&registry, &profile), [GRAPHIC, PARAMETRIC, "extra"]);
    // The registry order again, but the unknown id still needs storing.
    assert_eq!(
        profile.to_json().unwrap()["order"],
        json!([GRAPHIC, PARAMETRIC, "extra", "future_plugin"])
    );

    let bad = json!({ "version": 1, "order": "graphic_eq" });
    assert!(matches!(
        Profile::from_json(&registry, bad),
        Err(ProfileError::Malformed(_))
    ));
}

#[test]
fn a_plugin_placed_last_follows_all_others_unless_a_profile_names_it() {
    let mut registry = eq_registry();
    registry.register(oxitone_core::Biquad::<Extra>::new());
    registry.place_last(PipelineKind::Output, "extra");
    assert_eq!(
        ids(&registry, &Profile::flat()),
        [GRAPHIC, PARAMETRIC, "extra"]
    );
    let ordered = |order| {
        let raw = json!({ "version": 1, "plugins": {}, "order": order });
        ids(&registry, &Profile::from_json(&registry, raw).unwrap())
    };
    assert_eq!(
        ordered(json!([PARAMETRIC, GRAPHIC])),
        [PARAMETRIC, GRAPHIC, "extra"]
    );
    assert_eq!(
        ordered(json!(["extra", PARAMETRIC, GRAPHIC])),
        ["extra", PARAMETRIC, GRAPHIC]
    );
}

#[test]
fn each_pipeline_orders_its_own_plugins_and_profiles_keep_the_rest() {
    let mut registry = Registry::new();
    registry.register(oxitone_core::Biquad::<GraphicEq>::new());
    registry.register(oxitone_core::Biquad::<ParametricEq>::new());
    registry.register(oxitone_core::Biquad::<Extra>::new());
    // The output has the EQs; the input has the parametric EQ and the extra
    // plugin, in the opposite order.
    registry.place(PipelineKind::Output, GRAPHIC);
    registry.place(PipelineKind::Output, PARAMETRIC);
    registry.place(PipelineKind::Input, "extra");
    registry.place(PipelineKind::Input, PARAMETRIC);
    let names = |profile: &Profile, kind| -> Vec<&'static str> {
        profile
            .chain_order(&registry, kind)
            .into_iter()
            .map(|i| registry.iter().nth(i).unwrap().info().id)
            .collect()
    };

    let mut profile = Profile::flat();
    assert_eq!(names(&profile, PipelineKind::Output), [GRAPHIC, PARAMETRIC]);
    assert_eq!(names(&profile, PipelineKind::Input), ["extra", PARAMETRIC]);

    // Moving on the input keeps the output's plugins in the stored list, so
    // the same file still orders the output after a round trip.
    profile.move_plugin(&registry, PipelineKind::Output, 1, 0);
    profile.move_plugin(&registry, PipelineKind::Input, 1, 0);
    assert_eq!(names(&profile, PipelineKind::Input), [PARAMETRIC, "extra"]);
    assert_eq!(names(&profile, PipelineKind::Output), [PARAMETRIC, GRAPHIC]);
    let json = profile.to_json().unwrap();
    assert_eq!(json["order"], json!([PARAMETRIC, "extra", GRAPHIC]));
    let decoded = Profile::from_json(&registry, json).unwrap();
    assert_eq!(decoded, profile);

    // Sections of plugins a pipeline does not run stay in the profile.
    let extra = registry.get("extra").unwrap();
    assert!(
        profile
            .set_group_settings(&registry, "extra", ALL, extra.default_settings())
            .is_ok()
    );
    let json = profile.to_json().unwrap();
    assert!(json["plugins"].get("extra").is_some());
    assert_eq!(names(&profile, PipelineKind::Output), [PARAMETRIC, GRAPHIC]);
}

#[test]
fn the_bass_enhancer_runs_on_the_output_only_and_input_profiles_keep_its_section() {
    let registry = Registry::builtin();
    let bass = BassEnhancer::INFO.id;
    let index = registry.index_of(bass).unwrap();
    assert!(registry.runs_in(PipelineKind::Output, index));
    assert!(!registry.runs_in(PipelineKind::Input, index));
    let profile = Profile::flat();
    let ids = |kind| -> Vec<&'static str> {
        profile
            .chain_order(&registry, kind)
            .into_iter()
            .map(|i| registry.iter().nth(i).unwrap().info().id)
            .collect()
    };
    let limiter = Limiter::INFO.id;
    assert_eq!(
        ids(PipelineKind::Output),
        [
            GRAPHIC,
            PARAMETRIC,
            bass,
            AutoGain::INFO.id,
            Compressor::INFO.id,
            limiter
        ]
    );
    assert_eq!(ids(PipelineKind::Input), INPUT_ORDER);

    // Off until a profile turns it on, so profiles from before sound the same.
    let plugin = registry.get(bass).unwrap();
    assert!(profile.is_bypassed(plugin));

    // A profile edited on the output keeps its section when it is used as
    // an input profile, and writes it back unchanged.
    let mut profile = Profile::flat();
    let settings = BassSettings {
        amount: 0.8,
        scope_hz: 150.0,
        ..BassSettings::default()
    };
    profile
        .set_group_settings(&registry, bass, ALL, Box::new(settings))
        .unwrap();
    profile.set_bypassed(&registry, bass, false).unwrap();
    let json = profile.to_json().unwrap();
    let back = Profile::from_json(&registry, json.clone()).unwrap();
    assert_eq!(back.to_json().unwrap(), json);
    assert_eq!(json["plugins"][bass]["bypass"], json!(false));
    assert_eq!(ids_in(&back, &registry, PipelineKind::Input), INPUT_ORDER);
}

#[test]
fn the_noise_gate_runs_on_the_input_first_and_output_profiles_keep_its_section() {
    let registry = Registry::builtin();
    let gate = NoiseGate::INFO.id;
    let index = registry.index_of(gate).unwrap();
    assert!(registry.runs_in(PipelineKind::Input, index));
    assert!(!registry.runs_in(PipelineKind::Output, index));
    let profile = Profile::flat();
    assert_eq!(
        ids_in(&profile, &registry, PipelineKind::Output)[..2],
        [GRAPHIC, PARAMETRIC]
    );
    assert!(!ids_in(&profile, &registry, PipelineKind::Output).contains(&gate));
    assert!(profile.is_bypassed(registry.get(gate).unwrap()));

    // A profile edited on the input keeps its section when it is used as an
    // output profile, and writes it back unchanged.
    let mut profile = Profile::flat();
    let settings = GateSettings {
        threshold_db: -35.0,
        hold_ms: 300.0,
        ..GateSettings::default()
    };
    profile
        .set_group_settings(&registry, gate, ALL, Box::new(settings))
        .unwrap();
    profile.set_bypassed(&registry, gate, false).unwrap();
    let json = profile.to_json().unwrap();
    let back = Profile::from_json(&registry, json.clone()).unwrap();
    assert_eq!(back.to_json().unwrap(), json);
    assert_eq!(json["plugins"][gate]["bypass"], json!(false));
    assert!(!ids_in(&back, &registry, PipelineKind::Output).contains(&gate));
}

/// The input pipeline's default order.
const INPUT_ORDER: [&str; 7] = [
    "noise_reduction",
    "noise_gate",
    GRAPHIC,
    PARAMETRIC,
    "auto_gain",
    "compressor",
    "limiter",
];

fn ids_in(profile: &Profile, registry: &Registry, kind: PipelineKind) -> Vec<&'static str> {
    profile
        .chain_order(registry, kind)
        .into_iter()
        .map(|i| registry.iter().nth(i).unwrap().info().id)
        .collect()
}

#[test]
fn out_of_range_bass_settings_are_held_to_their_ranges_on_load() {
    let registry = Registry::builtin();
    let plugin = registry.get(BassEnhancer::INFO.id).unwrap();
    let decoded = plugin
        .decode_settings(1, json!({"amount": 7.0, "scope_hz": 5.0, "drive_db": 90.0}))
        .unwrap();
    let s = decoded.as_any().downcast_ref::<BassSettings>().unwrap();
    assert_eq!((s.amount, s.scope_hz, s.drive_db), (1.0, 50.0, 12.0));
    // Missing fields take their defaults.
    assert_eq!(s.harmonics, BassSettings::default().harmonics);
}

#[test]
fn the_limiter_runs_last_and_its_section_round_trips() {
    let registry = Registry::builtin();
    let limiter = Limiter::INFO.id;
    let index = registry.index_of(limiter).unwrap();
    assert!(registry.runs_in(PipelineKind::Output, index));
    assert!(registry.runs_in(PipelineKind::Input, index));

    let mut profile = Profile::flat();
    assert_eq!(
        ids_in(&profile, &registry, PipelineKind::Output).last(),
        Some(&limiter)
    );
    assert!(profile.is_bypassed(registry.get(limiter).unwrap()));
    let settings = LimiterSettings {
        ceiling_db: -3.0,
        lookahead: Lookahead::Ms5,
        ..LimiterSettings::default()
    };
    profile
        .set_group_settings(&registry, limiter, ALL, Box::new(settings))
        .unwrap();
    profile.set_bypassed(&registry, limiter, false).unwrap();
    let json = profile.to_json().unwrap();
    let back = Profile::from_json(&registry, json.clone()).unwrap();
    assert_eq!(back.to_json().unwrap(), json);
    assert_eq!(json["plugins"][limiter]["groups"][ALL]["lookahead"], "5ms");
}

#[test]
fn auto_gain_runs_before_the_compressor_and_its_section_round_trips() {
    let registry = Registry::builtin();
    let auto_gain = AutoGain::INFO.id;
    let index = registry.index_of(auto_gain).unwrap();
    assert!(registry.runs_in(PipelineKind::Output, index));
    assert!(registry.runs_in(PipelineKind::Input, index));

    let mut profile = Profile::flat();
    let ids = ids_in(&profile, &registry, PipelineKind::Output);
    assert_eq!(
        ids[ids.len() - 3..],
        [auto_gain, Compressor::INFO.id, Limiter::INFO.id]
    );
    assert!(profile.is_bypassed(registry.get(auto_gain).unwrap()));
    let settings = AutoGainSettings {
        target: Target::Loud,
        max_boost_db: 20.0,
        speed: Speed::Slow,
    };
    profile
        .set_group_settings(&registry, auto_gain, ALL, Box::new(settings))
        .unwrap();
    profile.set_bypassed(&registry, auto_gain, false).unwrap();
    let json = profile.to_json().unwrap();
    let back = Profile::from_json(&registry, json.clone()).unwrap();
    assert_eq!(back.to_json().unwrap(), json);
    let section = &json["plugins"][auto_gain]["groups"][ALL];
    assert_eq!(
        (&section["target"], &section["speed"]),
        (&json!("loud"), &json!("slow"))
    );
}

#[test]
fn only_movie_and_microphone_built_ins_run_auto_gain() {
    let registry = Registry::builtin();
    let plugin = registry.get(AutoGain::INFO.id).unwrap();
    for kind in PipelineKind::ALL {
        for (name, profile) in builtin_profiles(&registry, kind) {
            let on = match kind {
                PipelineKind::Output => name == "Movie",
                PipelineKind::Input => name == "Microphone",
            };
            assert_eq!(!profile.is_bypassed(plugin), on, "{name} on {kind:?}");
        }
    }
}

#[test]
fn the_compressor_section_round_trips() {
    let registry = Registry::builtin();
    let compressor = Compressor::INFO.id;
    let index = registry.index_of(compressor).unwrap();
    assert!(registry.runs_in(PipelineKind::Output, index));
    assert!(registry.runs_in(PipelineKind::Input, index));

    let mut profile = Profile::flat();
    assert!(profile.is_bypassed(registry.get(compressor).unwrap()));
    let settings = CompressorSettings {
        ratio: 6.0,
        detector: Detector::Peak,
        ..CompressorSettings::default()
    };
    profile
        .set_group_settings(&registry, compressor, ALL, Box::new(settings))
        .unwrap();
    profile.set_bypassed(&registry, compressor, false).unwrap();
    let json = profile.to_json().unwrap();
    let back = Profile::from_json(&registry, json.clone()).unwrap();
    assert_eq!(back.to_json().unwrap(), json);
    assert_eq!(
        json["plugins"][compressor]["groups"][ALL]["detector"],
        "peak"
    );
}

#[test]
fn built_ins_that_compress_do_so_at_medium() {
    let registry = Registry::builtin();
    let plugin = registry.get(Compressor::INFO.id).unwrap();
    for kind in PipelineKind::ALL {
        for (name, profile) in builtin_profiles(&registry, kind) {
            let on = match kind {
                PipelineKind::Output => name == "Movie" || name == "Voice",
                PipelineKind::Input => name == "Microphone",
            };
            assert_eq!(!profile.is_bypassed(plugin), on, "{name} on {kind:?}");
            let settings = profile
                .settings::<CompressorSettings>(Compressor::INFO.id, ALL)
                .copied()
                .unwrap_or_default();
            assert_eq!(Amount::of(&settings), Some(Amount::Medium));
        }
    }
}

#[test]
fn noise_reduction_runs_on_the_input_first_and_output_profiles_keep_its_section() {
    let registry = Registry::builtin();
    let id = NoiseReduction::INFO.id;
    let index = registry.index_of(id).unwrap();
    assert_eq!(
        registry.default_order(PipelineKind::Input).first(),
        Some(&index)
    );
    assert!(!registry.runs_in(PipelineKind::Output, index));
    let mut profile = Profile::default();
    assert!(profile.is_bypassed(registry.get(id).unwrap()));

    let settings = NoiseReductionSettings { strength: 0.5 };
    profile
        .set_group_settings(&registry, id, ALL, Box::new(settings))
        .unwrap();
    profile.set_bypassed(&registry, id, false).unwrap();
    let back = Profile::from_json(&registry, profile.to_json().unwrap()).unwrap();
    assert_eq!(
        back.to_json().unwrap()["plugins"][id]["groups"][ALL]["strength"],
        0.5
    );
    assert!(!ids_in(&back, &registry, PipelineKind::Output).contains(&id));
}

#[test]
fn the_input_pipeline_starts_the_dynamics_from_voice_settings() {
    let registry = Registry::builtin();
    let defaults = |kind, id| registry.default_settings(kind, registry.get(id).unwrap());
    let auto_gain = |kind| {
        let settings = defaults(kind, AutoGain::INFO.id);
        *settings
            .as_any()
            .downcast_ref::<AutoGainSettings>()
            .unwrap()
    };
    let voice = auto_gain(PipelineKind::Input);
    assert_eq!(
        (voice.target.lufs(), voice.speed, voice.max_boost_db),
        (-20.0, Speed::Fast, 24.0)
    );
    assert_eq!(auto_gain(PipelineKind::Output), AutoGainSettings::default());

    let compressor = |kind| {
        let settings = defaults(kind, Compressor::INFO.id);
        *settings
            .as_any()
            .downcast_ref::<CompressorSettings>()
            .unwrap()
    };
    let voice = compressor(PipelineKind::Input);
    assert_eq!(
        (Amount::of(&voice), voice.sidechain_hz),
        (Some(Amount::Medium), 100.0)
    );
    assert_eq!(
        compressor(PipelineKind::Output),
        CompressorSettings::default()
    );

    let limiter = defaults(PipelineKind::Input, Limiter::INFO.id);
    let limiter = limiter.as_any().downcast_ref::<LimiterSettings>().unwrap();
    assert_eq!(
        (limiter.ceiling_db, limiter.lookahead),
        (-1.0, Lookahead::Ms2)
    );
}

#[test]
fn out_of_range_equalizer_settings_are_held_to_their_ranges_on_load() {
    let registry = Registry::builtin();
    let load = |id: &str, value: Value| {
        let plugin = registry.get(id).unwrap();
        plugin.decode_settings(1, value).unwrap()
    };
    let band = json!({"kind": "bell", "freq": 0.0, "gain_db": 5000.0, "q": 0.0,
        "enabled": true, "solo": false});
    let parametric = load(PARAMETRIC, json!({"preamp_db": 5000.0, "bands": [band]}));
    let s: &ParametricSettings = parametric.as_any().downcast_ref().unwrap();
    assert_eq!(s.preamp_db, 24.0);
    let b = &s.bands[0];
    assert_eq!((b.freq, b.gain_db, b.q), (10.0, 24.0, 0.1));

    let graphic = load(GRAPHIC, json!({"preamp_db": -5000.0, "range_db": 5000.0}));
    let s: &GraphicSettings = graphic.as_any().downcast_ref().unwrap();
    assert_eq!((s.preamp_db, s.range_db), (-24.0, 24.0));
}

#[test]
fn an_interrupted_first_start_is_made_up_for() {
    let registry = Registry::builtin();
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path());
    let partial = store.profile_dir(OUT).with_extension("new");
    std::fs::create_dir_all(&partial).unwrap();
    std::fs::write(partial.join("Flat.json"), "{").unwrap();
    assert!(store.seed_builtin(OUT, &registry).unwrap());
    assert!(!partial.exists());
    for name in builtin_names(OUT) {
        store.load(OUT, name, &registry).unwrap();
    }
}

#[test]
fn a_linked_file_is_written_through_its_link() {
    let dir = tempfile::tempdir().unwrap();
    let (real, link) = (dir.path().join("real.json"), dir.path().join("link.json"));
    std::fs::write(&real, "old").unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    oxitone_core::store::write_atomic(&link, b"new").unwrap();
    assert!(link.is_symlink());
    assert_eq!(std::fs::read(&real).unwrap(), b"new");
}
