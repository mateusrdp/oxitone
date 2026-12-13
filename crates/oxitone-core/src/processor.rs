//! The real-time processing interface and the chain that runs it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use oxitone_dsp::{Bank, BankData};

use crate::handover::{StateReceiver, StateSender, handover};
use crate::layout::ChannelLayout;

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
}

/// An ordered list of processors for one pipeline, prepared for one sample
/// rate and layout. Replaced as a whole when either changes.
pub struct Chain {
    sample_rate: f64,
    layout: ChannelLayout,
    processors: Vec<Box<dyn Processor>>,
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
        }
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    pub fn layout(&self) -> &ChannelLayout {
        &self.layout
    }

    pub fn process(&mut self, buffers: &mut [&mut [f32]]) {
        for p in &mut self.processors {
            p.process(buffers);
        }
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
