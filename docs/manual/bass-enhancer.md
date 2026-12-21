# Bass enhancer

[Back to the manual](../manual.md)

Small speakers and headphones cannot play the lowest notes, but the ear can infer a bass note from its harmonics. The bass enhancer takes the bass of the signal, makes harmonics of it and adds them. It is on the Output tab only and is off until you switch it on.

## Controls

- **Amount** sets how much is added, from 0 to 100 %. At 0 the plugin changes nothing.
- **Advanced** shows the rest:
  - **Scope** is the highest frequency taken as bass (50 to 250 Hz).
  - **Floor** is the lowest frequency of what is added, so nothing is added below what your speakers can play.
  - **Harmonics** balances the 2nd harmonic (fuller, warmer) against the 3rd (more edge).
  - **Drive** sets how hard the bass is pushed into the harmonic maker, from −12 to +12 dB. More drive means more harmonics, also from quiet bass.

The band view at the top shows the bass taken (blue) and where the harmonics land (orange). The two meters show the level of the bass taken and of the harmonics added while audio plays.

## Loudness

OxiTone adjusts the level so that switching the plugin on does not make music louder. A match is exact for music near the reference level and within about 0.4 LU at 6 dB louder or quieter, so a comparison with the plugin off is fair.

## Surround

The subwoofer channel (LFE) gets the effect like any other channel. If your subwoofer needs no help, use [channel groups](channel-groups.md) and set Amount to 0 for the LFE group.
