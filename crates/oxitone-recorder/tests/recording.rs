//! Recordings made through real chains, read back.

use std::fs::{self, File};
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use flac_codec::decode::{FlacSampleReader, Metadata};
use oxitone_core::{
    Chain, ChainController, ChannelLayout, Meters, PipelineKind, Profile, Registry,
};
use oxitone_dsp::GraphicSettings;
use oxitone_recorder::{
    Bitrate, Depth, Format, Progress, Recorder, RecorderPlugin, RecorderSettings, Status,
};
use tempfile::TempDir;
use vorbis_rs::VorbisDecoder;

const RATE: u32 = 48_000;
const BLOCK: usize = 480;

/// An output pipeline with the recorder last, and its audio thread.
struct Rig {
    folder: TempDir,
    recorder: Arc<Recorder>,
    changes: Receiver<()>,
    registry: Arc<Registry>,
    controller: ChainController,
    chain: Box<Chain>,
    layout: ChannelLayout,
    position: usize,
}

impl Rig {
    fn new(layout: &str, settings: RecorderSettings) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let (changed, changes) = channel();
        let recorder = Recorder::new(folder.path().join("new/folder"), move || {
            _ = changed.send(());
        });
        let mut registry = Registry::builtin();
        registry.register(RecorderPlugin::new(recorder.clone()));
        registry.place_last(PipelineKind::Output, RecorderPlugin::INFO.id);
        registry.set_default_settings(PipelineKind::Output, RecorderPlugin::INFO.id, settings);
        let registry = Arc::new(registry);
        let mut controller = ChainController::new(
            registry.clone(),
            PipelineKind::Output,
            Meters::new(registry.len()),
            Profile::flat(),
        );
        let layout = ChannelLayout::parse(layout);
        let chain = controller.build(f64::from(RATE), BLOCK, &layout);
        Self {
            folder,
            recorder,
            changes,
            registry,
            controller,
            chain,
            layout,
            position: 0,
        }
    }

    /// Plays whole blocks of [`signal`].
    fn play(&mut self, blocks: usize) {
        for _ in 0..blocks {
            let mut channels: Vec<Vec<f32>> = (0..self.layout.channels())
                .map(|c| (0..BLOCK).map(|n| signal(c, self.position + n)).collect())
                .collect();
            let mut slices: Vec<&mut [f32]> = channels.iter_mut().map(Vec::as_mut_slice).collect();
            self.chain.process(&mut slices);
            _ = self.chain.take_finished();
            self.position += BLOCK;
        }
    }

    fn replace_chain(&mut self, mut chain: Box<Chain>) {
        std::mem::swap(&mut self.chain, &mut chain);
        _ = self.chain.adopt(chain);
    }

    fn wait_for(&self, wanted: impl Fn(&Status) -> bool) -> Status {
        loop {
            let status = self.recorder.status();
            if wanted(&status) {
                return status;
            }
            self.changes.recv().unwrap();
        }
    }

    fn stop(&self) -> Progress {
        self.recorder.stop();
        match self.wait_for(|status| !matches!(status, Status::Saving)) {
            Status::Saved(progress) => progress,
            other => panic!("{other:?}"),
        }
    }

    fn files(&self) -> Vec<PathBuf> {
        let folder = self.recorder.folder(&RecorderSettings::default());
        let entries = fs::read_dir(folder).into_iter().flatten();
        let mut files: Vec<_> = entries.map(|entry| entry.unwrap().path()).collect();
        files.sort();
        files
    }
}

/// A sine of its own frequency and level for each channel.
fn signal(channel: usize, n: usize) -> f32 {
    let frequency = 200.0 * (channel + 1) as f32;
    let phase = n as f32 * frequency / RATE as f32;
    0.4 / (channel + 1) as f32 * (phase.fract() * std::f32::consts::TAU).sin()
}

fn settings(format: Format) -> RecorderSettings {
    RecorderSettings {
        format,
        ..RecorderSettings::default()
    }
}

fn number<const N: usize>(bytes: &[u8]) -> u64 {
    bytes[..N]
        .iter()
        .rev()
        .fold(0, |n, b| n << 8 | u64::from(*b))
}

/// The samples of a float WAV file, interleaved.
fn read_wav(path: &PathBuf) -> Vec<f32> {
    let bytes = fs::read(path).unwrap();
    assert_eq!(&bytes[..4], b"RIFF");
    assert_eq!(number::<4>(&bytes[4..]) as usize, bytes.len() - 8);
    assert_eq!(&bytes[108..112], b"data");
    assert_eq!(number::<4>(&bytes[112..]) as usize, bytes.len() - 116);
    let samples = bytes[116..].as_chunks::<4>().0;
    samples.iter().map(|s| f32::from_le_bytes(*s)).collect()
}

/// Mean power of `samples` against the difference to `signal`, in dB.
fn accuracy_db(samples: &[f32], expected: impl Fn(usize) -> f32) -> f64 {
    let (mut power, mut error) = (0.0, 0.0);
    for (n, sample) in samples.iter().enumerate() {
        let expected = f64::from(expected(n));
        power += expected * expected;
        error += (f64::from(*sample) - expected).powi(2);
    }
    10.0 * (power / error).log10()
}

#[test]
fn a_float_wav_file_is_exact_and_the_audio_is_untouched() {
    let settings = RecorderSettings {
        depth: Depth::Float32,
        ..settings(Format::Wav)
    };
    let mut rig = Rig::new("FL,FR", settings);
    rig.play(3);
    rig.recorder.start();
    rig.play(200);
    let saved = rig.stop();
    // What is played after the stop is not in it.
    rig.play(5);
    assert_eq!((saved.seconds, saved.lost_seconds), (2.0, 0.0));
    let samples = read_wav(&saved.file);
    assert_eq!(samples.len(), 2 * 200 * BLOCK);
    for (n, frame) in samples.as_chunks::<2>().0.iter().enumerate() {
        assert_eq!(
            *frame,
            [0, 1].map(|c| signal(c, 3 * BLOCK + n)),
            "frame {n}"
        );
    }
}

#[test]
fn a_flac_file_holds_every_channel_in_its_place() {
    let mut rig = Rig::new("FL,FR,RL,RR,FC,LFE", settings(Format::Flac));
    rig.recorder.start();
    rig.play(150);
    let saved = rig.stop();
    let file = BufReader::new(File::open(&saved.file).unwrap());
    let mut reader = FlacSampleReader::new(file).unwrap();
    assert_eq!((reader.channel_count(), reader.bits_per_sample()), (6, 24));
    assert_eq!(reader.sample_rate(), RATE);
    assert_eq!(reader.total_samples(), Some(150 * BLOCK as u64));
    let mut samples = Vec::new();
    reader.read_to_end(&mut samples).unwrap();
    // FL, FR, FC, LFE, RL, RR.
    for (frame, n) in samples.as_chunks::<6>().0.iter().zip(0..) {
        for (sample, channel) in frame.iter().zip([0, 1, 4, 5, 2, 3]) {
            let expected = signal(channel, n) * 8_388_608.0;
            assert!((*sample as f32 - expected).abs() <= 1.0);
        }
    }
}

#[test]
fn an_ogg_file_sounds_like_what_was_played() {
    let mut rig = Rig::new("FL,FR,FC,LFE,RL,RR", settings(Format::Ogg));
    rig.recorder.start();
    rig.play(200);
    let saved = rig.stop();
    let mut decoder = VorbisDecoder::new(File::open(&saved.file).unwrap()).unwrap();
    let mut channels = vec![Vec::new(); 6];
    while let Some(block) = decoder.decode_audio_block().unwrap() {
        for (channel, samples) in channels.iter_mut().zip(block.samples()) {
            channel.extend_from_slice(samples);
        }
    }
    // FL, FC, FR, RL, RR, LFE. Vorbis filters most of the LFE away.
    for (samples, channel) in channels.iter().zip([0, 2, 1, 4, 5]) {
        assert_eq!(samples.len(), 200 * BLOCK);
        let accuracy = accuracy_db(samples, |n| signal(channel, n));
        assert!(accuracy > 20.0, "channel {channel}: {accuracy:.1} dB");
    }
}

#[test]
fn an_mp3_file_has_the_bit_rate_and_the_length() {
    let settings = RecorderSettings {
        bitrate: Bitrate::Kbps192,
        ..settings(Format::Mp3)
    };
    let mut rig = Rig::new("FL,FR", settings);
    rig.recorder.start();
    rig.play(200);
    let saved = rig.stop();
    let bytes = fs::read(&saved.file).unwrap();
    // MPEG 1 Layer III, 192 kbit/s, 48 kHz.
    assert_eq!(
        (bytes[0], bytes[1] & 0xfe, bytes[2] & 0xfc),
        (0xff, 0xfa, 0xb4)
    );
    let tag = bytes.windows(4).position(|w| w == b"Info").unwrap();
    let frames = u32::from_be_bytes(bytes[tag + 8..tag + 12].try_into().unwrap());
    // 1152 samples each, plus the encoder's delay and padding.
    let expected = (200 * BLOCK as u32).div_ceil(1152);
    assert!(
        (expected..expected + 3).contains(&frames),
        "{frames} frames"
    );
    assert_eq!(bytes.len(), (frames as usize + 1) * 576);
}

#[test]
fn a_new_order_goes_on_in_the_same_file_without_a_gap() {
    let settings = RecorderSettings {
        depth: Depth::Float32,
        ..settings(Format::Wav)
    };
    let mut rig = Rig::new("FL,FR", settings);
    rig.recorder.start();
    rig.play(50);
    let mut profile = rig.controller.profile().clone();
    profile.move_plugin(&rig.registry, PipelineKind::Output, 0, 1);
    let chain = rig.controller.set_profile(profile).expect("a new chain");
    rig.replace_chain(chain);
    rig.play(50);
    let saved = rig.stop();
    let samples = read_wav(&saved.file);
    assert_eq!(samples.len(), 2 * 100 * BLOCK);
    for (n, frame) in samples.as_chunks::<2>().0.iter().enumerate() {
        assert!((frame[0] - signal(0, n)).abs() < 1e-6, "frame {n}");
    }
}

#[test]
fn moving_the_recorder_fades_to_what_is_there() {
    let settings = RecorderSettings {
        depth: Depth::Float32,
        ..settings(Format::Wav)
    };
    let mut rig = Rig::new("FL,FR", settings);
    let quiet = GraphicSettings {
        preamp_db: -20.0,
        ..GraphicSettings::default()
    };
    let mut profile = Profile::flat();
    profile
        .set_group_settings(&rig.registry, "graphic_eq", "all", Box::new(quiet))
        .unwrap();
    assert!(rig.controller.set_profile(profile.clone()).is_none());
    // Lets the preamp fade in.
    rig.play(5);
    rig.recorder.start();
    rig.play(50);
    let last = profile
        .chain_order(&rig.registry, PipelineKind::Output)
        .len()
        - 1;
    profile.move_plugin(&rig.registry, PipelineKind::Output, last, 0);
    let chain = rig.controller.set_profile(profile).expect("a new chain");
    rig.replace_chain(chain);
    rig.play(50);
    let samples = read_wav(&rig.stop().file);
    let left: Vec<f32> = samples.iter().step_by(2).copied().collect();
    let accuracy = |range: std::ops::Range<usize>, gain: f32| {
        accuracy_db(&left[range.clone()], |n| {
            gain * signal(0, 5 * BLOCK + range.start + n)
        })
    };
    assert!(accuracy(0..50 * BLOCK, 0.1) > 60.0);
    assert!(accuracy(65 * BLOCK..100 * BLOCK, 1.0) > 60.0);
    // The steepest that the louder sine gets, and the fade on top.
    let steepest = 0.4 * std::f32::consts::TAU * 200.0 / RATE as f32 + 0.4 / 480.0;
    assert!(
        left.windows(2)
            .all(|pair| (pair[1] - pair[0]).abs() <= steepest * 1.01)
    );
}

#[test]
fn the_input_is_mixed_in_at_the_time_it_was_heard() {
    let settings = RecorderSettings {
        depth: Depth::Float32,
        include_input: true,
        ..settings(Format::Wav)
    };
    let mut rig = Rig::new("FL,FR,FC", settings);
    assert!(!rig.recorder.wants_input());
    rig.recorder.start();
    assert!(rig.recorder.wants_input());
    // The microphone starts later than the output.
    rig.play(10);
    let mut microphone = rig.recorder.input_processor(&ChannelLayout::parse("MONO"));
    let mut speak = |level: f32| {
        let mut voice = [level; BLOCK];
        microphone.process(&mut [&mut voice]);
    };
    for _ in 0..20 {
        rig.play(1);
        speak(0.25);
    }
    // Without a block of the output there is nothing to add to.
    speak(9.0);
    rig.play(5);
    let samples = read_wav(&rig.stop().file);
    assert_eq!(samples.len(), 3 * 35 * BLOCK);
    for (n, frame) in samples.as_chunks::<3>().0.iter().enumerate() {
        let voice = match n / BLOCK {
            10..30 => 0.25,
            _ => 0.0,
        };
        let expected = [signal(0, n) + voice, signal(1, n) + voice, signal(2, n)];
        assert_eq!(*frame, expected, "frame {n}");
    }
    assert!(!rig.recorder.wants_input());
}

#[test]
fn a_new_rate_goes_on_in_another_file() {
    let mut rig = Rig::new("FL,FR", settings(Format::Flac));
    rig.recorder.start();
    rig.play(100);
    let layout = rig.layout.clone();
    let chain = rig.controller.build(96_000.0, BLOCK, &layout);
    rig.replace_chain(chain);
    rig.play(100);
    assert!(rig.recorder.is_recording());
    rig.recorder.finish();
    let mut lengths: Vec<_> = (rig.files().iter())
        .map(|path| {
            let reader = FlacSampleReader::new(BufReader::new(File::open(path).unwrap())).unwrap();
            (reader.sample_rate(), reader.total_samples().unwrap())
        })
        .collect();
    lengths.sort();
    assert_eq!(lengths, [(48_000, 48_000), (96_000, 48_000)]);
}

#[test]
fn bypassing_ends_the_recording_and_so_does_the_end_of_the_pipeline() {
    let mut rig = Rig::new("FL,FR", settings(Format::Wav));
    rig.recorder.start();
    rig.play(10);
    let on = rig.controller.profile().clone();
    let mut off = on.clone();
    off.set_bypassed(&rig.registry, RecorderPlugin::INFO.id, true)
        .unwrap();
    assert!(rig.controller.set_profile(off).is_none());
    rig.wait_for(|status| matches!(status, Status::Saved(_)));
    assert!(!rig.recorder.is_ready());
    rig.recorder.start();
    assert!(!rig.recorder.is_recording());

    assert!(rig.controller.set_profile(on).is_none());
    assert!(rig.recorder.is_ready());
    rig.recorder.start();
    rig.play(10);
    rig.controller.release();
    assert!(!rig.recorder.is_ready());
    rig.recorder.finish();
    assert_eq!(rig.files().len(), 2);
}

#[test]
fn a_recording_of_nothing_leaves_no_file() {
    for format in Format::ALL {
        let rig = Rig::new("FL,FR", settings(format));
        rig.recorder.start();
        rig.wait_for(|status| matches!(status, Status::Recording(Some(_))));
        assert_eq!(rig.files().len(), 1);
        rig.recorder.finish();
        assert_eq!(rig.recorder.status(), Status::Empty);
        assert_eq!(rig.files().len(), 0);
    }
}

#[test]
fn what_cannot_be_written_is_reported_and_can_be_tried_again() {
    let positions: Vec<String> = (0..10).map(|n| format!("AUX{n}")).collect();
    let mut rig = Rig::new(&positions.join(","), settings(Format::Flac));
    rig.recorder.start();
    let status = rig.wait_for(|status| matches!(status, Status::Failed(_)));
    assert!(matches!(status, Status::Failed(reason) if reason.contains("up to 8 channels")));
    assert!(!rig.recorder.is_recording());
    rig.play(1);

    let blocked = rig.folder.path().join("a file");
    fs::write(&blocked, "").unwrap();
    let settings = RecorderSettings {
        folder: Some(blocked.to_str().unwrap().into()),
        ..settings(Format::Wav)
    };
    let mut profile = rig.controller.profile().clone();
    let id = RecorderPlugin::INFO.id;
    profile
        .set_group_settings(&rig.registry, id, "all", Box::new(settings))
        .unwrap();
    assert!(rig.controller.set_profile(profile).is_none());
    rig.recorder.start();
    let status = rig.wait_for(|status| matches!(status, Status::Failed(_)));
    assert!(matches!(status, Status::Failed(reason) if reason.contains("exists")));
}

#[test]
fn settings_survive_a_profile_and_a_foreign_depth_is_replaced() {
    let settings = RecorderSettings {
        format: Format::Flac,
        depth: Depth::Float32,
        bitrate: Bitrate::Kbps320,
        include_input: true,
        folder: Some("/music".into()),
    };
    let json = serde_json::to_string(&settings).unwrap();
    assert_eq!(
        serde_json::from_str::<RecorderSettings>(&json).unwrap(),
        settings
    );
    assert_eq!(settings.effective_depth(), Depth::Int24);
}
