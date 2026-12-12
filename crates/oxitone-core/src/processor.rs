//! The real-time processing interface and the chain that runs it.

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
    /// A processor that starts as passthrough, plus the sender the control
    /// side uses to update it.
    pub fn new(channels: usize, sample_rate: f64) -> (Self, StateSender<BankData>) {
        let (sender, updates) = handover();
        let bank = Bank::new(Box::new(BankData::passthrough(channels)), sample_rate);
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
        if self.bank.can_transition() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use oxitone_dsp::{FilterKind, ParametricBand, ParametricSettings};

    #[test]
    fn bank_processor_applies_updates_and_returns_old_state() {
        let fs = 48_000.0;
        let layout = ChannelLayout::parse("FL,FR");
        let (processor, mut sender) = BankProcessor::new(2, fs);
        let mut chain = Chain::new(fs, 1024, layout, vec![Box::new(processor)]);

        let gain = ParametricSettings {
            bands: vec![ParametricBand::new(FilterKind::Bell, 1000.0, 0.0, 1.0)],
            preamp_db: -6.0,
        }
        .coefficients(fs);
        sender
            .send(Box::new(BankData::new(&[gain.clone(), gain])))
            .unwrap();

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
        // The replaced passthrough state is waiting to be freed off-thread.
        assert!(sender.send(Box::new(BankData::passthrough(2))).is_ok());
    }
}
