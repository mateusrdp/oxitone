# Volume

[Back to the manual](../manual.md)

## Output

While the output pipeline is on, **OxiTone Output**'s volume is the master volume. Your desktop's volume slider and media keys change it, because OxiTone Output is the default device.

- When the pipeline turns on, OxiTone Output starts at the device's volume, so the level does not jump.
- A given volume sounds the same as the device at that volume without OxiTone. OxiTone cancels the device's own volume inside its processing; it does not change the device's volume setting.
- When the device changes layout (for example after a card profile change), OxiTone re-creates OxiTone Output with the volume it had.
- When the pipeline turns off, the device's own volume applies again, as you left it.

If you change the device's volume directly (for example in `pavucontrol`), OxiTone compensates for it, so only OxiTone Output's volume changes what you hear.

## Input

**OxiTone Input** has its own volume, which applies on top of the microphone's. Recording applications see OxiTone Input and change its volume. The microphone's own volume (input gain) still applies before the equalizers.

## Preamps

Each equalizer has a preamp that changes the level of the processed signal. The built-in profiles set the preamps so that they change the tone but not the overall loudness. If a boost makes audio distort, lower the preamp of that equalizer; see [Graphic EQ](graphic-eq.md#preamp) and [Parametric EQ](parametric-eq.md#preamp).
