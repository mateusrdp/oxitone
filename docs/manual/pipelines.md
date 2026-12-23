# Output and input pipelines

[Back to the manual](../manual.md)

OxiTone has two independent pipelines. Each has its own switch, device, profile, channel groups and undo history.

| Pipeline | Path | On by default |
|---|---|---|
| Output | applications → **OxiTone Output** (virtual sink) → plugins → your output device | yes |
| Input | your microphone → plugins → **OxiTone Input** (virtual source) → applications | no |

## The Output and Input tabs

The **Output** and **Input** tabs at the top left choose which pipeline the window shows and edits. Everything below them (switch, device, profile, plugins, channel groups, curves, undo and redo) belongs to the selected tab.

## Turning a pipeline on and off

The switch at the top right turns the shown pipeline on or off. The text next to it says what is happening:

- **Processing**: the pipeline is on.
- **Off: audio plays directly to the device** (output) or **Off: apps record directly from the device** (input).

The [tray menu](tray.md) has an **Output** and an **Input** item that do the same, whichever tab the window shows.

### What happens when a pipeline is on

- OxiTone creates its virtual device and the equalizer node, links them to your device, and only then makes the virtual device the system default.
- WirePlumber moves your applications' streams to the new default. Desktop settings and `pavucontrol` show **OxiTone Output** (or **OxiTone Input**) as the default device.
- To change the device you hear or record with, use OxiTone's [device selector](devices.md), or pick the real device in your desktop's sound settings: OxiTone follows that choice and takes the default back.

### What happens when a pipeline is off

OxiTone hands the system default back to the device it was using and then removes its nodes. Applications play to, or record from, the device directly, with no processing. This is also what quitting does.

A pipeline that is off never changes the system default.

## Latency and processing

The equalizers add no latency: they are IIR filters processed in place within PipeWire's cycle. [Noise reduction](noise-reduction.md), the [limiter](limiter.md) and above all [stem removal](stem-removal.md) delay the sound while they are on, and OxiTone reports that delay to PipeWire. Changes to settings fade in over 10 ms, so moving a slider or switching a profile does not click.

The two pipelines can never feed each other: neither uses OxiTone's own nodes or a sink monitor as its device.

## The device status line

Next to the device selector, OxiTone shows where audio goes, for example *Playing to Speakers · 2 channels (FL,FR)* or *Recording from USB Microphone · 1 channel (MONO)*. Without any device it says *No output device* or *No input device*. The channel list is the device's layout, which the [channel groups](channel-groups.md) work with.
