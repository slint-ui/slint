# Night clock

Open this folder in Slint Visual Editor 1.20 or run `slint-viewer .` here. The canvas is 800 × 480.

The demo starts at 22:48 and advances once per minute. The switch changes the visual state of the 07:00 alarm. It does not schedule an alert or play audio.

## How it works

`clock-face.slint` formats minutes since midnight. `night-sky.slint` supplies the background. `toggle.slint` styles the Basic `Switch` for the alarm.

To drive the clock from a device, set `demo-clock` to false and supply `minutes` from 0 to 1439. Use Skia to see backdrop blur.
