# Graphic EQ

[Back to the manual](../manual.md)

The graphic EQ has 32 sliders at the standard 1/3-octave centres from 16 Hz to 20 kHz. Each slider boosts or cuts its band.

## Sliders

Drag a slider up to boost its band or down to cut it; values are rounded to 0.1 dB. The value is shown above the slider and the frequency below it. Each drag is one [undo](undo-redo.md) step. In a narrow window only every second frequency is written out.

What you set is what you get: neighbouring bands overlap, so OxiTone corrects the filters to make the response pass through each slider's value at its centre frequency, without bumps where adjacent sliders push the same way. The curve above the sliders shows the actual response.

At sample rates below 44.1 kHz, the highest bands cannot be realised and their sliders have no effect.

## Preamp

The **Pre** slider, left of the bands, changes the level by ±24 dB. Lower it when boosts make loud passages distort. The built-in profiles set it so that the curve does not change the overall loudness.

## Range

**Range ±dB** sets how far the sliders go, from ±3 to ±24 dB (default ±12). A smaller range gives finer control. Reducing the range limits sliders that are beyond it to the new range.

## Flatten

**Flatten** sets every band slider to 0 dB. It keeps the preamp and the range, and can be undone.
