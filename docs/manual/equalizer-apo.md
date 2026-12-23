# Equalizer APO and AutoEQ presets

[Back to the manual](../manual.md)

The parametric EQ reads and writes the `ParametricEQ.txt` format of Equalizer APO. [AutoEQ](https://github.com/jaakkopasanen/AutoEq) publishes correction presets for thousands of headphones in this format.

## Importing

1. Select the **Parametric EQ** in the plugin list, and the channel group to import into, if the channels are [split](channel-groups.md).
2. Click **Import…** and choose the file.
3. The file's bands and preamp replace the parametric EQ's settings for that group. Turn the parametric EQ on if it is bypassed.

The import goes to the pipeline and group that were shown when you clicked **Import…**, even if you switch tabs while the file dialog is open. It can be [undone](undo-redo.md).

Lines that OxiTone skipped or only partly understood are listed under the buttons with their line numbers. **Dismiss** hides the list.

### Supported lines

```text
Preamp: -6.2 dB
Filter 1: ON PK Fc 105 Hz Gain -2.3 dB Q 0.70
Filter 2: OFF LSC Fc 80 Hz Gain 4 dB Q 0.7
Filter: ON HP Fc 20 Hz
```

- Filter types: `PK`, `PEQ` and `MODAL` (bell), `LSC` and `HSC` (shelves with Q), `LS` and `HS` (fixed-slope shelves, also with `6dB` or `12dB`), `LP`, `HP`, `LPQ`, `HPQ`, `BP`, `NO` (notch) and `AP` (all pass).
- `OFF` filters are imported as bands that are off.
- `BW Oct` (bandwidth in octaves) is converted to Q.
- Several `Preamp` lines add up, as in Equalizer APO.
- Values beyond the ranges of the [parametric EQ](parametric-eq.md#filter-types) are limited to them, and the line is listed.
- `1,000` is read as a thousands separator in frequencies; elsewhere a comma is a decimal separator.
- Lines starting with `#` are comments. Other directives (`Include`, `Channel`, `GraphicEQ` and so on) are skipped and listed.

## Exporting

Click **Export…**, choose where to save, and OxiTone writes the shown group's preamp and bands as `ParametricEQ.txt`. Bands that are off are written as `OFF`. Solo is not exported.
