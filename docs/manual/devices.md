# Devices

[Back to the manual](../manual.md)

The **Device** selector chooses which device the shown pipeline plays to (Output tab) or records from (Input tab). It lists two follow modes, then every output device (sinks) or input device (sources). OxiTone's own nodes are never listed.

## Follow active device (default)

OxiTone uses the device your system would use if OxiTone were not there, and follows it as it changes:

- When you pick a device in your desktop's sound settings, OxiTone switches to it and takes the default back.
- Plugging in headphones or a USB device that you used before moves back to it, as it would without OxiTone.
- Unplugging headphones from a jack moves away from them to the next device.
- When a sound card changes profile (for example 7.1 to stereo, or a Bluetooth headset from A2DP to HFP), OxiTone follows the card to its new device. While the card is switching, the pipeline waits instead of detouring through another device.

This mode reproduces WirePlumber's own choice: the most recent device you chose that is still plugged in, then the device in use, then the device with the highest priority.

## Follow system default

OxiTone uses the device you last made the system default and keeps it until you choose another one. If that device disappears, the device with the highest priority takes over. Unlike **Follow active device**, it does not move back to an earlier device when that one returns.

## A fixed device

Pick a device by name to always use it while it is present. The choice survives restarts and card profile changes.

While the device is missing (unplugged or switched off), the selector shows it as *Name (not connected)* and OxiTone uses the device its card now provides, or else the active device. When the device returns, OxiTone goes back to it.

## Which mode to use

- **Follow active device** suits most setups, especially laptops with headphones and Bluetooth devices.
- **Follow system default** suits users who change devices only in desktop settings and want OxiTone to stay put otherwise.
- **A fixed device** suits a dedicated device, such as an equalized pair of headphones on a USB DAC.
