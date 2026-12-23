# Profiles

[Back to the manual](../manual.md)

A profile holds every plugin's settings for one pipeline: each equalizer's bands or sliders, preamp and bypass, and the [channel grouping](channel-groups.md). The output and input pipelines have separate profile lists, and each pipeline has one active profile.

Every change is saved to the active profile automatically, half a second after you stop editing (at the latest five seconds after the first change). There is no Save button.

## Built-in profiles

On the first start OxiTone creates these profiles for each pipeline:

| Profile | Curve |
|---|---|
| Flat | No change |
| Music | Warm low end and some air on top; mids untouched |
| Movie | Effects bass and a lift for dialogue |
| Game | Upper mids, where footsteps and positional cues are |
| Voice | Rumble removed, presence lifted, sibilance tamed |

Each built-in profile has the same curve in the graphic and the parametric EQ. The graphic EQ is on and the parametric EQ is bypassed, so you can switch between them to compare, or start editing from either. On the Output tab, all but Flat also have the [limiter](limiter.md) on, and Movie has [auto gain](auto-gain.md) on. The curves are level-matched: they change the tonal balance without making audio louder or quieter overall.

The Input tab also has **Microphone**, which keeps the tone of your voice and turns on [noise reduction](noise-reduction.md), the [noise gate](noise-gate.md), [auto gain](auto-gain.md), the [compressor](compressor.md) and the [limiter](limiter.md). It is created on new installations only; on an existing one, switch those plugins on in an input profile.

After the first start the built-in profiles are ordinary profiles: you can edit, rename or delete them, and a deleted one does not come back.

## Switching profiles

Choose a profile from **Profile**. The change fades in over 10 ms. The [tray menu](tray.md) also switches each pipeline's profile.

Switching profiles clears the pipeline's [undo history](undo-redo.md).

## Managing profiles

The buttons next to the selector act on the shown pipeline:

- **New…** creates a flat profile and makes it active. Type a name, then press Enter or **Create**.
- **Rename…** renames the active profile.
- **Duplicate…** copies the active profile under a new name and makes the copy active. Use it to try changes while keeping the original.
- **Delete** deletes the active profile after you confirm, and activates the next one in the list. It is disabled while the pipeline has only one profile.

**Cancel** closes the name field or the confirmation without changes. So does choosing another profile or tab.

Profile names must not be empty, start or end with a space, start with a dot, or contain `/` or control characters, and can be up to 200 bytes long. Names are unique within a pipeline; the list is sorted alphabetically, ignoring case.

## Profile files

Profiles are JSON files in `~/.config/oxitone/profiles/output/` and `~/.config/oxitone/profiles/input/` (`$XDG_CONFIG_HOME/oxitone/…` if set), one file per profile, named `<profile name>.json`. You can back them up or copy them to another computer. OxiTone reads a profile when it activates it and writes the active profile after every edit, so add or change files while OxiTone is not running, or switch to the profile afterwards.

Writes are atomic: a crash or power cut leaves either the old or the new file, never a broken one. Settings that this version of OxiTone does not know (for example from a newer version) are kept unchanged when it saves.
