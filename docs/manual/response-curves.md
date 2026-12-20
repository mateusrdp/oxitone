# Response curves

[Back to the manual](../manual.md)

The curve view above each plugin's controls shows the frequency response: how much each frequency is boosted or cut.

- The horizontal axis is frequency, from 10 Hz to 22 kHz on a logarithmic scale.
- The vertical axis is gain, from −24 to +24 dB, with 0 dB in the middle.
- The **blue line**, filled to 0 dB, is the selected plugin's response, including its preamp.
- The **grey line** is the combined response of every plugin that is on: what the pipeline does to the sound.

A bypassed plugin still shows its own blue curve when selected, so you can prepare it before turning it on, but it does not count towards the grey line.

The curves are computed from the actual filters at the pipeline's sample rate, so they show exactly what is applied. When channels are [split into groups](channel-groups.md), the view shows the selected group.

In the parametric EQ the curve is also an editor; see [Editing on the curve](parametric-eq.md#editing-on-the-curve).
