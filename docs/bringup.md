# Bring-up checklist: ESP32-S3 glasses controller, BNO086, button, ring

Everything here is for the first time the firmware meets real hardware. It is written so you can follow it
step by step and so that, at the end, you know exactly what to send back. Items marked **(unproven)** are
code that compiles and passes host tests but has never touched a radio, a sensor or a panel.

## 0. What you need

* ESP32-S3-DevKitC-1 (two USB-C ports: **UART** = flashing/log, **USB** = the native port the glasses protocol uses).
* BNO086 breakout (SPI-capable: you must be able to set PS0/PS1 and reach WAKE, INT, RST).
* One push button, jumper wires, a breadboard. USB-C cables for both ports.
* A second ESP32 (S3 or C3) for the stand-in ring (optional now; needed for the ring tests).
* This Mac with ESP-IDF 5.3.2 at `~/esp/esp-idf` (already used by CI-equivalent builds).

Everything runs at 3.3 V. Do **not** connect a display panel in this checklist.

## 1. Build and flash the glasses firmware

```sh
. ~/esp/esp-idf/export.sh
cd ~/glasses/firmware
idf.py set-target esp32s3        # first time only
idf.py build
idf.py -p /dev/cu.usbserial-XXXX erase-flash     # first time: start with a blank flash store
idf.py -p /dev/cu.usbserial-XXXX flash monitor   # the UART port; find it with: ls /dev/cu.*
```

Plug **both** USB-C ports into the Mac: the UART port gives the serial log, the USB port is the glasses'
control link (the Mac sees a "glasses" CDC device, VID 303A PID 4001, placeholder IDs).
Leave the serial monitor open for every step below. `Ctrl-]` exits it.

The flash layout (`firmware/partitions.csv`): a 1.75 MB app, NVS (BLE bonds only) and the 32 KB `gl_store`
partition (calibration, settings, ring bond, HID table) that survives power cuts.

## 2. Wiring: all pins are in one header

All pins live in `firmware/main/board_config.h`. Defaults for the ESP32-S3-DevKitC-1:

| Signal | ESP32-S3 GPIO | Goes to |
|---|---|---|
| Button | 4 | one side of the button; the other side to GND (internal pull-up, active low) |
| BNO086 SCK | 12 | SCK / SCL pad |
| BNO086 MOSI | 11 | MOSI / SI / SDA pad |
| BNO086 MISO | 13 | MISO / SO pad |
| BNO086 CS | 10 | CS pad |
| BNO086 INT (H_INTN) | 14 | INT pad (active low, data ready) |
| BNO086 RST (NRST) | 21 | RST pad |
| BNO086 WAKE / PS0 | 47 | PS0 / WAKE pad |
| BNO086 PS1 | none | tie to **3V3** (with PS0 high at reset this selects SPI) |
| BNO086 VIN | 3V3 | |
| BNO086 GND | GND | |

Notes:
* The pins avoid GPIO 19/20 (native USB), 26-32 (flash), 33-37 (octal PSRAM on R8 modules), the strapping pins
  0/3/45/46, 43/44 (UART0 console) and the RGB LED (GPIO 48 on board v1.0, 38 on v1.1). **The build enforces this**:
  `main/pin_check.h` fails compilation if a configured pin is invalid, reserved or used twice. Set your exact module
  variant and board revision in `idf.py menuconfig` -> "Glasses board"; until you do, the strictest assumptions apply
  (which the defaults satisfy).
* SPI mode 3 at 3 MHz. If your breakout has solder jumpers for the interface (some Adafruit boards), set
  them to SPI *before* powering.
* If you move a pin, change it only in `board_config.h` and rebuild.
* The panel/bridge/dimming drivers are still stubs (`TODO(datasheet)`): nothing is wired for them.

## 3. First-boot checks

Do them in order; each lists what you should see.

### 3.1 It boots and reports its time to "usable"

Power-cycle (unplug and replug the UART port) and read the log. Expect, near the end:

```
glasses: settings: dimming=0 mapping[tap]=1 bonded_ring=none
glasses: boot: usable NNN ms after app start (budget 3000 ms incl. ~400 ms ROM+bootloader estimate)
glasses: ready: GL-XXXXXXXX (STANDALONE until a host claims)
```

* **Send back** the full log from power-on, and `NNN`.
* The ROM + bootloader part (power to the first app log line) is estimated at ~0.4 s. Measure it: the very
  first log lines are stamped `I (xx)` in ms since reset, and `app_main` starts at roughly the stamp of the
  first `glasses:` line. Record that stamp. Power-to-usable = that stamp + NNN. The target is **under 3000 ms**.
* There must be no `STORE FAULT` text on the first boot after `erase-flash` (a blank flash is not a fault).

### 3.2 USB enumerates and the daemon talks to it

```sh
system_profiler SPUSBDataType | grep -B2 -A6 "303A\|glasses"     # the device is there
cd ~/glasses && cargo run --release -p glassesd -- --use-real-config    # a cargo-built daemon needs this flag to use ~/Library/Application Support/glasses; leave device.sim_addr unset
glassesctl status        # connected true, serial GL-..., device.firmware 0.1.0
```

The log shows the host claiming; `status` shows `ring.state` = `none`. The daemon builds with the `hardware`
feature by default (serial transport).

### 3.3 The button

Click, double-click and hold the button. The log prints `button: click (standalone: acts)` etc.
(`hosted: forwarded` while the daemon runs). Check the timing feels right: a click answers after ~0.3 s (the
double-press window), a long press after 0.6 s and **acts on release** (so a 5 s pairing hold never also
triggers it).

### 3.4 The IMU (BNO086)

At boot the log says either `BNO08x part ..., sw ...` (the hub answered) or
`no BNO086: orientation stays off` plus a wiring hint. If it did not answer: check PS1 high, WAKE/PS0 wired, INT
and RST pins, and that the breakout is in SPI mode.

With the daemon running:

```sh
glassesctl mode work && glassesctl mode game && glassesctl anchor on
```

The log then prints once a second: `bno086: orientation rate NNN.N Hz (requested 400)`.
* **Send back** 30 s of those lines. The anchor's 8 ms head-motion budget needs **>= 200 Hz and evenly
  spaced**; the firmware asks for 400 Hz. The BNO086's game rotation vector is specified up to 400 Hz; if the
  measured rate is lower (for example 100 or 250), say so: the budget then needs a different report.
* Rotate the board and check the picture moves the right way in the compositor (the sensor-to-display mounting
  rotation is a host config constant and is **(unproven)** until you do this; send back which axis is wrong).

### 3.5 Flash store: settings survive, and a cut cannot corrupt them

1. Unplug the USB (host) port so the board is STANDALONE (the log says `usb unmounted: STANDALONE takes over now`).
2. Click the button 2 times (dimming steps). Wait 3 s (the settings are written 2 s after the last change).
3. Power-cycle. The boot log line `settings: dimming=...` must show the last step.
4. The cut test: click, then pull the power within 1 s, 20 times in a row. After each boot the board must start
   normally, and the `settings:` line must show either the old or the new value, never `STORE FAULT`.
* **Send back** whether any `STORE FAULT` ever appeared.

### 3.6 Ownership handover (< 1 s)

With the daemon connected (hosted), unplug the USB host port and note the log:
`usb unmounted: STANDALONE takes over now` appears immediately. Then kill the daemon with `kill -9` instead (the
cable stays plugged in): within ~0.85 s the button acts locally again (click and watch the log say
`standalone: acts`). **Send back** both observations.

## 4. The ring

### 4.1 Build and flash the stand-in ring

```sh
. ~/esp/esp-idf/export.sh
cd ~/glasses/firmware/ring
idf.py set-target esp32c3        # or esp32s3
idf.py build && idf.py -p /dev/cu.usbserial-YYYY flash monitor
```

Button: GPIO 9 on an ESP32-C3-DevKitM-1, GPIO 0 on an S3 devkit (their BOOT buttons); change in
`firmware/ring/main/board_config.h`.

### 4.2 Pair it with the glasses **(unproven)**

1. Glasses side: hold the glasses button **5 s** and release. The log says `Ring pairing open (60s)`; in STANDALONE the
   picture dips once; hosted, an overlay toast says "Ring pairing open".
2. Ring side (within 60 s): hold the ring button **5 s** while it is not connected, release. Its log says `pairing mode (60 s)`.
3. They find each other. Expected: glasses log `ring link ready (ring service)`, overlay "Ring paired: Ring"
   (STANDALONE: two dips). If it fails you get "Ring pairing failed: <reason>" (three dips).
4. Press the ring button: single press, double press, long press; the glasses log the events and act (cycle
   dimming / toggle 2D-SBS / sleep-wake) or, hosted, forward them.
5. Power-cycle the glasses: the ring reconnects on its own within a few seconds, with **no** pairing window.
6. Forget: hold the glasses button **10 s** (or `glassesctl ring forget`), then confirm "Ring forgotten".

`glassesctl ring` shows the link state, battery and name; `glassesctl ring map` the mapping; `glassesctl ring map tap sleep_wake`
changes it (persisted).

Things worth testing on purpose: try to pair with the window closed (it must fail with "pairing window is closed"); walk away
until the link drops and come back; power the ring off and on.

### 4.3 The scripted test mode and the media-remote profile

* Scripted gestures: write to the ring's Control characteristic (UUID `F10D0005-3967-461D-8691-AF2A818251BC`, encrypted) with an
  app such as nRF Connect: `01 05` plays every gesture in sequence (press, double, long, swipe up, swipe down); `01 00..04` plays one;
  `02 NN` sets the reported battery to NN %.
* The same stand-in is a standard BLE media remote: pair it with a Mac (System Settings > Bluetooth) and press: play/pause, next/previous
  track, volume. (A ring has one bond: forget it before switching between the Mac and the glasses.)

### 4.4 HID fallback with any remote **(unproven)**

Pair a standard BLE remote (open the glasses pairing window, put the remote in pairing mode), then
`glassesctl ring learn button` and press the key you want as THE button (it is recognised as press / double / long
exactly like the ring), `glassesctl ring learn swipe_up` for another key, etc. `glassesctl ring hid` lists the table.

## 5. What to send me back

Paste this filled in, plus the logs. Photos are not needed.

```
Board / BNO086 breakout model:
Glasses firmware commit (git rev-parse --short HEAD):

3.1  power -> first app log stamp (ms): ____   boot "usable" NNN (ms): ____   total ____ (target < 3000)
     any STORE FAULT on first boot? ____
3.2  glassesctl status connected/serial: ____
3.3  button feels right? click/double/long timing notes: ____
3.4  BNO086 answered? ____   measured orientation rate (Hz) over 30 s: ____   axes/mounting notes: ____
3.5  settings survived the power cycle? ____   20 cut tests: any STORE FAULT? ____
3.6  unplug takeover observed: ____   kill -9 takeover (approx. seconds): ____
4.2  pairing worked? both log excerpts: ____   reconnect after power cycle? ____   window-closed attempt refused? ____
4.3  scripted gestures / Mac media remote worked? ____
4.4  HID remote tried? model: ____ result: ____
Anything surprising: ____
```

Attach: the full serial log of the glasses from power-on (3.1), 30 s of the IMU rate lines (3.4), and both
serial logs of a pairing attempt (4.2).

## 6. Known gaps (so nothing here surprises you)

* The panel, the HDMI/DP bridge and the dimming driver are stubs (`TODO(datasheet)`); the display path is not part of this.
* The BLE central, pairing, reconnect and the HID adapter are **(unproven)** on hardware; host tests cover the decisions
  (windows, notices, bond persistence, event handling), CI only proves the code compiles for ESP32-S3.
* The BNO086 driver (SH-2 over SPI) is **(unproven)**: the SPI wake/INT handshake and the real report rate are exactly what 3.4 measures.
* STANDALONE feedback is brightness pulses (dips) because the glasses cannot draw text without a host; if the bridge
  turns out to support an on-screen display the notices can use it.
* Power-to-usable depends on real panel and bridge start-up times, which the stubs do not have.
* The PS5 test comes after this checklist.
