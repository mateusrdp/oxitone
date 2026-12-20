# Plugins and bypass

[Back to the manual](../manual.md)

Each pipeline runs a chain of plugins in a fixed order:

1. [Graphic EQ](graphic-eq.md)
2. [Parametric EQ](parametric-eq.md)

The **Plugins** list on the left shows the chain. Click a plugin's name to show its controls and its response curve on the right.

## Bypass

The switch next to each plugin turns it on or off. A plugin that is off (bypassed) passes audio through unchanged and costs no processing. Its name is dimmed, and its curve no longer counts towards the combined response.

Switching fades over 10 ms, so it does not click. Bypass is stored in the profile and can be [undone](undo-redo.md).

By default the graphic EQ is on and the parametric EQ is bypassed. Turn on the one you want to use, or both: their effects add up.

## Using both equalizers

The two equalizers run one after the other, so you can, for example, set a broad tone with the graphic EQ and fix a few narrow resonances with the parametric EQ. The grey line in the curve view is the combined response of every plugin that is on; see [Response curves](response-curves.md).
