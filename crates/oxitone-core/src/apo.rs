//! Equalizer APO / AutoEQ `ParametricEQ.txt` import and export.
//!
//! Supported lines (case-insensitive, `#` starts a comment line):
//!
//! ```text
//! Preamp: -6.2 dB
//! Filter 1: ON PK Fc 105 Hz Gain -2.3 dB Q 0.70
//! Filter 2: OFF LSC Fc 80 Hz Gain 4 dB Q 0.7
//! Filter: ON HP Fc 20 Hz
//! ```
//!
//! Edge cases follow EasyEffects' `equalizer_apo.cpp` where it matches
//! Equalizer APO: filter numbers are ignored (order is kept), `1,000` in a
//! frequency is a thousands separator, `LS`/`HS` without a `C` use Q 2/3,
//! the `6dB`/`12dB` shelf variants move the corner frequency, `NO` defaults
//! to Q 100/3. Deviations, see `docs/decisions.md`: several `Preamp` lines
//! add up (as in Equalizer APO), a decimal comma is accepted, `BW Oct` is
//! converted to Q, explicit Q values for `NO` and `AP` are kept, `OFF`
//! filters import as disabled bands, and every line that is skipped is
//! reported.

use std::f64::consts::{FRAC_1_SQRT_2, LN_2, SQRT_2};
use std::fmt::Write;

use oxitone_dsp::parametric::MAX_GAIN_DB;
use oxitone_dsp::{FilterKind, ParametricBand, ParametricSettings};

/// Default Q where the file gives none and the type has no fixed Q.
const DEFAULT_Q: f64 = FRAC_1_SQRT_2;
/// Equalizer APO's `LS`/`HS` shelves (fixed slope).
const SHELF_Q: f64 = 2.0 / 3.0;
const NOTCH_Q: f64 = 100.0 / 3.0;

/// A line that was skipped or only partly understood.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    /// 1-based line number.
    pub line: usize,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Import {
    pub settings: ParametricSettings,
    pub warnings: Vec<Warning>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ImportError {
    #[error("no Preamp or Filter lines found")]
    Empty,
}

/// Parses a `ParametricEQ.txt` file.
pub fn import(text: &str) -> Result<Import, ImportError> {
    let mut settings = ParametricSettings::default();
    let mut warnings = Vec::new();
    let mut found = false;
    let mut preamp_line = 0;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);

    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        let mut warn = |message: String| {
            warnings.push(Warning {
                line: index + 1,
                message,
            })
        };
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((head, rest)) = line.split_once(':') else {
            warn(format!("not a directive: {line}"));
            continue;
        };
        let head = head.trim().to_ascii_lowercase();
        let directive = head.split_whitespace().next().unwrap_or_default();
        match directive {
            "preamp" => match rest.split_whitespace().next().and_then(parse_decimal) {
                Some(db) => {
                    settings.preamp_db += db;
                    preamp_line = index + 1;
                    found = true;
                }
                None => warn("Preamp without a gain".into()),
            },
            "filter" => match parse_filter(rest) {
                Ok((band, notes)) => {
                    let held = band.clamped();
                    if held != band {
                        warn(format!(
                            "out of range, limited to {} Hz, {} dB, Q {}",
                            held.freq, held.gain_db, held.q
                        ));
                    }
                    settings.bands.push(held);
                    found = true;
                    notes.into_iter().for_each(&mut warn);
                }
                Err(message) => warn(message),
            },
            _ => warn(format!("unsupported directive {directive:?} ignored")),
        }
    }
    let held = settings.preamp_db.clamp(-MAX_GAIN_DB, MAX_GAIN_DB);
    if held != settings.preamp_db {
        warnings.push(Warning {
            line: preamp_line,
            message: format!("preamp out of range, limited to {held} dB"),
        });
        settings.preamp_db = held;
    }
    if found {
        Ok(Import { settings, warnings })
    } else {
        Err(ImportError::Empty)
    }
}

/// Parses everything after `Filter n:`. Returns the band and notes about
/// ignored tokens, or why the line was skipped.
fn parse_filter(rest: &str) -> Result<(ParametricBand, Vec<String>), String> {
    let mut tokens = rest.split_whitespace().peekable();
    let enabled = match tokens.next().map(str::to_ascii_uppercase).as_deref() {
        Some("ON") => true,
        Some("OFF") => false,
        _ => return Err("filter is neither ON nor OFF".into()),
    };
    let type_name = tokens
        .next()
        .ok_or("filter without a type")?
        .to_ascii_uppercase();
    let slope = match tokens.peek().map(|t| t.to_ascii_uppercase()).as_deref() {
        Some(s @ ("6DB" | "12DB")) if matches!(type_name.as_str(), "LS" | "HS") => {
            let s = if s == "6DB" {
                Slope::Six
            } else {
                Slope::Twelve
            };
            tokens.next();
            Some(s)
        }
        _ => None,
    };

    let (mut freq, mut gain, mut q, mut bw) = (None, None, None, None);
    let mut notes = Vec::new();
    while let Some(token) = tokens.next() {
        let key = token.to_ascii_lowercase();
        let value = match key.as_str() {
            "fc" => &mut freq,
            "gain" => &mut gain,
            "q" => &mut q,
            "bw" => {
                if tokens.peek().is_some_and(|t| t.eq_ignore_ascii_case("oct")) {
                    tokens.next();
                }
                &mut bw
            }
            // Units after a separate number.
            "hz" | "db" => continue,
            _ => {
                notes.push(format!("ignored {token:?}"));
                continue;
            }
        };
        let number = tokens.next().and_then(|t| {
            if key == "fc" {
                parse_frequency(t)
            } else {
                parse_decimal(t)
            }
        });
        match number {
            Some(n) => *value = Some(n),
            None => notes.push(format!("{token} without a valid number")),
        }
    }

    let freq = freq
        .filter(|f| *f > 0.0)
        .ok_or("filter without a valid Fc")?;
    let q = q.or(bw.map(q_from_bandwidth));
    let gain = gain.unwrap_or(0.0);
    let (kind, freq, q) = match (type_name.as_str(), slope) {
        ("PK" | "PEQ" | "MODAL", _) => (FilterKind::Bell, freq, q.unwrap_or(DEFAULT_Q)),
        ("LP", _) => (FilterKind::LowPass, freq, FRAC_1_SQRT_2),
        ("HP", _) => (FilterKind::HighPass, freq, FRAC_1_SQRT_2),
        ("LPQ", _) => (FilterKind::LowPass, freq, q.unwrap_or(DEFAULT_Q)),
        ("HPQ", _) => (FilterKind::HighPass, freq, q.unwrap_or(DEFAULT_Q)),
        ("BP", _) => (FilterKind::BandPass, freq, q.unwrap_or(DEFAULT_Q)),
        ("NO", _) => (FilterKind::Notch, freq, q.unwrap_or(NOTCH_Q)),
        ("AP", _) => (FilterKind::AllPass, freq, q.unwrap_or(DEFAULT_Q)),
        ("LSC", _) => (FilterKind::LowShelf, freq, q.unwrap_or(DEFAULT_Q)),
        ("HSC", _) => (FilterKind::HighShelf, freq, q.unwrap_or(DEFAULT_Q)),
        // Equalizer APO's shelf variants, mapped to RBJ shelves as
        // EasyEffects does: the corner frequency moves to where the RBJ
        // shelf reaches the same half gain.
        ("LS", None) => (FilterKind::LowShelf, freq, SHELF_Q),
        ("HS", None) => (FilterKind::HighShelf, freq, SHELF_Q),
        ("LS", Some(Slope::Six)) => (FilterKind::LowShelf, freq * 2.0 / 3.0, SQRT_2 / 3.0),
        ("HS", Some(Slope::Six)) => (FilterKind::HighShelf, freq * SQRT_2, SQRT_2 / 3.0),
        ("LS", Some(Slope::Twelve)) => (FilterKind::LowShelf, freq * 1.5, FRAC_1_SQRT_2),
        ("HS", Some(Slope::Twelve)) => (FilterKind::HighShelf, freq / SQRT_2, FRAC_1_SQRT_2),
        (other, _) => return Err(format!("unsupported filter type {other}")),
    };
    let band = ParametricBand {
        kind,
        freq,
        gain_db: if kind.uses_gain() { gain } else { 0.0 },
        q,
        enabled,
        solo: false,
    };
    Ok((band, notes))
}

#[derive(Debug, Clone, Copy)]
enum Slope {
    Six,
    Twelve,
}

/// Q of a band-pass of `octaves` bandwidth.
fn q_from_bandwidth(octaves: f64) -> f64 {
    1.0 / (2.0 * (LN_2 / 2.0 * octaves).sinh())
}

/// A number with an optional glued unit (`-3dB`); a comma is a decimal
/// separator.
fn parse_decimal(token: &str) -> Option<f64> {
    let number = strip_unit(token).replace(',', ".");
    number.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// Like [`parse_decimal`], but commas followed by groups of three digits
/// are thousands separators (`1,000` or `12,500.5`).
fn parse_frequency(token: &str) -> Option<f64> {
    let number = strip_unit(token);
    let integer = number.split('.').next().unwrap_or_default();
    let mut groups = integer.split(',');
    let thousands = integer.contains(',')
        && groups.next().is_some_and(|g| (1..=3).contains(&g.len()))
        && groups.all(|g| g.len() == 3 && g.bytes().all(|b| b.is_ascii_digit()));
    if thousands {
        parse_decimal(&number.replace(',', ""))
    } else {
        parse_decimal(number)
    }
}

fn strip_unit(token: &str) -> &str {
    let lower = token.to_ascii_lowercase();
    ["hz", "db"]
        .iter()
        .find(|unit| lower.ends_with(*unit) && lower.len() > unit.len())
        .map_or(token, |unit| &token[..token.len() - unit.len()])
}

/// Writes settings as a `ParametricEQ.txt`. Disabled bands are written as
/// `OFF`; solo is a listening aid and is not exported.
pub fn export(settings: &ParametricSettings) -> String {
    let mut out = String::new();
    // Writing to a String cannot fail.
    let _ = writeln!(out, "Preamp: {} dB", settings.preamp_db);
    for (index, band) in settings.bands.iter().enumerate() {
        let state = if band.enabled { "ON" } else { "OFF" };
        let type_name = match band.kind {
            FilterKind::Bell => "PK",
            FilterKind::LowShelf => "LSC",
            FilterKind::HighShelf => "HSC",
            FilterKind::LowPass => "LPQ",
            FilterKind::HighPass => "HPQ",
            FilterKind::BandPass => "BP",
            FilterKind::Notch => "NO",
            FilterKind::AllPass => "AP",
        };
        let _ = write!(
            out,
            "Filter {}: {state} {type_name} Fc {} Hz",
            index + 1,
            band.freq
        );
        if band.kind.uses_gain() {
            let _ = write!(out, " Gain {} dB", band.gain_db);
        }
        let _ = writeln!(out, " Q {}", band.q);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_accept_units_and_separators() {
        assert_eq!(parse_decimal("-3dB"), Some(-3.0));
        assert_eq!(parse_decimal("-2,5"), Some(-2.5));
        assert_eq!(parse_decimal("nan"), None);
        assert_eq!(parse_frequency("1,000"), Some(1000.0));
        assert_eq!(parse_frequency("12,500.5Hz"), Some(12500.5));
        assert_eq!(parse_frequency("1,5"), Some(1.5));
        assert_eq!(parse_frequency("hz"), None);
    }

    #[test]
    fn bandwidth_converts_to_q() {
        assert!((q_from_bandwidth(1.0) - SQRT_2).abs() < 1e-12);
    }
}
