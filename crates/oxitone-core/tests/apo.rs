//! Equalizer APO / AutoEQ import and export against fixtures.

use std::f64::consts::{FRAC_1_SQRT_2, SQRT_2};
use std::path::Path;

use oxitone_core::apo::{self, ImportError};
use oxitone_dsp::{FilterKind, ParametricBand, ParametricSettings};

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

fn assert_band(band: &ParametricBand, kind: FilterKind, freq: f64, gain_db: f64, q: f64) {
    let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
    assert_eq!(band.kind, kind, "{band:?}");
    assert!(close(band.freq, freq), "freq {band:?}");
    assert!(close(band.gain_db, gain_db), "gain {band:?}");
    assert!(close(band.q, q), "q {band:?}");
}

#[test]
fn autoeq_file_imports_exactly() {
    let import = apo::import(&fixture("autoeq_parametric.txt")).unwrap();
    assert!(import.warnings.is_empty(), "{:?}", import.warnings);
    let s = &import.settings;
    assert_eq!(s.preamp_db, -6.4);
    assert_eq!(s.bands.len(), 10);
    assert_band(&s.bands[0], FilterKind::LowShelf, 105.0, 6.0, 0.70);
    assert_band(&s.bands[4], FilterKind::Bell, 5236.0, 4.9, 3.80);
    assert_band(&s.bands[9], FilterKind::HighShelf, 10000.0, -0.9, 0.70);
    assert!(s.bands.iter().all(|b| b.enabled && !b.solo));
}

#[test]
fn edge_cases_follow_the_documented_rules() {
    let import = apo::import(&fixture("apo_edge_cases.txt")).unwrap();
    let s = &import.settings;
    assert_eq!(s.preamp_db, -4.5);
    let b = &s.bands;
    assert_eq!(b.len(), 13);
    assert_band(&b[0], FilterKind::Bell, 1000.0, -2.5, 1.41);
    assert!(!b[1].enabled);
    assert_band(&b[1], FilterKind::Bell, 200.0, 3.0, 1.0);
    // Plain LP/HP have a fixed Butterworth Q in Equalizer APO.
    assert_band(&b[2], FilterKind::LowPass, 18000.0, 0.0, FRAC_1_SQRT_2);
    assert_band(&b[3], FilterKind::HighPass, 30.0, 0.0, 0.5);
    assert_band(&b[4], FilterKind::LowShelf, 100.0, 4.0, SQRT_2 / 3.0);
    assert_band(
        &b[5],
        FilterKind::HighShelf,
        8000.0 / SQRT_2,
        -3.0,
        FRAC_1_SQRT_2,
    );
    assert_band(&b[6], FilterKind::Notch, 60.0, 0.0, 100.0 / 3.0);
    assert_band(&b[7], FilterKind::Bell, 500.0, 2.0, SQRT_2);
    assert_band(&b[8], FilterKind::LowShelf, 80.0, 3.0, 2.0 / 3.0);
    assert_band(&b[9], FilterKind::Bell, 3000.0, -1.0, 2.0);
    assert_band(&b[10], FilterKind::AllPass, 1000.0, 0.0, 0.7);
    // Gain is meaningless for a band pass and is dropped.
    assert_band(&b[11], FilterKind::BandPass, 1500.0, 0.0, 2.0);
    assert_band(&b[12], FilterKind::Bell, 900.0, 1.0, 1.0);

    let lines: Vec<usize> = import.warnings.iter().map(|w| w.line).collect();
    // XYZ type, missing Fc, Channel, GraphicEQ, unknown "Slope" (twice:
    // the keyword and its value).
    assert_eq!(lines, [15, 16, 17, 18, 21, 21], "{:?}", import.warnings);
}

#[test]
fn files_without_filters_are_rejected() {
    assert_eq!(
        apo::import("# nothing\n\nChannel: all\n"),
        Err(ImportError::Empty)
    );
    assert_eq!(apo::import(""), Err(ImportError::Empty));
}

#[test]
fn export_round_trips() {
    let settings = ParametricSettings {
        preamp_db: -7.25,
        bands: vec![
            ParametricBand::new(FilterKind::Bell, 1234.5, -3.3, 2.25),
            ParametricBand::new(FilterKind::LowShelf, 90.0, 5.0, 0.7),
            ParametricBand::new(FilterKind::HighShelf, 9000.0, -2.0, 0.5),
            ParametricBand::new(FilterKind::LowPass, 19000.0, 0.0, 0.6),
            ParametricBand::new(FilterKind::HighPass, 25.0, 0.0, 1.1),
            ParametricBand::new(FilterKind::BandPass, 800.0, 0.0, 3.0),
            ParametricBand::new(FilterKind::Notch, 50.0, 0.0, 30.0),
            ParametricBand::new(FilterKind::AllPass, 300.0, 0.0, 0.8),
            ParametricBand {
                enabled: false,
                ..ParametricBand::new(FilterKind::Bell, 4000.0, 6.0, 4.0)
            },
        ],
    };
    let text = apo::export(&settings);
    assert!(
        text.starts_with("Preamp: -7.25 dB\nFilter 1: ON PK Fc 1234.5 Hz Gain -3.3 dB Q 2.25\n")
    );
    assert!(text.contains("Filter 9: OFF PK Fc 4000 Hz Gain 6 dB Q 4\n"));
    let import = apo::import(&text).unwrap();
    assert!(import.warnings.is_empty());
    assert_eq!(import.settings, settings);
}

#[test]
fn values_out_of_range_are_limited_with_a_warning() {
    let import = apo::import(
        "Preamp: 5000 dB\nFilter 1: ON PK Fc 1000 Hz Gain -5000 dB Q 1\n\
         Filter 2: ON PK Fc 90000 Hz Gain 3 dB Q 1000\nFilter 3: ON PK Fc 1000 Hz Gain 3 dB Q 1",
    )
    .unwrap();
    assert_eq!(import.settings.preamp_db, 24.0);
    let bands = &import.settings.bands;
    assert_eq!((bands[0].gain_db, bands[0].q), (-24.0, 1.0));
    assert_eq!((bands[1].freq, bands[1].q), (22_000.0, 40.0));
    let mut lines: Vec<usize> = import.warnings.iter().map(|w| w.line).collect();
    lines.sort();
    assert_eq!(lines, [1, 2, 3]);
}
