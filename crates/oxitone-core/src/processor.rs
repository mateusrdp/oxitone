//! The real-time processing interface and the chain that runs it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use oxitone_dsp::guard::silence_invalid;
use oxitone_dsp::{Bank, BankData};

use crate::handover::{StateReceiver, StateSender, handover};
use crate::layout::ChannelLayout;
use crate::slices::SliceTable;

/// Real-time half of a plugin.
///
/// `process` runs on the audio thread and must never allocate, free, lock,
/// log or make system calls. Everything that may do so happens on the
/// control side, which hands finished state over lock-free.
pub trait Processor: Send {
    /// Prepares for a stream format. Called outside the audio thread before
    /// the processor is handed to it.
    fn prepare(&mut self, sample_rate: f64, max_frames: usize, layout: &ChannelLayout);

    /// Processes planar buffers in place: one slice per channel, all of the
    /// same length.
    fn process(&mut self, buffers: &mut [&mut [f32]]);

    /// Announces that the chain this one replaces keeps running for a while,
    /// ahead of this one in every block, until this one has faded in. Called
    /// on the audio thread.
    fn begin_overlap(&mut self) {}

    /// Delay the processor adds to the signal, in frames at its sample
    /// rate, with the state it has now. Zero (the default) for processors
    /// that add none, and for a plugin while it is bypassed.
    fn latency(&self) -> usize {
        0
    }

    /// Channels, one bit each, that this processor gated during the block
    /// just processed: what is left on them is not programme material.
    fn gated_channels(&self) -> u64 {
        0
    }

    /// Takes the channels the processors ahead of this one gated in the
    /// block about to be processed. Called before every `process`.
    fn set_gated_channels(&mut self, _channels: u64) {}
}

/// How long a chain in a new plugin order runs on the live input, unheard,
/// before it fades in. It starts with empty filter state, and fading in
/// straight away dips the level while low, narrow filters build up (about
/// 3 dB with a 10 ms fade on a bass boost); warmed up, it matches the
/// running chain.
pub const REORDER_WARMUP_SECONDS: f64 = 0.1;
/// Duration of the crossfade that follows the warm-up.
pub const REORDER_FADE_SECONDS: f64 = 0.01;

/// An ordered list of processors for one pipeline, prepared for one sample
/// rate and layout. Replaced as a whole when either changes, or when the
/// plugin order changes; then it crossfades from the chain it replaces.
pub struct Chain {
    sample_rate: f64,
    layout: ChannelLayout,
    processors: Vec<Box<dyn Processor>>,
    fade_in: Option<Box<FadeIn>>,
}

/// The switch from the replaced chain, which keeps running on a copy of the
/// input, and is what is heard, until this chain has warmed up and faded in.
struct FadeIn {
    previous: Option<Box<Chain>>,
    /// The previous chain's buffers, one per channel, `max_frames` long.
    scratch: Vec<Vec<f32>>,
    slices: SliceTable,
    warmup: usize,
    fade: usize,
    pos: usize,
}

impl FadeIn {
    fn done(&self) -> bool {
        self.pos >= self.warmup + self.fade
    }
}

impl Chain {
    pub fn new(
        sample_rate: f64,
        max_frames: usize,
        layout: ChannelLayout,
        mut processors: Vec<Box<dyn Processor>>,
    ) -> Self {
        for p in &mut processors {
            p.prepare(sample_rate, max_frames, &layout);
        }
        Chain {
            sample_rate,
            layout,
            processors,
            fade_in: None,
        }
    }

    /// Makes the chain take over from the chain it replaces gradually: it
    /// warms up for [`REORDER_WARMUP_SECONDS`], then crossfades in over
    /// [`REORDER_FADE_SECONDS`]. Allocates the buffers this needs, so call it
    /// on the control side.
    pub fn with_fade_in(mut self, max_frames: usize) -> Self {
        let channels = self.layout.channels();
        self.fade_in = Some(Box::new(FadeIn {
            previous: None,
            scratch: vec![vec![0.0; max_frames]; channels],
            slices: SliceTable::with_capacity(channels),
            warmup: (self.sample_rate * REORDER_WARMUP_SECONDS) as usize,
            fade: ((self.sample_rate * REORDER_FADE_SECONDS) as usize).max(1),
            pos: 0,
        }));
        self
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    /// Frames of delay this chain adds: the sum over its processors. While
    /// it fades in from the chain it replaces, this is its own value, the
    /// one that holds once the fade is over.
    pub fn latency(&self) -> usize {
        self.processors.iter().map(|p| p.latency()).sum()
    }

    pub fn layout(&self) -> &ChannelLayout {
        &self.layout
    }

    /// Takes over the chain this one replaces, to crossfade from it. Hands
    /// it back if there is nothing to fade from: no fade was requested, or
    /// the formats differ (a rate or layout change starts afresh).
    pub fn adopt(&mut self, previous: Box<Chain>) -> Option<Box<Chain>> {
        let compatible = previous.sample_rate == self.sample_rate
            && previous.layout.channels() == self.layout.channels();
        match self.fade_in.as_deref_mut() {
            Some(fade) if compatible && fade.previous.is_none() && fade.pos == 0 => {
                fade.previous = Some(previous);
                self.processors.iter_mut().for_each(|p| p.begin_overlap());
                None
            }
            _ => Some(previous),
        }
    }

    /// The replaced chain once this one has faded in, to be retired.
    pub fn take_finished(&mut self) -> Option<Box<Chain>> {
        let fade = self.fade_in.as_deref_mut()?;
        if !fade.done() {
            return None;
        }
        fade.previous.take()
    }

    /// Runs the processors in place. An application can send anything, so
    /// invalid samples are silenced before the first of them.
    pub fn process(&mut self, buffers: &mut [&mut [f32]]) {
        for buffer in buffers.iter_mut() {
            silence_invalid(buffer);
        }
        let frames = buffers.first().map_or(0, |b| b.len());
        let fading = self.fade_in.as_deref_mut().filter(|f| {
            f.previous.is_some()
                && !f.done()
                && f.scratch.first().is_some_and(|s| s.len() >= frames)
        });
        let Some(fade) = fading else {
            if let Some(fade) = self.fade_in.as_deref_mut() {
                // Nothing to fade from (or a block longer than prepared for):
                // the switch is immediate.
                fade.pos = fade.warmup + fade.fade;
            }
            run(&mut self.processors, buffers);
            return;
        };
        let mut old = fade.slices.take();
        for (scratch, buffer) in fade.scratch.iter_mut().zip(buffers.iter()) {
            scratch[..frames].copy_from_slice(buffer);
            old.push(&mut scratch[..frames]);
        }
        if let Some(previous) = fade.previous.as_mut() {
            previous.process(&mut old);
        }
        run(&mut self.processors, buffers);
        let step = 1.0 / fade.fade as f32;
        for (new, old) in buffers.iter_mut().zip(old.iter()) {
            for (n, (sample, &previous)) in new.iter_mut().zip(old.iter()).enumerate() {
                // Linear (equal-gain) fade, as in the bank: both chains
                // produce strongly correlated signals.
                let t = ((fade.pos + n).saturating_sub(fade.warmup) as f32 * step).min(1.0);
                *sample = previous + (*sample - previous) * t;
            }
        }
        fade.slices.put_back(old);
        fade.pos += frames;
    }
}

fn run(processors: &mut [Box<dyn Processor>], buffers: &mut [&mut [f32]]) {
    // Passed along the chain, so only processors behind a gate hear of it.
    let mut gated = 0;
    for p in processors {
        p.set_gated_channels(gated);
        p.process(buffers);
        gated |= p.gated_channels();
    }
}

/// A biquad bank whose coefficients are updated from the control side.
pub struct BankProcessor {
    bank: Bank,
    updates: StateReceiver<BankData>,
}

impl BankProcessor {
    /// A processor starting with `initial` (no fade-in when a chain is
    /// built), plus the sender the control side uses to update it.
    pub fn new(initial: Box<BankData>, sample_rate: f64) -> (Self, StateSender<BankData>) {
        let (sender, updates) = handover();
        let bank = Bank::new(initial, sample_rate);
        (BankProcessor { bank, updates }, sender)
    }
}

impl Processor for BankProcessor {
    fn prepare(&mut self, sample_rate: f64, _max_frames: usize, _layout: &ChannelLayout) {
        // The bank processes any block length without scratch allocation,
        // so the quantum does not matter.
        self.bank.prepare(sample_rate);
    }

    fn process(&mut self, buffers: &mut [&mut [f32]]) {
        if self.bank.can_transition() && self.updates.can_retire() {
            if let Some(next) = self.updates.try_recv() {
                if let Err(rejected) = self.bank.begin_transition(next) {
                    // Wrong channel count: hand it straight back.
                    self.updates.retire_with(|| Some(rejected));
                }
            }
        }
        self.bank.process(buffers);
        let bank = &mut self.bank;
        self.updates.retire_with(|| bank.take_retired());
    }
}

/// A linear gain on every channel, set from the control side through an
/// atomic. Changes ramp linearly over one block, and a gain of exactly 1.0
/// costs nothing.
pub struct GainProcessor {
    target: Arc<AtomicU32>,
    current: f32,
}

impl GainProcessor {
    /// Starts at the shared gain, so a new chain has no fade-in.
    pub fn new(gain: Arc<AtomicU32>) -> Self {
        let current = f32::from_bits(gain.load(Ordering::Relaxed));
        GainProcessor {
            target: gain,
            current,
        }
    }
}

impl Processor for GainProcessor {
    fn prepare(&mut self, _sample_rate: f64, _max_frames: usize, _layout: &ChannelLayout) {}

    fn process(&mut self, buffers: &mut [&mut [f32]]) {
        let target = f32::from_bits(self.target.load(Ordering::Relaxed));
        let frames = buffers.first().map_or(0, |b| b.len());
        if frames == 0 {
            return;
        }
        if self.current == target {
            if target != 1.0 {
                for sample in buffers.iter_mut().flat_map(|b| b.iter_mut()) {
                    *sample *= target;
                }
            }
            return;
        }
        let step = (target - self.current) / frames as f32;
        for buffer in buffers.iter_mut() {
            let mut gain = self.current;
            for sample in buffer.iter_mut() {
                gain += step;
                *sample *= gain;
            }
        }
        self.current = target;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxitone_dsp::{FilterKind, ParametricBand, ParametricSettings};

    #[test]
    fn gain_is_exact_when_steady_and_ramps_when_changed() {
        let shared = Arc::new(AtomicU32::new(0.5f32.to_bits()));
        let mut gain = GainProcessor::new(shared.clone());
        let mut data = vec![vec![1.0f32; 64]; 2];
        let mut run = |data: &mut Vec<Vec<f32>>| {
            let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| d.as_mut_slice()).collect();
            gain.process(&mut slices);
        };
        run(&mut data);
        assert!(data.iter().flatten().all(|&s| s == 0.5), "no fade-in");

        shared.store(2.0f32.to_bits(), Ordering::Relaxed);
        data.iter_mut().for_each(|d| d.fill(1.0));
        run(&mut data);
        // Linear from 0.5 to 2.0 across the block, reaching it on the last sample.
        assert!(data[0][0] > 0.5 && data[0][0] < 0.6);
        assert!(data[0].windows(2).all(|w| w[1] > w[0]));
        assert_eq!(data[0][63], 2.0);
        assert_eq!(data[0], data[1]);

        data.iter_mut().for_each(|d| d.fill(1.0));
        run(&mut data);
        assert!(data.iter().flatten().all(|&s| s == 2.0));
    }

    /// Delays by a fixed number of frames, reporting it.
    struct Delayed(usize);

    impl Processor for Delayed {
        fn prepare(&mut self, _: f64, _: usize, _: &ChannelLayout) {}
        fn process(&mut self, _: &mut [&mut [f32]]) {}
        fn latency(&self) -> usize {
            self.0
        }
    }

    #[test]
    fn chain_latency_is_the_sum_and_the_new_chains_while_fading() {
        let layout = ChannelLayout::parse("FL,FR");
        let chain = |frames: &[usize]| {
            let processors = frames
                .iter()
                .map(|&n| Box::new(Delayed(n)) as Box<dyn Processor>)
                .collect();
            Chain::new(48_000.0, 1024, layout.clone(), processors)
        };
        assert_eq!(chain(&[]).latency(), 0);
        assert_eq!(chain(&[64, 0, 32]).latency(), 96);

        let mut next = chain(&[10]).with_fade_in(1024);
        assert!(next.adopt(Box::new(chain(&[500]))).is_none());
        assert_eq!(
            next.latency(),
            10,
            "the new chain's value, not the old one's"
        );
    }

    #[test]
    fn unity_gain_leaves_samples_untouched() {
        let mut gain = GainProcessor::new(Arc::new(AtomicU32::new(1.0f32.to_bits())));
        let mut data = [vec![0.3f32, -0.7, 1.0]];
        let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| d.as_mut_slice()).collect();
        gain.process(&mut slices);
        assert_eq!(data[0], [0.3, -0.7, 1.0]);
    }

    #[test]
    fn bank_processor_applies_updates_and_returns_old_state() {
        let fs = 48_000.0;
        let layout = ChannelLayout::parse("FL,FR");
        let (processor, mut sender) = BankProcessor::new(Box::new(BankData::passthrough(2)), fs);
        let mut chain = Chain::new(fs, 1024, layout, vec![Box::new(processor)]);

        let gain = ParametricSettings {
            bands: vec![ParametricBand::new(FilterKind::Bell, 1000.0, 0.0, 1.0)],
            preamp_db: -6.0,
        }
        .coefficients(fs);
        sender.send(Box::new(BankData::new(&[gain.clone(), gain])));

        let mut data = vec![vec![1.0f32; 1024]; 2];
        for _ in 0..2 {
            let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| d.as_mut_slice()).collect();
            chain.process(&mut slices);
            data.iter_mut().for_each(|d| d.fill(1.0));
        }
        let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| d.as_mut_slice()).collect();
        chain.process(&mut slices);
        let expected = 10f32.powf(-6.0 / 20.0);
        assert!(data.iter().all(|d| (d[1023] - expected).abs() < 1e-6));
        // The replaced passthrough state went back to the control side.
        assert!(sender.retired_count() > 0);
    }
}
