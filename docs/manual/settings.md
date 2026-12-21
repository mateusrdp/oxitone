# Settings

[Back to the manual](../manual.md)

**Settings**, at the top right of the window, opens a panel with application-wide settings. Click outside it to close it. Settings apply at once and are saved.

## Appearance

- **Follow system** (default): light or dark, as your desktop prefers.
- **Light** or **Dark**: always that scheme.

## Start minimised to tray

Every launch starts with only the [tray icon](tray.md); click it to show the window. The same as starting with `oxitone --hidden` each time.

## Start at login

OxiTone starts when you log in, hidden in the tray, so the equalizers run without opening the window. This writes `~/.config/autostart/io.github.oxitone.OxiTone.desktop`, which your desktop's own autostart settings also show. Turning the setting off removes the file.

For an AppImage, the entry starts the AppImage file from where it is, so keep the file in one place (for example `~/Applications`).

## Quit OxiTone

Quits OxiTone, removing its virtual devices and handing the system default device back. See [Closing and quitting](running.md#closing-and-quitting).

## Version and manual

Next to **Quit OxiTone**, a small caption shows the installed version. **Manual** opens this manual, for that version, in your browser. If no browser can be started, the address is shown at the top of the window.
