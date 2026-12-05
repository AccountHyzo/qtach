# Roadmap

Open work, roughly in order. Protocol details live in [PROTOCOL.md](PROTOCOL.md).

## Next

### Device parity: remaining pieces
**Done 2026-12-05:**
- **Model table** (`qtach-core/src/model.rs`): USB/Bluetooth matching, control per link, and
  `Caps`. The window is driven by caps, not `link == "LINK"`.
- **Unified battery** (`battery.rs`): one reading (single level or L/R buds, charging when known,
  stale when the buds' channel is held elsewhere) from HID, BlueZ or the buds; the tray and window
  read only that.
- **Per-headset (and per-bud) low-battery alerts** (`alerts::DeviceAlerts`): the Wave Beam 2 and a
  Bluetooth 650 now warn too.
- **Universal EQ** (`eq::EqSpec` / `EqState`): one EQ page for every model, labels from the real
  frequencies, ±range and step per model (650: ±12 dB in 1 dB, Wave Beam 2: ±6 dB in 0.5 dB).

Still open:
- **Wave Beam 2 custom bands:** generate the `0x0E03` coefficients and the `0x0A01` stored-key
  writes, then set `buds::EQ_SPEC.custom` (the page becomes editable by itself). Confirm the app's
  real gain range and step first (±6 / 0.5 is assumed).
- **Case battery** and earbud **charging state**: not seen on the channel yet.
- **Transport trait:** HID now, RFCOMM for the buds; worth it once a third transport appears.
- The CLI (`qtach battery`, `qtach eq`) still speaks only to the 650's HID session.

### JBL Quantum 400 (`0ecb:2039`, wired USB): decode the protocol
Detected and shown as connected, with no controls yet.
- It does **not** use the 650 protocol: there's no vendor page `0xFF12` and no 63-byte reports
  `0x86/0x87/0x88`. Instead it has about 17 small feature reports (`0x4a`–`0x67`, 1–16 bytes)
  plus report `0x01` (61 bytes).
- Audio: **two outputs** (game and chat as separate interfaces) plus mic.
- To do: Windows captures of JBL QuantumENGINE driving it, like `capture.ps1` for the 650, then
  map the reports to EQ, sidetone, RGB and so on.

### Done 2026-12-03
- **LEVELS for the Quantum 400:** same Game/Chat/Mic layout as the 650 (if1 Game, if4 Chat, if3
  Mic), put in Pro Audio by `packaging/51-jbl-quantum.conf`. The sliders follow whichever headset
  the link detection picks (`LinkInfo::audio`).
- **Model-free node names:** "JBL Quantum Game / Chat / Mic" for both. The tray turns the dongle's
  card off while its headset is off (and back on when qtach quits), so the names stay unique.
  Two headsets in use at once is not a goal.
- **Wired headset tray icon:** a cyan headset instead of the "unknown" battery.

## Later

### JBL Wave Beam 2 (True Wireless In-Ear)
A different kind of job from the Quantum 400, because it's Bluetooth-only.

**Done (2026-12-03):** detected over Bluetooth; per-bud L/R battery, ANC modes, EQ presets and one
volume slider in the tray (`qtach-core/src/buds.rs`). Not yet: custom EQ bands, Voice Aware, auto
power off/standby, find my bud, gestures (commands decoded in [WAVE-BEAM-2.md](WAVE-BEAM-2.md)).

**What BlueZ shows** (connected 2026-12-03)
- Name `JBL Wave Beam 2`, modalias `bluetooth:v0094p0123d1000`, class `0x240404` (audio headset).
- `Battery1.Percentage`: one combined level (read 100). No left/right/case split.
- Service UUIDs: A2DP/AVRCP/HFP/HSP and PnP as expected, plus **SPP `0x1101`** and two vendor
  UUIDs: `df21fe2c-2515-4fdb-8886-f12c4d67927c` and `00000000-0000-0000-0099-aabbccddeeff`. No
  BLE GATT services were exposed, so the control channel is most likely **RFCOMM** (SPP or one of
  the vendor UUIDs).
- **Probed 2026-12-03:** the control channel is **RFCOMM 3**. Battery (including both buds) is
  pushed every 20 s without any request. Framing and messages: [WAVE-BEAM-2.md](WAVE-BEAM-2.md).
- **Snooped the JBL app 2026-12-03:** commands for ANC modes, EQ presets/bands, Voice Aware, auto
  power off, auto standby and find my bud are decoded. Next: add them to qtach (needs the
  model/transport abstraction above for the UI).

**Different from the Quantum line**
- **No USB path:** there's no dongle, and the case's USB-C is charge-only (plugged into the PC on
  2026-12-03: no USB device, no kernel messages), so there's no hidraw device. Nothing in `hidraw.rs` and `device.rs` applies (feature reports, `0xFF12`
  reports, keepalive).
- **Control goes over a proprietary Bluetooth channel:** see the UUIDs above. The JBL Headphones
  app on Android reads **ANC, left and right battery, EQ** and more, so all of that is available
  on this channel (confirmed 2026-12-03); touch controls probably are too. Next step: find which RFCOMM channel
  the JBL Headphones app opens (`sdptool records <addr>` or the HCI snoop log), then decode it.

**How to reverse-engineer it**
- On Android, enable **Bluetooth HCI snoop log** in Developer options. Use the JBL Headphones app
  to change EQ, ANC and so on, then pull the log (via a bug report) and open it in Wireshark. Note
  what you changed and when, like with the 650 captures.
- On Linux, `btmon` works while connected, but the app has to be driving the buds to see the
  commands, so Android is the practical route.

**Libraries:** the Rust BlueZ libraries `bluer` and `zbus` can do GATT/RFCOMM. Neither is a
direct dependency yet; `zbus` is already in `Cargo.lock` through `ksni`.
