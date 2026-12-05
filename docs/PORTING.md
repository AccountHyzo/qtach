# Porting qtach to Rust

## Status (2026-12-01): ported, not yet the default

Cargo workspace at the repo root: `qtach-core` (protocol, eq, commands, hidraw, device, micsync,
audio, config, alerts), `qtach-cli` (binary `qtach`, same commands + `qtach eq <saved curve>`),
`qtach-tray` (ksni tray + Slint window, `ui/*.slint`). `cargo test --workspace`: 26 tests, including
all 7 EQ vectors byte for byte. Checked on the headset: CLI reads, EQ custom write + read-back, Flat,
sidetone Low/Off; tray connects, registers with Plasma and reads name/serial/mic/sidetone/EQ.
**Not yet checked by a person:** the window's controls end to end (EQ sliders/presets/save, volume
sliders, settings switches, drag/minimise/close, tray click), low-battery notification.
Install: `./install.sh --rust` (stops the Python tray, installs both binaries). Python stays the
reference until the Rust tray has run for a while; then delete `src/qtach`.

**2026-12-05, device parity:** the tray's window and icon are now driven by `model::Caps` and
`battery::Battery`, and the EQ page by `eq::EqSpec` (one page for the 650 and the Wave Beam 2). 55
tests. **Not yet checked by a person** (on top of the above): the reworked EQ page on the real 650
(drag, presets, save/delete) and Wave Beam 2 (preset chips), the buds' low-battery alerts, and
switching between headsets while the tray runs.

Notes from the port: ksni must use `async-io` (Slint's own tray support already pulls ksni with it);
the `Theme` global is exported from `app.slint`; zbus logs at info, so only qtach modules log at info.

Decided 2026-12-01, not started. This file is the hand-off: what exists, what must not be lost, and
what is still open. The protocol itself is in `PROTOCOL.md`; this file only points at it.

The Python version keeps working until the Rust one does everything below. Port module by module,
with the tests passing at each step. Don't do a big-bang rewrite.

## Before starting

- No Rust toolchain on this machine yet: `sudo pacman -S rust` (or rustup).
- Read `PROTOCOL.md` sections Frame, Commands, EQ, Mic plug and mute.
- `PYTHONPATH=src python3 -m unittest discover -s tests` must pass (44 tests). The Python code is
  the reference implementation; when in doubt, compare outputs byte for byte.

## What there is (Python, ~1550 lines)

| module | lines | what | Rust notes |
|---|---|---|---|
| `protocol.py` | 122 | frame encode, multi-part split, reassembly (no I/O) | pure, port first |
| `eq.py` | 199 | EQ params 0E02, coefficients 0E7F (RBJ biquads, Q1.23 `[mid hi 00 lo]`), presets, custom curves | pure, port first; f64 maths must round identically |
| `commands.py` | 62 | named commands and decoders (battery, name, serial, wheel, sidetone, mic present/muted) | an enum + decode fns |
| `hidraw.py` | 67 | find node by `HID_ID` + report descriptor containing `06 12 ff`; `HIDIOCSFEATURE(64)` ioctl; read 64 | `nix` ioctl or `hidapi` (hidraw backend). Interface number changes (3/5): never hard-code it |
| `device.py` | 315 | `Headset`: io thread, reconnect, 1 Hz keepalive, one request in flight, NOTIFY waiters, listeners | the hard part; see "Behaviour to keep" |
| `micsync.py` | 72 | PipeWire mic mute follows headset 0C03, 0.6 s debounce | |
| `audio.py` | 121 | Game/Chat/Mic nodes via `pactl -f json`, `pactl subscribe` watcher | shelling out to pactl is fine at first; `libpulse`/`pipewire` crates later |
| `alerts.py`, `config.py` | 68 | low-battery thresholds; `~/.config/qtach/config.toml` | keep the same TOML keys |
| `cli.py` | 130 | `battery info sidetone eq get monitor` | `clap`; keep command names and output |
| `tray.py`, `window.py` | 390 | PyQt6 tray (battery icon, wheel position, notifications) + window (battery, balance, volumes) | GUI toolkit is an open choice, see below |

Packaging (`packaging/`, `install.sh`) stays as is: udev rule, hwdb (mic-mute key off),
WirePlumber names, autostart desktop file. Only the `Exec=` paths change.

## Test fixtures to reuse

- `tests/data/eq_vectors.json`: 7 EQ curves as QuantumENGINE sent them (params + 858-byte
  coefficient block). The Rust encoder must reproduce all 7 **byte for byte**, plus the two presets.
- Frame bytes in `tests/test_protocol.py` (battery GET/NOTIFY, name, multi-part, sidetone SETs).
- 0C03 bounce sequence in `tests/test_micsync.py` (from `captures_linux/micmute-1333.txt`).

Read the JSON from Rust tests directly (`include_str!`), so there's one copy of the fixtures.

## Behaviour to keep (learned on hardware, not obvious from the code)

1. **Only send values seen in a capture.** Sidetone: `00 81 82 83` only. EQ: presets byte-identical;
   custom curves whole dB −12..+12, name ≤ 10 printable ASCII, all-zero unnamed → Flat. EQ header
   samplerate is always `48000`.
2. **One request in flight**, matched by op (+cmd for GET). SET replies carry no cmd.
3. **EQ write** = SET 0E02 then SET 0E7F. **0E7F is acked twice**, ~0.42 s apart: wait for the second ack
   under the request lock, or it resolves the next request.
4. **EQ read** = SET 0E01 `ff` → NOTIFY 0E02 (3 parts). The dump **sometimes doesn't come**
   (always straight after a write, now and then otherwise): retry up to 3×.
5. **Every process sees every reply** (tray + CLI share the dongle). A reply to someone else's request
   must not resolve ours, so match on op+cmd and tolerate strays.
6. **Keepalive** op 04 cmd 0043 once a second, no reply (as QuantumService). Configurable, 0 = off.
7. **Headset off ≠ dongle gone**: dongle present but no battery reply → "headset off"; re-poll every 5 s,
   and immediately when any NOTIFY arrives.
8. **Mic mute**: follow 0C03, debounce 0.6 s (plug-in bounces ~0.5 s, every change repeated ~4×),
   set PipeWire mute only if it differs. Read 0C03 once on connect. Desktop mute → headset: no command known.
9. **Game/Chat wheel** (0014, `0x80 + pos`): display only; the headset mixes by itself.

## Verified vs. not

Verified on the headset from Linux (2026-12-01): battery, name, serial, wheel, sidetone read, mic
present/muted, mic-mute sync, EQ write/read (Flat, Bass Boost audible, one custom curve), sidetone
write (Low clearly audible, then off).
Not yet: EQ names longer than 10
characters, any command not in `PROTOCOL.md`.

## Open choices

- **GUI (decided 2026-12-01)**: tray via `ksni` (StatusNotifierItem; Plasma draws the menu, we draw
  the icon) + window in **Slint**, **neon cyan/magenta cyberpunk** look. Palette: bg `#07070d`, panel
  `#0d0f1a`, cyan `#00f0ff`, magenta `#ff2bd6`, amber `#ffb000`, red `#ff3355`; glow via drop shadows,
  angled panel corners, optional scanlines, OFL mono/condensed font. Mockup: `qtach-tray/ui/app.slint`
  (static values, `slint-viewer qtach-tray/ui/app.slint`). Frameless (`no-frame`), our own title bar:
  the Rust side must wire `start-drag` → winit `drag_window()`, plus minimise and close (hide to tray).
  Pages: STATUS (STATUS: battery, Game/Chat mix, active EQ | MIC: LIVE (red)/MUTED/UNPLUGGED + wave,
  sidetone chips; LEVELS: Game/Chat/Mic; SIGNAL: Game/Chat waves), EQ (PRESETS: one dropdown, built-ins
  tagged first, then **saved EQ curves**, SAVE AS / DELETE; EQ CURVE: 10 sliders), SYSTEM in two columns
  (device: UNIT, battery alerts, keepalive | behaviour: startup (login, hidden), mic mute-sync, scanlines). Faint background grid; animated `Wave` bars (STATUS "SIGNAL",
  MIC page) are fake motion now; feed their `level` from PipeWire peak levels of the Game/Chat/Mic nodes
  (monitor streams) and stop the window (and `animation-tick`) while it's hidden. **No general profiles**: only EQ curves are saved, host-side in
  `~/.config/qtach/eq.toml` (name ≤ 10 ASCII, written to the headset as the EQ name).
- **EQ in the GUI**: not in the Python window on purpose. Build it in Rust: 10 sliders, read on open,
  write ~0.3 s after the last drag, presets menu.
- **Threads vs async**: the Python design is two threads (io + supervisor) plus futures; a single
  `mio`/`tokio` loop with a request queue is the natural Rust shape.
- Layout suggestion: a library crate (`protocol`, `eq`, `commands`, `device`) + `qtach` CLI binary +
  `qtach-tray` binary.

## Suggested order

1. `protocol` + `eq` + `commands` (pure) with the shared fixtures, so they're checked without hardware.
2. `hidraw` + `device` and the `qtach` CLI; compare `qtach info` / `qtach eq` with the Python output.
3. `micsync`, `audio`, config, alerts.
4. Tray + window (after the GUI choice), EQ sliders.
5. Switch `install.sh` over; delete the Python only when the Rust tray has run for a while.
