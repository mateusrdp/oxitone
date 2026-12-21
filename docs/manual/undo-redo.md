# Undo and redo

[Back to the manual](../manual.md)

Every change to a profile can be undone: equalizer edits, imports, bypass switches, changes to the plugin order and changes to the channel grouping.

- **Undo**: the **Undo** button, or Ctrl+Z.
- **Redo**: the **Redo** button, or Ctrl+Shift+Z or Ctrl+Y.

The shortcuts work anywhere in the window. Inside a text field, Ctrl+Z undoes typing in that field instead.

## Steps

- A drag, scroll or pinch on one control is one step, however many values it passes through. So is a series of nudge-key presses on the same control of the same band.
- Typing a value, switching bypass, changing a band's type, adding or deleting a band, importing a preset, moving a plugin and changing the grouping are one step each.
- Making a new change after undoing discards the steps you could have redone.

## Scope

Each pipeline has its own history of up to 200 steps, so undo on the Input tab never changes the output pipeline. Switching to another profile clears that pipeline's history. The history is not kept after quitting.

Undo restores whole profiles: the change is applied to the running audio and saved like any other edit.

Device selection, pipeline switches and settings are not part of a profile and are not undone.
