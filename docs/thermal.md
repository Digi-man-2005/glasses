# Thermal behaviour

The glasses protect themselves and tell you what is happening.

| State | What the firmware does | What the host does | What you see |
|---|---|---|---|
| Warm (above 45 C) | lowers brightness in 10 % steps every 5 s | caps GAME refresh at 90 Hz | one notice, then a small "Warm: brightness limited to N%" strip |
| Hot (brightness at 30 % or less) | keeps it low | refresh 60 Hz, **3DoF anchor turned off and refused** | notice naming each change |
| Too hot (above 55 C) | **panel off**, cannot be switched on | says so on the host | "Too hot: display off until it cools" |
| Cooling | panel back on at 20 %, then +10 % per step, never straight to full | restores your refresh, anchor allowed again | "back to normal", the strip disappears |

Your own settings (mode, dimming, brightness, refresh) are never overwritten: caps only lower what is applied, and
everything is restored when the glasses have cooled.

* `glassesctl thermal` (or `get_thermal`) shows temperature, level, caps and the last 10 minutes of readings.
  `get_status.thermal` has the same.
* `[thermal]` in `glassesd.toml` sets the caps; `enabled = false` makes the host only report.
* After an unplug/replug the host re-derives the state: from the firmware's next events and from the polled
  temperature (hot glasses are assumed limited until the firmware says otherwise).

**Not verified on hardware:** the real panel temperature sensor does not exist yet (the stand-in is the ESP32-S3's
on-die sensor, which measures the chip, not the panel), and how brightness and refresh really change the heat. The
numbers are conservative guesses to tune at bring-up.
