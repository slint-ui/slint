# Thermostat

A thermostat for an 800 × 480 home display.
Tap minus or plus to change the setpoint by half a degree, between 10°C and 30°C.
The dial shows Heating while the setpoint is above the room temperature.

## Files

- `main.slint` places the elements on the screen and holds the setpoint.
- `components/temperature-dial.slint` draws the dial and the heating status.
- `components/step-button.slint` draws a round button with an icon.

## Try It

- Select an element and change its color, size, or text in the inspector.
- Change `room` on the window to simulate another room temperature.
