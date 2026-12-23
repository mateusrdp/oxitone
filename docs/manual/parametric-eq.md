# Parametric EQ

[Back to the manual](../manual.md)

The parametric EQ has any number of bands. Each band is a filter with a type, a frequency, a gain and a Q (width). You can edit bands in the table below the curve, with the knobs, or directly on the curve.

In the built-in profiles the parametric EQ is bypassed. Turn it on with its switch in the [plugin list](plugins.md).

## Filter types

| Type | Effect | Uses gain |
|---|---|---|
| Bell | Boosts or cuts around the frequency; Q sets the width | yes |
| Low shelf | Boosts or cuts everything below the frequency; Q sets the slope | yes |
| High shelf | Boosts or cuts everything above the frequency | yes |
| Low pass | Removes everything above the frequency; Q shapes the corner | no |
| High pass | Removes everything below the frequency, for example rumble | no |
| Notch | Removes a narrow band, for example hum | no |
| Band pass | Keeps only a band around the frequency | no |
| All pass | Changes only the phase, not the level | no |

The gain controls are disabled for types that do not use gain.

Ranges: frequency 10 Hz to 22 kHz, gain ±24 dB, Q 0.1 to 40. Higher Q means a narrower band.

## Adding and removing bands

- **Add band** adds a 1 kHz bell at 0 dB.
- Double-click an empty spot on the curve to add a bell at that frequency and gain.
- **✕** at the end of a row removes that band. On the curve, right-click a band and choose **Delete**, or select it and press Delete or Backspace.

## The band table

Each row shows one band. The coloured dot matches the band's handle on the curve (grey while the band is off).

- **Type**: choose the filter type.
- **Frequency (Hz)**, **Gain (dB)** and **Q**: type a value, then press Enter or leave the field. An invalid entry goes back to the current value.
- **Gain and Q knobs**, next to their fields: drag up or scroll up to raise the value, drag down or scroll down to lower it. Pinch in on the Q knob (touchpad) to raise Q, out to lower it.
- **On**: turn a band off without deleting it.
- **Solo**: hear only the soloed bands. While any band that is on is soloed, the others are silent. Solo is a listening aid: it is saved with the profile but not exported.

Click a row to select its band for the keyboard controls below.

## Editing on the curve

Each band has a handle on the curve, at its frequency and gain (plus the preamp).

| Action | Effect |
|---|---|
| Drag a handle | Changes frequency (left and right) and gain (up and down) |
| Scroll over a handle | Changes Q, by 1.1× per notch |
| Pinch over a handle (touchpad) | Changes Q: pinch in to raise it, out to lower it |
| Double-click an empty spot | Adds a bell there |
| Right-click a handle | Menu with **Type**, **Enabled**, **Solo** and **Delete** |
| Click a handle | Selects the band |

A drag, a scroll or a pinch is one [undo](undo-redo.md) step.

## Keyboard

The keys act on the selected band, wherever in the view you last clicked, except while you are typing in a text field. On a knob, the arrow keys turn that knob.

| Key | Effect |
|---|---|
| Left / Right | Frequency down or up by 1/12 octave (Shift: 1/48 octave) |
| Up / Down | Gain up or down by 0.5 dB (Shift: 0.1 dB) |
| Page Up / Page Down | Q up or down by 1.1× |
| Delete / Backspace | Removes the band |

## Preamp

The **Preamp** slider changes the level of the parametric EQ's output by up to ±24 dB, in 0.1 dB steps. Lower it when boosts make audio distort. The band handles on the curve include it.

## Import and export

**Import…** and **Export…** read and write Equalizer APO / AutoEQ `ParametricEQ.txt` files; see [Equalizer APO and AutoEQ presets](equalizer-apo.md).
