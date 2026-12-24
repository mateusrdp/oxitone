//! What the user sets, stored in the profile.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Wav,
    #[default]
    Flac,
    Mp3,
    Ogg,
}

impl Format {
    pub const ALL: [Format; 4] = [Format::Wav, Format::Flac, Format::Mp3, Format::Ogg];

    pub fn extension(self) -> &'static str {
        match self {
            Format::Wav => "wav",
            Format::Flac => "flac",
            Format::Mp3 => "mp3",
            Format::Ogg => "ogg",
        }
    }

    /// The sample formats it can store. None if it is lossy.
    pub fn depths(self) -> &'static [Depth] {
        match self {
            Format::Wav => &[Depth::Int16, Depth::Int24, Depth::Float32],
            Format::Flac => &[Depth::Int16, Depth::Int24],
            Format::Mp3 | Format::Ogg => &[],
        }
    }
}

/// The sample format of a lossless file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Depth {
    Int16,
    #[default]
    Int24,
    Float32,
}

impl Depth {
    pub fn bits(self) -> u16 {
        match self {
            Depth::Int16 => 16,
            Depth::Int24 => 24,
            Depth::Float32 => 32,
        }
    }
}

/// The bit rate of a lossy file: constant for MP3, and what stereo takes on
/// average for Ogg Vorbis.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bitrate {
    Kbps128,
    Kbps192,
    #[default]
    Kbps256,
    Kbps320,
}

impl Bitrate {
    pub const ALL: [Bitrate; 4] = [
        Bitrate::Kbps128,
        Bitrate::Kbps192,
        Bitrate::Kbps256,
        Bitrate::Kbps320,
    ];

    pub fn kbps(self) -> u32 {
        match self {
            Bitrate::Kbps128 => 128,
            Bitrate::Kbps192 => 192,
            Bitrate::Kbps256 => 256,
            Bitrate::Kbps320 => 320,
        }
    }
}

/// There is one file for all channels, so the first channel group's settings
/// count.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecorderSettings {
    pub format: Format,
    pub depth: Depth,
    pub bitrate: Bitrate,
    /// Whether what the input pipeline gives to applications is mixed in.
    pub include_input: bool,
    /// `None` is the recorder's default folder.
    pub folder: Option<String>,
}

impl RecorderSettings {
    /// The sample format a lossless file gets. The one set is kept for a
    /// format that has it.
    pub fn effective_depth(&self) -> Depth {
        match self.format.depths().contains(&self.depth) {
            true => self.depth,
            false => Depth::default(),
        }
    }
}
