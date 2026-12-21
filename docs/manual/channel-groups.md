# Channel groups

[Back to the manual](../manual.md)

By default every channel of a device uses the same settings. For surround systems, or to correct the left and right channels separately, you can split the channels into groups with their own settings.

The **Channels** controls are below the plugin list. They are disabled until OxiTone knows the device's channel layout.

## Grouping

The first selector sets how channels are grouped, for the whole profile:

| Grouping | Groups |
|---|---|
| Linked | One group, **All channels** (default) |
| By role | **Front** (front left and right, or mono), **Center**, **LFE**, **Surround** (side left and right), **Rear**, and **Other** for channels without a speaker role (for example `AUX0` on pro-audio interfaces) |
| Individual | One group per channel, named by its position (`FL`, `FR`, `FC`, `LFE`, `SL`, `SR`, `RL`, `RR`, `AUX3` …) |

Only the groups the current device has are listed.

The second selector chooses which group the plugin views, curves, import and export work on. Each plugin's settings are kept per group.

## Splitting and joining

When you split the channels, each new group starts with the settings its channels had, so splitting does not change the sound by itself. Then edit each group separately.

Settings of other groupings are kept in the profile. Going back to **Linked** uses the linked settings again; splitting again later brings back the settings each group had.

Changing the grouping can be [undone](undo-redo.md).

## Other devices

Groups are stored by name, not by channel number, so a profile works on any device:

- A group without settings of its own uses the broader group it belongs to: a channel in **Individual** mode falls back to its role, then to **All channels**; a role falls back to **All channels**; and finally to the plugin's defaults.
- A profile made on a 7.1 system and used on stereo headphones applies its **Front** settings (or `FL` and `FR`) to the headphones.

Bypass is per plugin, not per group.
