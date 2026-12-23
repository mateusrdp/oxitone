# Stem removal

[Back to the manual](../manual.md)

Stem removal takes instruments out of the music that is playing, so you can play or sing along: vocals, drums, bass, guitar, piano, or everything else ("other"). It uses the neural network [HTDemucs](https://github.com/adefossez/demucs), with six or four stems, and runs on your graphics card or, with a longer delay, on the processor.

It is on the Output tab only, first in the chain, and off until you switch it on. While it is off nothing is loaded, and switching it off frees the engine. With Vulkan, Nvidia's driver keeps about 1 GB of graphics memory until OxiTone quits.

## The first start

1. Select **Stem removal** on the Output tab, choose the [model](#models), and click **Download**.
2. Choose the **engine**.
3. Switch the plugin on. The first start with each model and window length tunes the engine to your card: up to 9 minutes on CUDA, up to 2 minutes on Vulkan. Later starts take seconds. The music plays unchanged meanwhile. In the first minute after a first start on Vulkan, the original can come back for a second or two while the driver finishes its own work.
4. Raise the sliders of the instruments you want to remove.

## Models

| Model | Tells apart | Download | Author's page |
|---|---|---:|---|
| Six stems (`htdemucs_6s`, the default) | vocals, drums, bass, guitar, piano, other | 55 MB | [adefossez/HTDemucs-6s](https://huggingface.co/adefossez/HTDemucs-6s) |
| Four stems (`htdemucs`) | vocals, drums, bass, other | 84 MB | [adefossez/HTDemucs](https://huggingface.co/adefossez/HTDemucs) |

Each model is a download of its own, from its author's page, and is checked afterwards. Neither is part of OxiTone: their licence is unclear and probably does not allow commercial use.

With four stems, guitar and piano are part of other. Their sliders disappear, and their amounts are kept for when you go back to six stems.

Which one sounds better depends on what you remove. In a listening test by one person, six stems kept the guitars cleaner with the vocals removed, and four stems kept them much cleaner with drums and bass removed.

Four stems is **not necessarily lighter**. On the computer OxiTone was tested on (RTX 3080 Ti, Core i7-14700), a pass took 7 % longer than with six stems on the CPU, 14 % longer on Vulkan, and 17 % less on CUDA. To make stem removal lighter, choose a shorter window.

You can change the model while music plays. The other one is loaded in place of the first, and the original plays meanwhile.

## Controls

Point at the small **i** next to a control to see what it does and what it costs.

- **Remove**: how much of each instrument is taken away, from 0 to 100 %. To play along and still hear a hint of the original, try 85 to 90 %; at 70 % most of the instrument is still there. Changes are heard after the delay, at most. The amounts change neither the delay nor the load.
- **Model** and **Engine**: see above and below. Changing the engine sets the hop that suits it, and its window too, unless you chose another one.
- **Advanced** shows the settings that trade quality, delay and load against each other. They are the same for both models.

| Setting | What it is | More of it gives | More of it costs |
|---|---|---|---|
| **Window** (2, 3, 5 or 7.8 s) | How much music the network looks at in one pass | Quality: 7.8 s sounds a little more open and clear than 5 s, though a little more of a voice can stay; 3 and 2 s leave clearly more behind | Load, and delay if the hop has to grow with it |
| **Shifts** (1 to 4) | How often each passage is separated, slightly displaced each time, and averaged | Quality, a little on average; single instruments can get worse | Load: every shift takes as much work as the first. Delay, where the hop has to grow for it |
| **Hop** | How much new music comes with each pass | Less load. The quality hardly changes | Delay. A hop that is too short lets the original through when a pass is late |
| **Lookahead** | How much music after a passage the network hears before that passage is played | Quality where one pass meets the next | Delay, exactly as much as you add. No load |
| **Crossfade** | How long one pass takes to blend into the next, inside the lookahead | Less audible seams between passes | A trace of quality. No delay, no load |

- **Calibrate** measures your computer while music plays and sets the shortest hop that it can keep up with, plus a tenth to spare: nearly the least delay, at a high load. It takes 100 passes, which is 40 seconds of music on CUDA and 50 on Vulkan with the default hops.
- **Restore defaults** puts these five settings back to the best values found for the chosen engine and model. The amounts stay.

The defaults, for both models, are one shift, 0.1 s of lookahead, 0.05 s of crossfade, and these:

| Engine | Window | Hop |
|---|---:|---:|
| CUDA | 7.8 s | 0.4 s |
| Vulkan | 5 s | 0.5 s |
| CPU | 5 s | 1.05 s |

Profiles from before keep the window and hop that they were saved with. For CUDA's new defaults, click **Restore defaults**.

## Delay

The network needs to hear ahead, so the music is delayed by about one to two seconds with the defaults; the delay is shown at the top right and changes with the settings. OxiTone reports it to PipeWire, so players that take it into account keep video in step. For live sound, such as calls or games, switch the plugin off: then it adds no delay.

When you switch it on, the last moment of the music is heard a second time, because the delayed music takes over from the live music. When you switch it off, that much is skipped.

## Engines

| Engine | Needs | Usual delay (stereo) | Notes |
|---|---|---|---|
| CUDA | An Nvidia card and Nvidia's CUDA toolkit | 850 ms | Offered only where the toolkit is found. Its results differ very slightly (by up to 0.003) from the original program's |
| Vulkan | A graphics card with a Vulkan driver | 1030 ms | Tested on one card only, an Nvidia GeForce RTX 3080 Ti. **AMD, Intel and other Nvidia cards are untested**; see [below](#graphics-cards) |
| CPU | A fast processor | 1960 ms | Keeps several cores busy |

### Graphics cards

OxiTone has been tested on one graphics card, an Nvidia GeForce RTX 3080 Ti. Nobody has tried any other, so nobody knows whether stem removal works there. Trying does no harm to your music: the engine is checked before you hear it, and if it calculates wrongly or does not start, the original plays and the reason is shown. A graphics driver that hangs cannot be ruled out, so save your work before the first try. The CPU engine does not use the graphics card.

With such a card, OxiTone shows a warning with the card's name above the controls, before anything is loaded. **Use the CPU engine** next to it changes to the processor, which is the better tested way, though it was measured on one processor only and needs a fast one. You can also ignore the warning and go on. The same button appears when there is no usable card at all.

If you have another card, a report helps, whether it works or not: [Stem removal on graphics cards](../gpu-support.md) says how to make one.

On a computer with a separate and a built-in graphics card, Vulkan uses the separate one. To choose another, quit OxiTone and start it with the card's name:

```sh
CUBECL_WGPU_DEFAULT_DEVICE='IntegratedGpu(0)' oxitone    # the first built-in one
CUBECL_WGPU_DEFAULT_DEVICE='DiscreteGpu(1)' oxitone      # the second separate one
```

The log names the card in use.

## Status

| It says | Meaning |
|---|---|
| The six-stem or four-stem model is missing | Click **Download** |
| Loading | The engine is starting |
| Settling | Vulkan only: for the first 15 seconds of music or so, the card is not at its full speed yet |
| Running | Instruments are being removed |
| Too slow for this hop | The engine does not always finish in time, and the original comes through when it does not. **Use this hop** sets one that fits |
| Failed | With the reason, such as a missing driver or full graphics memory. **Try again** starts the engine once more. If it says that the engine gives wrong results on this machine, OxiTone has already tuned the engine again twice without success and will not try by itself any more: choose another engine. After a new graphics driver you can give it another chance: quit OxiTone, delete `~/.cache/oxitone/stems` and start again |

The original plays in every state but Running. If an engine keeps failing for lack of memory, close other programs that use the graphics card, or choose a shorter window.

## Channels

All channels are processed: front left with front right, each other left and right pair together, and single channels such as the centre on their own. Every pair is a separation of its own, so 5.1 costs four times as much as stereo. Its hop is four times as long, and the delay grows to about 2.9 s on CUDA, 3.6 s on Vulkan and 7.3 s on the CPU.

With [channel groups](channel-groups.md) split, each group has its own amounts. The engine and the advanced settings are shared by all channels.

## Files

The models are in `~/.local/share/oxitone/models`, as `htdemucs_6s.safetensors` and `htdemucs.safetensors`, and what the engines have tuned and compiled in `~/.cache/oxitone/stems`. You can delete the second folder at any time; the next start then takes minutes again. After an update from a version that kept one tuning for everything, each engine tunes itself once more for every model and window you use. That takes between 5 seconds and about two minutes each time, and the original plays meanwhile. If a model is reported as damaged, delete its file and download it again.
