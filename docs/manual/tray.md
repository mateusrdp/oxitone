# Tray icon

[Back to the manual](../manual.md)

OxiTone shows an icon in the system tray while it runs.

- **Left click** shows the window, or hides it if it is shown. A minimised window is restored.
- **Right click** opens the menu:

| Item | Effect |
|---|---|
| Show window / Hide window | Shows or hides the window |
| Output | Turns the output pipeline on or off |
| Output profile | Switches the output pipeline's profile |
| Input | Turns the input pipeline on or off |
| Input profile | Switches the input pipeline's profile |
| Quit | Quits OxiTone, removing its virtual devices |

The menu acts on its own pipeline whatever tab the window shows, and the window and the menu always agree.

## Desktop support

The icon is a StatusNotifierItem.

- KDE Plasma and most panels (Xfce, LXQt, Cinnamon, waybar, and others) show it as is.
- GNOME needs the [AppIndicator and KStatusNotifierItem Support](https://extensions.gnome.org/extension/615/appindicator-support/) extension (`gnome-shell-extension-appindicator` on Debian and Fedora).
- Panels that support only the old X11 system tray protocol do not show it.

If the panel starts or restarts after OxiTone, the icon appears as soon as the panel is ready.

## Without a tray

OxiTone still works: closing the window hides it and audio keeps being processed. Launch OxiTone again to show the window, and quit from Settings. Settings says when no tray was found.
