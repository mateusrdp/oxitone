# Auto gain

[Back to the manual](../manual.md)

Auto gain measures how loud the sound is and turns it up or down towards a level you choose, so quiet and loud material play at a similar loudness. It is on the Output tab only, before the [limiter](limiter.md). The built-in Movie profile of a new installation has it on.

## Controls

- **Target** is the loudness to aim for: **Quiet** (−23 LUFS), **Normal** (−18 LUFS, default) or **Loud** (−14 LUFS).
- **Max boost** is the most it may turn quiet sound up, 0 to 30 dB (default 12 dB). It turns down by at most 30 dB.
- **Speed** is how fast the gain may change: **Slow** (1 dB/s), **Normal** (3 dB/s, default) or **Fast** (6 dB/s). Slower keeps more of the difference between quiet and loud passages.

The loudness is measured over the last 3 seconds of sound (ITU-R BS.1770). Silence and very faint noise are not counted, so the gain stays where it was during pauses.

The two bars show the loudness going in and the gain being applied.

Turn the limiter on with auto gain: a boost can raise peaks past full scale. After a long quiet passage a sudden loud one is at first boosted too, and the limiter holds it under its ceiling while the gain comes down.

## Channels

Channels in one [group](channel-groups.md) share a gain. With grouping **By role** or **Individual**, each group is brought to its own target, which changes the balance between speakers; **Linked** keeps it. A subwoofer channel is not measured.

## Volume

Auto gain measures the sound as it was before OxiTone's volume, so it does not undo your volume changes.
