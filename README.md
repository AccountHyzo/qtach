# qtach

Linux support for the JBL Quantum 650 Wireless: separate Game and Chat outputs, battery level
and Game/Chat wheel position in the system tray, low-battery notifications, and a CLI. Python 3.11+, no dependencies apart from PyQt6 for the tray.

## Install

**Rust version (new):** `./install.sh --rust` builds and installs `qtach` and `qtach-tray` (KDE tray
icon + neon settings window: status, EQ with saved curves, sidetone, volumes, settings). Needs
`cargo`. Status and what's still unchecked: `docs/PORTING.md`. The Python version below still works.


```sh
sudo pacman -S python-pyqt6   # tray only
./install.sh                  # udev rule, WirePlumber names, ~/.local/bin/qtach{,-tray}, autostart
qtach-tray &
```

### Game + Chat outputs (kernel parameter)

By default the dongle drops to a single "chat-only" output on Linux about 0.4 s after you plug it
in, so the Game/Chat wheel does nothing. It decides this from how the host reads its string
descriptors, so boot with this kernel parameter:

```
usbcore.quirks=0ecb:2125:a
```

With Limine (CachyOS): add it to `KERNEL_CMDLINE[default]` in `/etc/default/limine`, then run
`sudo limine-update`. To try it without rebooting:
`echo 0ecb:2125:a | sudo tee /sys/module/usbcore/parameters/quirks`, then replug the dongle.
Details: `docs/PROTOCOL.md`, "USB audio modes".

PipeWire then shows **JBL Quantum 650 Game**, **JBL Quantum 650 Chat** and **JBL Quantum 650
Mic** (Pro Audio profile; `packaging/51-jbl-quantum.conf`). Send games and music to Game and voice
chat (Discord etc.) to Chat. The headset mixes the two according to the wheel.

## Use

```sh
qtach battery       # 89%
qtach info          # name, serial, battery, Game/Chat wheel, sidetone, mic plugged/muted
qtach sidetone high # off | low | medium | high; no argument reads it
qtach get 0x0012    # raw read of any command
qtach monitor       # print everything the headset sends (reverse engineering)
```

### EQ

```sh
qtach eq                               # show the current curve
qtach eq flat                          # or bass-boost: QuantumENGINE's presets, byte for byte
qtach eq -- -2 0 0 0 0 0 0 3 3 0       # 31 62 125 250 500 1k 2k 4k 8k 16k, whole dB, -12..+12
qtach eq --name GAMING 4 3 0 0 0 0 0 2 2 0
```

The EQ is stored and run in the headset, so it stays set without qtach running.
Protocol: `docs/PROTOCOL.md`, "EQ". The Quantum 650 Wireless has no RGB lighting.

### Mic mute

The headset's mute button (and unplugging the mic) is the mute that counts: qtach-tray sets the
PipeWire mic source to match, so they can't drift apart. `install.sh` also installs
`packaging/72-jbl-quantum.hwdb`, which stops the headset's mute state from arriving as a held
Mic Mute key (that caused KDE's mute/unmute spam). Muting from the desktop doesn't mute the
headset. Turn the sync off with `[mic] sync_mute = false`.

Settings (optional), `~/.config/qtach/config.toml`:

```toml
[alerts]
thresholds = [20, 10]      # notify at these levels; the lowest is critical

[device]
keepalive_interval = 1.0   # like QuantumService; 0 disables
poll_interval = 60         # battery poll, in addition to pushed updates

[mic]
sync_mute = true           # PipeWire mic mute follows the headset
```

## Layout

```
src/qtach/
  protocol.py   frame encode/decode, multi-part reassembly       (no I/O)
  commands.py   named commands and their decoders               <- new features start here
  eq.py         EQ parameters (0E02) and DSP coefficients (0E7F)  (no I/O)
  hidraw.py     find the dongle, send feature reports, read
  device.py     Headset: reconnects, keepalive, request/reply, events to Listeners
  micsync.py    PipeWire mic mute follows the headset (0C03)
  alerts.py     low-battery threshold logic                     (no GUI)
  config.py     ~/.config/qtach/config.toml
  cli.py        qtach
  tray.py       qtach-tray (PyQt6)
docs/PROTOCOL.md  everything known about the protocol, plus unidentified commands
docs/PORTING.md   hand-off for the planned Rust port
tests/            unit tests from captured bytes: PYTHONPATH=src python3 -m unittest discover -s tests
tools/            pcap analysis: usbpcap_dump.py, micmute_probe.py (Linux); *.ps1 for Windows without Python
                  (hid-messages, usbpcap-setup, eq-decode, eq-coef, eq-encode-check)
```

To add a feature (say, sidetone): identify the command (see `docs/PROTOCOL.md`), add it to
`commands.py` with a decoder, add a test with the captured bytes, then expose it in
`cli.py` and as a tray menu entry or a settings window.

The front ends talk only to `Headset`, so a settings window or a D-Bus service can be
added beside the tray without touching the protocol code. Several processes can open the
dongle at once (the CLI works while the tray is running): every process sees every reply.
