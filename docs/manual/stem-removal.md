# Stem removal

[Back to the manual](../manual.md)

Stem removal takes instruments out of the music that is playing, so you can play or sing along: vocals, drums, bass, guitar, piano, or everything else ("other"). It uses the neural network [HTDemucs](https://github.com/adefossez/demucs) (the six-stem version), and runs on your graphics card or, with a longer delay, on the processor.

It is on the Output tab only, first in the chain, and off until you switch it on. While it is off nothing is loaded, and switching it off frees the engine. With Vulkan, Nvidia's driver keeps about 1 GB of graphics memory until OxiTone quits.

## The first start

1. Select **Stem removal** on the Output tab and click **Download**. The model (55 MB) comes from its author's page on huggingface.co and is checked after the download. It is not part of OxiTone: its licence is unclear and probably does not allow commercial use.
2. Choose the **engine**.
3. Switch the plugin on. The first start with a window length tunes the engine to your card: up to 9 minutes on CUDA, up to 2 minutes on Vulkan. Later starts take seconds. The music plays unchanged meanwhile.
4. Raise the sliders of the instruments you want to remove.

## Controls

- **Remove**: how much of each instrument is taken away, from 0 to 100 %. Changes are heard after the delay, at most.
- **Engine**: see below.
- **Advanced** shows the rest:
  - **Window** (2, 3, 5 or 7.8 s): how much music the network looks at in one pass. Longer can sound better and takes more work.
  - **Shifts** (1 to 4): how often each passage is separated, slightly displaced each time, and averaged. Every shift costs as much as the first.
  - **Hop**: how much new music comes with each pass. A shorter hop means a shorter delay and more work.
  - **Calibrate** measures your computer while music plays and sets the shortest hop that it can keep up with.
  - **Lookahead**: how much music after a passage the network hears before that passage is played. More can sound better and adds to the delay.
  - **Crossfade**: how one pass blends into the next, inside the lookahead.

## Delay

The network needs to hear ahead, so the music is delayed by about half a second to two seconds; the delay is shown at the top right and changes with the settings. OxiTone reports it to PipeWire, so players that take it into account keep video in step. For live sound, such as calls or games, switch the plugin off: then it adds no delay.

When you switch it on, the last moment of the music is heard a second time, because the delayed music takes over from the live music. When you switch it off, that much is skipped.

## Engines

| Engine | Needs | Usual delay (stereo) | Notes |
|---|---|---|---|
| CUDA | An Nvidia card and Nvidia's CUDA toolkit | 600 ms | Offered only where the toolkit is found. Its results differ very slightly (by up to 0.003) from the original program's |
| Vulkan | A graphics card with a Vulkan driver | 1030 ms | Tested on one Nvidia card only. **AMD and Intel cards are untested**: they may work. An engine that calculates wrongly is refused |
| CPU | A fast processor | 1960 ms | Keeps several cores busy |

## Status

| It says | Meaning |
|---|---|
| The model is missing | Click **Download** |
| Loading | The engine is starting |
| Settling | Vulkan only: for the first 15 seconds of music or so, the card is not at its full speed yet |
| Running | Instruments are being removed |
| Too slow for this hop | The engine does not always finish in time, and the original comes through when it does not. **Use this hop** sets one that fits |
| Failed | With the reason, such as a missing driver or full graphics memory. **Try again** starts the engine once more |

The original plays in every state but Running. If an engine keeps failing for lack of memory, close other programs that use the graphics card, or choose a shorter window.

## Channels

All channels are processed: front left with front right, each other left and right pair together, and single channels such as the centre on their own. Every pair is a separation of its own, so 5.1 costs four times as much as stereo. Its hop is four times as long, and the delay grows to about 1.9 s on CUDA, 3.6 s on Vulkan and 7.3 s on the CPU.

With [channel groups](channel-groups.md) split, each group has its own amounts. The engine and the advanced settings are shared by all channels.

## Files

The model is in `~/.local/share/oxitone/models`, and what the engines have tuned and compiled in `~/.cache/oxitone/stems`. You can delete the second folder at any time; the next start then takes minutes again.
