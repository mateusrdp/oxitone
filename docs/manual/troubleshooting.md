# Files and troubleshooting

[Back to the manual](../manual.md)

## Files

OxiTone keeps everything under `~/.config/oxitone/` (`$XDG_CONFIG_HOME/oxitone/` if set):

| File | Contents |
|---|---|
| `profiles/output/<name>.json` | Output [profiles](profiles.md) |
| `profiles/input/<name>.json` | Input profiles |
| `state.json` | The active profile, device selection and switch of each pipeline, the window size, the colour scheme, whether to start minimised, whether to hide disabled plugins, and whether the last run had a tray |

[Stem removal](stem-removal.md#files) also keeps its model in `~/.local/share/oxitone/models` and the results of tuning in `~/.cache/oxitone/stems`.

"Start at login" writes `~/.config/autostart/io.github.oxitone.OxiTone.desktop`.

To start over, quit OxiTone and move `~/.config/oxitone` away. The next start creates the built-in profiles again.

## Logs

Run OxiTone from a terminal to see its log. `RUST_LOG` sets the detail:

```sh
oxitone                                          # warnings, errors and main events
RUST_LOG=debug oxitone                           # everything
RUST_LOG=info,oxitone::render=debug oxitone      # also logs every frame the window renders
```

Quit the running instance first: a second launch only shows the first one's window.

## Inspecting the audio graph

```sh
wpctl status     # devices, with the defaults marked
pw-link -l       # links between ports
pw-top           # nodes with their sample rate and processing time
```

While a pipeline is on you will see `oxitone_output` (OxiTone Output) and `oxitone_output_chain` for output, and `oxitone_input_chain` and `oxitone_input` (OxiTone Input) for input.

## Common problems

**Stem removal says "Failed".** The reason follows; [Status](stem-removal.md#status) lists what to do.

**"Not connected to PipeWire; audio is not processed."** PipeWire is not running, or its client configuration is missing. Check `systemctl --user status pipewire wireplumber`, then restart OxiTone.

**No tray icon on GNOME.** Install and enable the AppIndicator extension; see [Tray icon](tray.md#desktop-support).

**Audio goes to the wrong device.** Check the [device selector](devices.md). With **Follow active device**, choose the device in your desktop's sound settings and OxiTone follows. Choose a device by name in OxiTone to pin it.

**Distortion after boosting.** Lower the equalizer's preamp by about as much as the largest boost.

**Applications still play directly to the device.** Make sure the output pipeline is on. Applications that pin their own output device (in their settings, or with `pavucontrol`) bypass the default; move them to OxiTone Output.

**Import skipped or limited lines.** OxiTone lists every such line with the reason; see [Equalizer APO and AutoEQ presets](equalizer-apo.md#supported-lines).

**A profile does not load.** OxiTone shows the error and stays on the current profile. A file edited by hand must be valid JSON; profiles from newer OxiTone versions load with the sections this version understands, and the others are kept.
