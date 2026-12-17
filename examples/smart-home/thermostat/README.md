# Thermostat

Open this folder in Slint Visual Editor 1.20 or run `slint-viewer .` here. The canvas is 800 × 480.

Use the minus and plus buttons to change the setpoint by half a degree between 10°C and 30°C. The dial shows Heating when the setpoint exceeds the room temperature.

## How it works

`temperature-dial.slint` draws the ring and status. `step-button.slint` wraps a Basic `Button` in a shaded circle. Their click handlers in `main.slint` set the limits.

Change `room` to simulate a different measured temperature. The demo does not control heating equipment.
