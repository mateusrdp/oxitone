# Limiter

[Back to the manual](../manual.md)

The limiter keeps the output under a level you choose, so that a boost in an equalizer or the bass enhancer cannot clip. It is on both tabs, at the end of the chain. On a new installation the Music, Movie, Game and Voice output profiles and the Microphone input profile have it on.

## Ceiling

**Ceiling** is the highest level the output may reach, −24 to 0 dB (default −1 dB). Sound under it passes unchanged.

The three bars show the peak level going in, how far the limiter is turning it down, and the peak level coming out.

OxiTone's volume acts before the limiter, so at a low volume there is less for it to do. The ceiling is the level you hear at the device. A device with a hardware volume control, set below 100 % outside OxiTone, can still clip loud material (see [Volume](volume.md)).

## Controls under Advanced

- **Lookahead** lets the limiter turn down smoothly before a peak arrives: **2 ms** (default) or **5 ms**. It delays the sound by that much. **Off** adds no delay, and reacts less smoothly; the built-in Game profile uses it.
- **Release** is how fast the level comes back after a peak, 10 to 1000 ms (default 100 ms), as a time constant.
- **Auto release** replaces that setting: it recovers quickly from a single peak and slowly from dense ones.
- **True peak** also holds the signal between the samples under the ceiling, which matters for some converters and lossy encoders. It needs lookahead and costs more.

## Channels

Channels in one [group](channel-groups.md) are turned down together, so the stereo image stays put. A subwoofer channel is limited on its own. Ceiling, release and true peak can differ between groups; lookahead is the same for all.
