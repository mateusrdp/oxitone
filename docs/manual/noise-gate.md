# Noise gate

[Back to the manual](../manual.md)

The noise gate turns your microphone down while you are not speaking, so fans, keyboards and room noise stay out of calls. It is on the Input tab only, after [noise reduction](noise-reduction.md), and it is off until you switch it on.

## Setting the threshold

The bar at the top shows the level of your microphone live. The orange marker is the **threshold**: the gate opens when the level reaches it. Drag the marker, or click on the bar, or use the left and right arrow keys (Shift for bigger steps).

1. Stay quiet and watch the bar. That is your room noise.
2. Speak normally. That is your voice.
3. Put the marker between the two, closer to the noise.

The shaded strip left of the marker is where the gate stays open once it has opened, so a word does not flutter at the threshold. The **Gain** bar underneath shows how far the gate is turned down: empty while it is open.

## Controls under Advanced

- **Hysteresis** is the width of the shaded strip, 0 to 24 dB (default 6 dB). The gate starts to close when the level falls this far under the threshold.
- **Attack** is how fast the gate opens, 0.1 to 50 ms (default 2 ms). There is no look-ahead, so the first milliseconds of a word are a little quieter while the gate opens. Short attacks keep consonants clear.
- **Hold** is how long the gate stays open after the level has fallen under the closing level, 5 to 500 ms (default 100 ms). It bridges the pauses inside a word.
- **Release** is how fast the gate closes after the hold, 5 to 1000 ms (default 150 ms). Times are time constants: the gain has covered 63 % of its way after that long.
- **Range** is how far the closed gate turns the signal down, 0 to −80 dB (default −40 dB). It is not a mute: a little room sound under the voice is more natural than silence that appears and vanishes. −80 dB is close to a mute, and 0 dB makes the gate do nothing.
- **Sidechain high-pass** (20 to 500 Hz, default 80 Hz) removes low rumble from what the gate listens to, so a passing truck or a desk knock does not open it. It does not change the sound that passes.

The levels are peak levels in dBFS (0 dB is the loudest the signal can be). The bar and the threshold use the same scale.

## Channels

With several channels in one group, the gate listens to all of them (except the subwoofer channel) and opens them together, so a stereo microphone keeps its image. To gate each channel on its own, split the [channel groups](channel-groups.md).

## Latency

None. The gate does not delay the sound.
