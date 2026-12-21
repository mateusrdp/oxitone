# Noise reduction

[Back to the manual](../manual.md)

Noise reduction removes fans, air conditioning, typing and other background noise from your microphone, while you speak and between words. It uses [RNNoise](https://github.com/xiph/rnnoise), a small neural network trained on speech. It is on the Input tab only, first in the chain, and off until you switch it on.

It is made for voice: music or other sounds you want to record are treated as noise.

## Controls

- **Strength** (default 100 %) sets how much of the noise is removed. Lower values let some of the original sound through, which can sound more natural.
- **Voice activity** shows how sure the network is that it hears speech.

## Channels

Each channel is processed on its own. With [channel groups](channel-groups.md) split, each group has its own strength.

## Latency and load

It delays the microphone by 30 ms (slightly more or less at sample rates other than 48 kHz), and OxiTone reports that delay to PipeWire. It uses about 0.7 % of one CPU core per channel, and nothing while off.
