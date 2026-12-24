# Recorder

[Back to the manual](../manual.md)

The recorder saves what is played to a file: WAV, FLAC, MP3 or Ogg Vorbis. It is on the Output tab only, at the end of the plugin list, and does not change the sound.

## Recording

Select **Recorder** in the plugin list and press **Record**. The line above shows the time and the file. **Stop** completes the file. Closing the window does not stop a recording, and quitting OxiTone completes it.

The files are named after the date and time, for example `OxiTone 2026-12-24 15-30-12.flac`. An existing file is never replaced.

While no application plays anything and the input is not included, PipeWire pauses the output, and the recording pauses with it. Silence that an application plays, such as the end of a song, is recorded.

## What is recorded

- **The sound at the recorder's place in the list.** At the end, that is what you hear, with every plugin applied. [Move it up](plugins.md#changing-the-order) to leave out the plugins below it; at the top it records the original.
- **With OxiTone Output's volume.** The [volume](volume.md) applies before the plugins, so a low volume makes a quiet recording. For a full level, turn OxiTone Output up and your amplifier down. The device's own volume plays no part.
- **All channels.** MP3 has two at most: surround is mixed down, without the subwoofer channel.

## Including the input

Tick **Include the input** to mix in what applications get from OxiTone Input: your microphone, with the plugins of the Input tab. While the input is off, it is the microphone as it is.

- The microphone runs while the recording does, and stops with it. You do not hear it.
- **OxiTone Input's volume** sets how loud it is in the recording.
- The recording does not pause when no application plays anything.
- A mono microphone goes to both sides. In a surround recording, the input goes to the front left and right.
- Music and voice together can be louder than a file can hold, so loud moments of the mix are held at −1 dB. A recording without the input is not touched.
- With speakers, the microphone picks up the music a second time. Headphones prevent that.

## Format and quality

| Format | Quality | Channels |
|---|---|---|
| WAV | 16 or 24 bits, or 32 bits floating point | any number |
| FLAC (default) | 16 or 24 bits (default 24), without loss | up to 8 |
| MP3 | 128 to 320 kbit/s (default 256), constant | 2 |
| Ogg Vorbis | about 128 to 320 kbit/s in stereo (default 256), varying with the music | up to 255 |

- A file has the sample rate of the output. MP3 only has 32, 44.1 and 48 kHz, so other rates are converted.
- Peaks above 0 dB are cut off in every format but floating point WAV. The [limiter](limiter.md) prevents them.
- 16-bit files are dithered.
- WAV files can be longer than 4 GiB. They are then RF64 files, which some older programs cannot open.

Changes count from the next recording on. The settings are part of the [profile](profiles.md) and hold for all [channel groups](channel-groups.md).

**Folder** is where the files go: `OxiTone` in your music folder, unless you choose another.

## When a recording ends or splits

- A file has one sample rate and one channel layout. If either changes, for example with another device, the recording goes on in a second file. Another microphone during a recording does not split it.
- Switching the recorder or the output off ends the recording. So does a profile in which the recorder is off.
- If the disk is full or fails, the message says so, and what was written so far stays.
- If the disk stalls for more than about four seconds, the missing part is silent, and the view says how much it is.
- A recording cut off by a crash or a power failure can still be played, without its last seconds.

## Load

Recording adds no delay. Encoding runs apart from the audio, and takes 1 to 3 % of one processor core in stereo, depending on the format.
