# Plugins and bypass

[Back to the manual](../manual.md)

Each pipeline runs a chain of plugins, one after the other, from the top of the **Plugins** list to the bottom:

- [Stem removal](stem-removal.md) (output only)
- [Graphic EQ](graphic-eq.md)
- [Parametric EQ](parametric-eq.md)
- [Noise reduction](noise-reduction.md) (input only)
- [Noise gate](noise-gate.md) (input only)
- [Bass enhancer](bass-enhancer.md) (output only)
- [Auto gain](auto-gain.md)
- [Compressor](compressor.md)
- [Limiter](limiter.md)
- [Recorder](recorder.md) (output only)

Click a plugin's name, or reach it with Tab and press Space, to show its controls and its response curve on the right.

## Changing the order

Drag a plugin up or down the list to change which one processes the audio first. The other plugins move aside while you drag, and the plugin drops into place when you let go. The change is smooth: there is no click or gap in the audio.

The order is saved in the profile, so each profile can have its own, and it can be [undone](undo-redo.md). A new profile starts in the default order (on the output: Stem removal, Graphic EQ, Parametric EQ, Bass enhancer, Auto gain, Compressor, Limiter, Recorder; on the input: Noise reduction, Noise gate, Graphic EQ, Parametric EQ, Auto gain, Compressor, Limiter).

For the two equalizers the order makes no audible difference, because their effects simply add up. It matters for effects whose result depends on the level they receive, such as compressors and limiters.

## Bypass

The switch next to each plugin turns it on or off. A plugin that is off (bypassed) passes audio through unchanged and costs no processing. Its name is dimmed, and its curve no longer counts towards the combined response.

Switching fades over 10 ms, so it does not click. [Stem removal](stem-removal.md) delays the audio while it is on, so switching it repeats or skips a moment of the music. Bypass is stored in the profile and can be [undone](undo-redo.md).

The [recorder](recorder.md) is on by default, but does nothing until you press **Record**. Switching it off ends a recording.

By default the graphic EQ is on and the parametric EQ is bypassed. Turn on the one you want to use, or both: their effects add up.

## Hiding disabled plugins

Tick **Hide disabled** above the list to show only the plugins that are on. The plugin you have selected stays in the list even if you switch it off, so it doesn't disappear while you work on it; it goes once you select another plugin. Untick the box to see every plugin again. The setting applies to both tabs and is remembered.

When OxiTone starts, and when you switch profiles or between Output and Input, the first plugin that is on is selected. If all are off, none is.

## Using both equalizers

You can, for example, set a broad tone with the graphic EQ and fix a few narrow resonances with the parametric EQ. The grey line in the curve view is the combined response of every plugin that is on; see [Response curves](response-curves.md).
