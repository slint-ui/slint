# Bedside light

Open this folder in Slint Visual Editor 1.20 or run `slint-viewer .` here. The canvas is 800 × 480.

Tap the switch to turn the light off and on. Drag or tap the slider to change the brightness. Adjusting it also turns on the light.

## How it works

`dimmer.slint` styles the Basic `Slider`. Its value sets the brightness in `lamp.slint`. `toggle.slint` styles the Basic `Switch` for the power control.

Set `brightness` between 0 and 100 in `main.slint` to change the initial level.
