# Starting and running OxiTone

[Back to the manual](../manual.md)

## Starting

Start OxiTone from your application launcher ("OxiTone"), or run `oxitone` in a terminal. An AppImage starts by running its file.

On the first start OxiTone creates its [built-in profiles](profiles.md#built-in-profiles), turns the output pipeline on and leaves the input pipeline off. From then on it starts with the state you left it in: the same profiles, devices, pipeline switches and window size.

OxiTone needs PipeWire with WirePlumber. If it cannot reach PipeWire, the window says "Not connected to PipeWire; audio is not processed."

## Closing and quitting

- **Closing the window** hides it. Audio keeps being processed, and OxiTone stays in the [tray](tray.md).
- **Quitting** (from the tray menu, or Settings → **Quit OxiTone**) removes OxiTone's virtual devices and hands the system default device back, so applications play to and record from the device directly again.

Minimising works as usual: the window stays in the taskbar. Only closing hides it.

Logging out, or stopping OxiTone with Ctrl+C or `kill`, quits it the same way.

## Starting hidden

OxiTone can start with only its tray icon:

- once, with `oxitone --hidden`;
- every time, with Settings → **Start minimised to tray**;
- at login, with Settings → **Start at login**, which always starts it hidden.

Click the tray icon to show the window. Without a tray, a hidden start would leave no way back to the window, so OxiTone then shows it anyway. At login it first waits for the panel's tray if the previous run had one.

## One instance per session

Only one OxiTone runs per login session. Launching it again shows and raises the running instance's window, so the launcher entry doubles as "show OxiTone". `oxitone --hidden` while OxiTone is running does nothing.

## Command-line options

```text
oxitone [--hidden]

  --hidden     start with the window hidden (only the tray icon shows)
  --help       show this help
  --version    show the version
```

`RUST_LOG` controls logging; see [Files and troubleshooting](troubleshooting.md#logs).
