# Compressor

[Back to the manual](../manual.md)

The compressor turns loud passages down and brings the rest up, so dialogue and effects, or a whole film at night, stay closer in level. It is on both tabs, between [auto gain](auto-gain.md) and the [limiter](limiter.md). On a new installation the Movie and Voice output profiles and the Microphone input profile have it on. On the Input tab its sidechain high-pass starts at 100 Hz instead of 80 Hz.

## Amount

**Light**, **Medium** (default) or **Strong** sets how much the loud and quiet parts are evened out. **Custom** appears when the threshold, ratio or knee has been changed by hand.

The graph shows the level going out for each level going in, with a dot at the current one. The bar shows how far the sound is being turned down.

## Controls under Advanced

- **Threshold** is the level above which the sound is turned down.
- **Ratio** is how strongly: at 3 : 1, 3 dB over the threshold comes out as 1 dB over.
- **Knee** rounds the corner at the threshold.
- **Attack** and **Release** are how fast the gain comes down and back up, as time constants.
- **Sidechain high-pass** makes the compressor ignore deep bass when judging the level, so bass does not pull everything down.
- **Detector** follows the loudness (**RMS**, default) or single peaks (**Peak**).
- **Make-up gain** raises the result. With **Auto make-up gain** on (default), a sound at −18 dBFS keeps its level.

Turn the limiter on with the compressor: the make-up gain can raise short peaks past full scale.

## Channels

Channels in one [group](channel-groups.md) share a gain, set by the loudest of them. A subwoofer channel is not listened to, but gets its group's gain. The graph and the bar show the first group.

## Volume

The threshold applies to the sound as it was before OxiTone's volume, so the compression is the same at every volume.
