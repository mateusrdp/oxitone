//! Noise reduction with RNNoise over any number of channels, at any sample
//! rate and block size.
//!
//! RNNoise takes mono 48 kHz frames of 480 samples. The signal is gathered
//! into blocks of a whole number of those frames' duration, resampled to
//! 48 kHz if the rate differs, denoised per channel, mixed with the input
//! according to the strength, and resampled back. The delay is constant and
//! does not depend on the block sizes given to [`Denoiser::process`].

use std::ptr::NonNull;

use oxitone_rnnoise_sys as sys;
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler};

const RATE: usize = 48_000;
const FRAME: usize = sys::FRAME_SIZE;
/// RNNoise takes samples in the 16-bit range.
const SCALE: f32 = 32_768.0;
/// Largest input magnitude. A huge or non-finite sample would otherwise
/// leave the network's recurrent state unusable for good.
const LIMIT: f32 = 8.0;

/// One channel's RNNoise state.
struct State(NonNull<sys::DenoiseState>);

// SAFETY: the state is owned exclusively and holds no thread-bound data.
unsafe impl Send for State {}

impl State {
    fn new() -> Self {
        // SAFETY: a null model selects the embedded one.
        let state = unsafe { sys::rnnoise_create(std::ptr::null_mut()) };
        let mut state = State(NonNull::new(state).expect("out of memory"));
        // Touches the embedded weights here, so that the audio thread does
        // not fault their pages in from disk on its first frame.
        let noise: [f32; FRAME] = std::array::from_fn(|i| ((i * 7919) % 2001) as f32 - 1000.0);
        state.process(&mut [0.0; FRAME], &noise);
        // SAFETY: the state is live; this puts it back as created.
        unsafe { sys::rnnoise_init(state.0.as_ptr(), std::ptr::null_mut()) };
        state
    }

    /// Denoises one frame and returns the probability that it holds speech.
    fn process(&mut self, out: &mut [f32; FRAME], input: &[f32; FRAME]) -> f32 {
        // SAFETY: both arrays have the frame size and the state is live and
        // borrowed exclusively.
        unsafe { sys::rnnoise_process_frame(self.0.as_ptr(), out.as_mut_ptr(), input.as_ptr()) }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        // SAFETY: created by `rnnoise_create` and dropped once.
        unsafe { sys::rnnoise_destroy(self.0.as_ptr()) };
    }
}

/// The network and the dry/wet mix of one channel, at 48 kHz.
struct Core {
    state: State,
    /// The last two input frames. RNNoise's output is that far behind, so the
    /// dry signal it is mixed with has to be too.
    dry: [[f32; FRAME]; 2],
    oldest: usize,
    strength: f32,
    target: f32,
}

impl Core {
    fn frame(&mut self, input: &[f32; FRAME], out: &mut [f32; FRAME]) -> f32 {
        let scaled = input.map(|x| x * SCALE);
        let mut wet = [0.0; FRAME];
        let voice = self.state.process(&mut wet, &scaled);
        let dry = &mut self.dry[self.oldest];
        let step = (self.target - self.strength) / FRAME as f32;
        for (i, (out, (&dry, &wet))) in out.iter_mut().zip(dry.iter().zip(&wet)).enumerate() {
            let strength = self.strength + step * (i + 1) as f32;
            *out = dry + strength * (wet * (1.0 / SCALE) - dry);
        }
        dry.copy_from_slice(input);
        self.oldest ^= 1;
        self.strength = self.target;
        voice
    }

    /// Denoises a whole number of frames.
    fn frames(&mut self, input: &[f32], out: &mut [f32]) -> f32 {
        input
            .chunks_exact(FRAME)
            .zip(out.chunks_exact_mut(FRAME))
            .fold(0.0, |voice, (i, o)| {
                let (i, o) = (i.try_into(), o.try_into());
                self.frame(i.expect("a frame"), o.expect("a frame"))
                    .max(voice)
            })
    }
}

/// The conversion to 48 kHz and back, with the 48 kHz block on each side.
struct Resampling {
    up: Fft<f32>,
    down: Fft<f32>,
    input: Vec<f32>,
    out: Vec<f32>,
}

impl Resampling {
    fn new(rate: usize, block: usize, wide: usize) -> Self {
        let resampler = |from, to, chunk| {
            Fft::<f32>::new(from, to, chunk, 1, FixedSync::Both)
                .expect("the rates are not zero and the block fits them")
        };
        let up = resampler(rate, RATE, block);
        let down = resampler(RATE, rate, wide);
        assert_eq!(
            (up.input_frames_next(), up.output_frames_next()),
            (block, wide)
        );
        assert_eq!(
            (down.input_frames_next(), down.output_frames_next()),
            (wide, block)
        );
        Resampling {
            up,
            down,
            input: vec![0.0; wide],
            out: vec![0.0; wide],
        }
    }

    /// Delay of both conversions, in frames at the device's rate, with the
    /// `inner` 48 kHz frames between them.
    fn delay(&self, rate: usize, inner: usize) -> usize {
        let at_48k = self.up.output_delay() + inner;
        (at_48k * rate + RATE / 2) / RATE + self.down.output_delay()
    }
}

fn resample(resampler: &mut Fft<f32>, input: &[f32], out: &mut [f32]) {
    let frames = out.len();
    let input = InterleavedSlice::new(input, 1, input.len()).expect("one channel");
    let mut out = InterleavedSlice::new_mut(out, 1, frames).expect("one channel");
    resampler
        .process_into_buffer(&input, &mut out, None)
        .expect("the buffers have the resampler's fixed sizes");
}

struct Channel {
    core: Core,
    /// The block being gathered and the one being played.
    input: Vec<f32>,
    out: Vec<f32>,
    resampling: Option<Resampling>,
}

impl Channel {
    fn block(&mut self) -> f32 {
        match &mut self.resampling {
            None => self.core.frames(&self.input, &mut self.out),
            Some(r) => {
                resample(&mut r.up, &self.input, &mut r.input);
                let voice = self.core.frames(&r.input, &mut r.out);
                resample(&mut r.down, &r.out, &mut self.out);
                voice
            }
        }
    }
}

/// RNNoise over a fixed number of channels at a fixed rate.
pub struct Denoiser {
    channels: Vec<Channel>,
    block: usize,
    /// Frames of the current block gathered so far.
    filled: usize,
    latency: usize,
    voice: f32,
}

impl Denoiser {
    /// Builds the states and buffers for `channels` channels at `rate` Hz,
    /// at full strength. Allocates, so call it outside the audio thread.
    pub fn new(rate: u32, channels: usize) -> Self {
        let rate = rate as usize;
        // The shortest duration that is a whole number of frames at both
        // rates: 10 ms, or a small multiple for rates such as 22 050 Hz.
        let frames = 100 / gcd(rate, 100);
        let (block, wide) = (frames * rate / 100, frames * FRAME);
        let channels: Vec<Channel> = (0..channels)
            .map(|_| Channel {
                core: Core {
                    state: State::new(),
                    dry: [[0.0; FRAME]; 2],
                    oldest: 0,
                    strength: 1.0,
                    target: 1.0,
                },
                input: vec![0.0; block],
                out: vec![0.0; block],
                resampling: (rate != RATE).then(|| Resampling::new(rate, block, wide)),
            })
            .collect();
        let latency = block
            + channels.first().map_or(0, |c| match &c.resampling {
                Some(r) => r.delay(rate, sys::DELAY),
                None => sys::DELAY,
            });
        Denoiser {
            channels,
            block,
            filled: 0,
            latency,
            voice: 0.0,
        }
    }

    /// Frames from input to output.
    pub fn latency(&self) -> usize {
        self.latency
    }

    /// Sets how much of the noise reduction `channel` gets, from 0 (the input,
    /// delayed) to 1. A change ramps over the next frame.
    pub fn set_strength(&mut self, channel: usize, strength: f32) {
        if let Some(channel) = self.channels.get_mut(channel) {
            channel.core.target = strength.clamp(0.0, 1.0);
        }
    }

    /// The highest probability of speech over the channels in the last block.
    pub fn voice(&self) -> f32 {
        self.voice
    }

    /// Denoises one buffer per channel in place, all of the same length.
    pub fn process(&mut self, buffers: &mut [&mut [f32]]) {
        let frames = buffers.first().map_or(0, |b| b.len());
        let mut done = 0;
        while done < frames {
            let n = (self.block - self.filled).min(frames - done);
            for (channel, buffer) in self.channels.iter_mut().zip(buffers.iter_mut()) {
                let buffer = &mut buffer[done..done + n];
                let input = &mut channel.input[self.filled..self.filled + n];
                for (input, &x) in input.iter_mut().zip(buffer.iter()) {
                    *input = if x.is_finite() {
                        x.clamp(-LIMIT, LIMIT)
                    } else {
                        0.0
                    };
                }
                buffer.copy_from_slice(&channel.out[self.filled..self.filled + n]);
            }
            done += n;
            self.filled += n;
            if self.filled == self.block {
                self.voice = self
                    .channels
                    .iter_mut()
                    .fold(0.0, |voice, c| c.block().max(voice));
                self.filled = 0;
            }
        }
    }
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}
