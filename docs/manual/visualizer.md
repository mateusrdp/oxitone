# Visualizer

[Back to the manual](../manual.md)

The strip at the top of the window shows what OxiTone sends out, after the last plugin: to your device on the **Output** tab, to your applications on the **Input** tab. It stays in place whichever plugin you select.

- The **bars** are the spectrum, from 25 Hz on the left to 20 kHz on the right. The higher a bar, the louder that part of the sound.
- The **white waveform** over them is the last 8 seconds, with the present at the right edge.
- The **red lines** mark full scale. A waveform that crosses them clips, which sounds distorted.

## Colours

The colours tell how close the sound is to clipping. The tallest bar has the colour of the sound's peak, and lower ones are greener by as much as they are quieter:

| Colour | Peak |
|---|---|
| Green | below −18 dB |
| Yellow | about −8 dB |
| Orange | about −3 dB |
| Red | at full scale or above it |

If red shows often, lower the preamp of an equalizer, or turn on the [limiter](limiter.md).

With several channels, the loudest one counts at each frequency and for the peak, because each clips on its own.

## Showing, hiding and resizing

- **Visualizer**, at the top right of the window, shows or hides it.
- Drag the handle under it to change its height. With the keyboard, reach the handle with Tab and use the up and down arrows.

It takes only the space that the rest of the window can spare, so make the window taller for a taller visualizer. Both choices are kept for the next start.

It moves only while audio flows. While it is hidden, or the window is closed or minimised, it takes no processor time.
