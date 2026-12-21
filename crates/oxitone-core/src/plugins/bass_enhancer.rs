//! The bass enhancer: harmonics of the bass, added to the dry signal.
//!
//! Per channel the band under *scope* is taken with a Linkwitz-Riley
//! low-pass, shaped by a polynomial (`oxitone_dsp::bass`), high-passed at
//! *floor* and mixed in. The filters are two [`Bank`]s, so they get the
//! SIMD kernel and the crossfade on a change of corner that every biquad
//! plugin has. Amount, drive and balance are plain gains and ramp across a
//! block.
//!
//! The plugin keeps the loudness of pink noise unchanged: the control side
//! runs this same processor over a fixed noise buffer when settings change
//! and scales the output by what it measures (D84).

use oxitone_dsp::bass::{self, BassSettings, Shaper};
use oxitone_dsp::dynamics::fastmath::power_to_db;
use oxitone_dsp::loudness::KWeighting;
use oxitone_dsp::noise::PinkNoise;
use oxitone_dsp::{Bank, BankData, Coefficients};
use serde_json::Value;

use crate::handover::{StateReceiver, StateSender, handover};
use crate::layout::ChannelLayout;
use crate::meters::MeterWriter;
use crate::plugin::{
    ChannelSettings, Plugin, PluginControl, PluginInfo, PluginSettings, SettingsError,
};
use crate::processor::Processor;
use crate::slices::SliceTable;

/// Meter slot of the band's peak level before the drive, in dB.
pub const METER_BAND: usize = 0;
/// Meter slot of the peak level of the harmonics added, in dB.
pub const METER_HARMONICS: usize = 1;

/// Level of the pink noise the compensation is measured at, in dB below
/// full scale (RMS). It stands for programme material; the harmonics of a
/// polynomial grow with level, so the compensation is exact here and
/// approximate away from it.
pub const REFERENCE_DBFS: f64 = -18.0;
/// Noise discarded while the filters settle, and noise measured.
const SETTLE_SECONDS: f64 = 0.15;
const MEASURE_SECONDS: f64 = 1.5;

pub struct BassEnhancer;

impl BassEnhancer {
    pub const INFO: PluginInfo = PluginInfo {
        id: "bass_enhancer",
        name: "Bass enhancer",
        settings_version: 1,
        bypassed_by_default: true,
    };
}

impl Plugin for BassEnhancer {
    fn info(&self) -> PluginInfo {
        Self::INFO
    }

    fn default_settings(&self) -> Box<dyn PluginSettings> {
        Box::new(BassSettings::default())
    }

    fn decode_settings(
        &self,
        version: u32,
        value: Value,
    ) -> Result<Box<dyn PluginSettings>, SettingsError> {
        if version > Self::INFO.settings_version {
            return Err(SettingsError::Newer {
                found: version,
                supported: Self::INFO.settings_version,
            });
        }
        let settings: BassSettings = serde_json::from_value(value)?;
        Ok(Box::new(settings.clamped()))
    }

    fn accepts(&self, settings: &dyn PluginSettings) -> bool {
        settings.as_any().is::<BassSettings>()
    }

    fn instantiate(
        &self,
        sample_rate: f64,
        layout: &ChannelLayout,
        initial: ChannelSettings<'_>,
        meters: MeterWriter,
    ) -> (Box<dyn Processor>, Box<dyn PluginControl>) {
        let channels = layout.channels();
        let wanted = per_channel(initial, channels);
        // A bypassed channel starts with the default filters, so that the
        // first update can leave them alone and only turn the gains on.
        let filters: Vec<Filters> = wanted
            .iter()
            .map(|w| Filters::design(&w.unwrap_or_default(), sample_rate))
            .collect();
        let shapers = shapers(&wanted, sample_rate);
        let (processor, sender) = BassProcessor::new(sample_rate, &filters, shapers, meters);
        let control = Control {
            sample_rate,
            sender,
            filters,
        };
        (Box::new(processor), Box::new(control))
    }
}

/// The low-pass and high-pass sections of one channel.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Filters {
    low: [Coefficients; 2],
    high: [Coefficients; 2],
}

impl Filters {
    fn design(settings: &BassSettings, sample_rate: f64) -> Self {
        Filters {
            low: settings.low_pass(sample_rate),
            high: settings.high_pass(sample_rate),
        }
    }
}

/// What the audio thread takes over in one step. The banks are only there
/// when their filters changed; `shapers` replaces the processor's, and the
/// box carries the replaced state back to the control side to be freed.
struct Update {
    low: Option<Box<BankData>>,
    high: Option<Box<BankData>>,
    shapers: Vec<Shaper>,
}

/// The settings of each channel; `None` where the plugin is bypassed.
fn per_channel(settings: ChannelSettings<'_>, channels: usize) -> Vec<Option<BassSettings>> {
    match settings {
        ChannelSettings::Bypassed => vec![None; channels],
        ChannelSettings::Groups {
            groups,
            channel_group,
        } => channel_group
            .iter()
            .map(|&g| {
                groups
                    .get(g)
                    .and_then(|s| s.as_any().downcast_ref::<BassSettings>())
                    .map(BassSettings::clamped)
            })
            .collect(),
    }
}

/// One shaper per channel, with the loudness compensation measured once per
/// distinct setting.
fn shapers(wanted: &[Option<BassSettings>], sample_rate: f64) -> Vec<Shaper> {
    let mut measured: Vec<(BassSettings, Shaper)> = Vec::new();
    wanted
        .iter()
        .map(|w| {
            let Some(settings) = w else {
                return Shaper::OFF;
            };
            if let Some((_, shaper)) = measured.iter().find(|(s, _)| s == settings) {
                return *shaper;
            }
            let shaper = Shaper::new(settings, compensation(settings, sample_rate));
            measured.push((*settings, shaper));
            shaper
        })
        .collect()
}

/// The gain, linear, that gives pink noise at [`REFERENCE_DBFS`] the same
/// K-weighted loudness with the plugin on as off. Measured by running the
/// processor itself over a fixed noise buffer, so the number is right for
/// whatever the plugin does.
pub fn compensation(settings: &BassSettings, sample_rate: f64) -> f64 {
    let settings = settings.clamped();
    if settings.amount == 0.0 {
        return 1.0;
    }
    let settle = (SETTLE_SECONDS * sample_rate) as usize;
    let frames = settle + (MEASURE_SECONDS * sample_rate) as usize;
    let mut dry = vec![0.0f32; frames];
    PinkNoise::new(1).fill(&mut dry, REFERENCE_DBFS);

    let filters = [Filters::design(&settings, sample_rate)];
    let shaper = Shaper::new(&settings, 1.0);
    let (mut processor, _) =
        BassProcessor::new(sample_rate, &filters, vec![shaper], MeterWriter::detached());
    processor.prepare(sample_rate, frames, &ChannelLayout::parse("FL"));
    let mut wet = dry.clone();
    processor.process(&mut [wet.as_mut_slice()]);

    // The weighting settles on the first part, which is not counted.
    let (mut k_dry, mut k_wet) = (KWeighting::new(sample_rate), KWeighting::new(sample_rate));
    k_dry.mean_square(&dry[..settle]);
    k_wet.mean_square(&wet[..settle]);
    let ratio = k_wet.mean_square(&wet[settle..]) / k_dry.mean_square(&dry[settle..]);
    ratio.sqrt().recip()
}

struct Control {
    sample_rate: f64,
    sender: StateSender<Update>,
    /// The filters the audio thread has, or will have, per channel.
    filters: Vec<Filters>,
}

impl PluginControl for Control {
    fn apply(&mut self, settings: ChannelSettings<'_>) {
        let wanted = per_channel(settings, self.filters.len());
        let shapers = shapers(&wanted, self.sample_rate);
        // A channel that does nothing keeps its filters: the audio thread
        // runs them only while some channel does, and a filter change with
        // nothing running would never finish its crossfade.
        let filters: Vec<Filters> = wanted
            .iter()
            .zip(&shapers)
            .zip(&self.filters)
            .map(|((w, shaper), old)| match w {
                Some(s) if !shaper.is_off() => Filters::design(s, self.sample_rate),
                _ => *old,
            })
            .collect();
        let bank = |changed: bool, pick: fn(&Filters) -> &[Coefficients; 2]| {
            changed.then(|| Box::new(BankData::new(&filters.iter().map(pick).collect::<Vec<_>>())))
        };
        let low_changed = filters
            .iter()
            .zip(&self.filters)
            .any(|(a, b)| a.low != b.low);
        let high_changed = filters
            .iter()
            .zip(&self.filters)
            .any(|(a, b)| a.high != b.high);
        let update = Update {
            low: bank(low_changed, |f| &f.low),
            high: bank(high_changed, |f| &f.high),
            shapers,
        };
        self.filters = filters;
        self.sender.send(Box::new(update));
    }
}

/// The real-time side.
pub struct BassProcessor {
    sample_rate: f64,
    meters: MeterWriter,
    low: Bank,
    high: Bank,
    updates: StateReceiver<Update>,
    /// The update whose banks are still crossfading; it collects what they
    /// retire and goes back to the control side when they are done.
    pending: Option<Box<Update>>,
    /// Per channel: the shaper at the end of the last block, and the one
    /// the next block moves to.
    from: Vec<Shaper>,
    target: Vec<Shaper>,
    /// One band buffer per channel, as long as the largest block.
    scratch: Vec<Vec<f32>>,
    slices: SliceTable,
}

impl BassProcessor {
    fn new(
        sample_rate: f64,
        filters: &[Filters],
        shapers: Vec<Shaper>,
        meters: MeterWriter,
    ) -> (Self, StateSender<Update>) {
        let (sender, updates) = handover();
        let bank = |pick: fn(&Filters) -> &[Coefficients; 2]| {
            Bank::new(
                Box::new(BankData::new(&filters.iter().map(pick).collect::<Vec<_>>())),
                sample_rate,
            )
        };
        let processor = BassProcessor {
            sample_rate,
            meters,
            low: bank(|f| &f.low),
            high: bank(|f| &f.high),
            updates,
            pending: None,
            slices: SliceTable::with_capacity(filters.len()),
            scratch: Vec::new(),
            from: shapers.clone(),
            target: shapers,
        };
        (processor, sender)
    }

    /// Nothing to do: every channel is, and was, the dry signal.
    fn idle(&self) -> bool {
        self.from.iter().chain(&self.target).all(Shaper::is_off)
    }

    /// Adopts the newest update, if the last one is finished with.
    fn adopt(&mut self) {
        if self.pending.is_some() || !self.updates.can_retire() {
            return;
        }
        let Some(mut update) = self.updates.try_recv() else {
            return;
        };
        // Filters that sat idle hold the tail of whatever passed through
        // them last; they start again from silence.
        let waking = self.idle() && !update.shapers.iter().all(Shaper::is_off);
        if waking {
            self.low.prepare(self.sample_rate);
            self.high.prepare(self.sample_rate);
        }
        for (bank, next) in [
            (&mut self.low, &mut update.low),
            (&mut self.high, &mut update.high),
        ] {
            if let Some(state) = next.take() {
                if let Err(rejected) = bank.begin_transition(state) {
                    // A bank that cannot take it (a channel count that
                    // does not match) leaves its filters as they are.
                    debug_assert!(false, "bank refused an update");
                    *next = Some(rejected);
                }
            }
        }
        self.from.copy_from_slice(&self.target);
        std::mem::swap(&mut self.target, &mut update.shapers);
        self.pending = Some(update);
    }

    /// Gives a finished update, with the state the banks retired, back to
    /// the control side.
    fn settle(&mut self) {
        let Some(update) = self.pending.as_mut() else {
            return;
        };
        update.low = update.low.take().or_else(|| self.low.take_retired());
        update.high = update.high.take().or_else(|| self.high.take_retired());
        if self.low.can_transition() && self.high.can_transition() {
            let pending = &mut self.pending;
            self.updates.retire_with(|| pending.take());
        }
    }

    fn publish(&self, band: f32, harmonics: f32) {
        self.meters.set(METER_BAND, power_to_db(band * band));
        self.meters
            .set(METER_HARMONICS, power_to_db(harmonics * harmonics));
    }
}

impl Processor for BassProcessor {
    fn prepare(&mut self, sample_rate: f64, max_frames: usize, layout: &ChannelLayout) {
        self.sample_rate = sample_rate;
        self.low.prepare(sample_rate);
        self.high.prepare(sample_rate);
        self.scratch = vec![vec![0.0; max_frames]; layout.channels()];
    }

    fn process(&mut self, buffers: &mut [&mut [f32]]) {
        debug_assert_eq!(buffers.len(), self.from.len());
        let capacity = self.scratch.first().map_or(0, Vec::len);
        let frames = buffers.first().map_or(0, |b| b.len());
        if buffers.len() != self.from.len() || capacity == 0 || frames == 0 {
            return;
        }
        self.adopt();
        if self.idle() {
            self.publish(0.0, 0.0);
            self.settle();
            return;
        }
        let (mut band, mut harmonics) = (0.0f32, 0.0f32);
        let mut start = 0;
        while start < frames {
            let n = capacity.min(frames - start);
            let mut table = self.slices.take();
            for (scratch, buffer) in self.scratch.iter_mut().zip(buffers.iter()) {
                scratch[..n].copy_from_slice(&buffer[start..start + n]);
                table.push(&mut scratch[..n]);
            }
            self.low.process(&mut table);
            for (samples, (from, to)) in table.iter_mut().zip(self.from.iter().zip(&self.target)) {
                band = band.max(bass::peak(samples));
                bass::shape(samples, from, to);
            }
            self.high.process(&mut table);
            for ((samples, buffer), (from, to)) in table
                .iter()
                .zip(buffers.iter_mut())
                .zip(self.from.iter().zip(&self.target))
            {
                harmonics = harmonics.max(bass::peak(samples) * to.wet());
                bass::mix(&mut buffer[start..start + n], samples, from, to);
            }
            self.slices.put_back(table);
            // Only the first block moves; the rest hold the target.
            self.from.copy_from_slice(&self.target);
            start += n;
        }
        self.publish(band, harmonics);
        self.settle();
    }
}
