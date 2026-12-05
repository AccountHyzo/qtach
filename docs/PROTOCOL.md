# JBL Quantum 650 Wireless — vendor protocol

Decoded from JBL QuantumService on Windows (USBPcap, 2026-11-30) and checked on Linux.
Framing is implemented in `src/qtach/protocol.py`; named commands in `commands.py`.

## Transport

- USB dongle `0ecb:2125`. The vendor HID interface number changes between plugs (3 or 5),
  so find it by the report descriptor: usage page `0xFF12` holds reports 0x86 / 0x87 / 0x88.
- Host → headset: **feature report 0x88** (SET_REPORT, 64 bytes).
- Headset → host: **input report 0x86** on the interrupt IN endpoint.
- Reports 0x06/0x07 (usage page `0xFF13`) are declared but unused so far.

## Frame

```
88|86  00  DD  op  00  nparts  part  len(2)  payload[len]
```

| op | meaning |
|----|---------|
| 01 | GET |
| 02 | SET |
| 03 | NOTIFY (pushed by headset) |
| 04 | KEEPALIVE: QuantumService sends cmd `0x0043` once a second, no reply |

| payload | layout |
|---------|--------|
| GET request | `cmd(2)` |
| SET request | `cmd(2) dlen(2) data` |
| GET reply / NOTIFY | `status(2) cmd(2) dlen(2) data` |
| SET reply | `status(2)` |
| unsupported command | GET reply with `cmd = 0000`, data = the requested cmd |

Long messages are split over several reports (`nparts` > 1); join the payloads in order.

## Commands

From QuantumService's startup sequence. **Bold** = identified.

| cmd | op | reply data (example) | notes |
|-----|----|----------------------|-------|
| **000D** | GET, NOTIFY | `5a` | **battery %**; pushed on every change |
| **0006** | GET | ASCII | **product name** "JBL Quantum 650" |
| **0008** | GET | ASCII, 16 chars | **serial number** |
| **0E01** | SET | `ff` | **requests EQ dump**: headset answers with NOTIFY 0E02 |
| **0E02** | SET, NOTIFY | 149–159 bytes, 3 parts | **EQ parameters**: header, 10 bands, preset name. See [EQ](#eq) |
| **0E7F** | SET | 858 bytes, 16 parts | **EQ DSP coefficients**, computed by the host. See [EQ](#eq) |
| **0014** | GET, NOTIFY | `b2` | **Game/Chat wheel**: `0x80 + pos`, pos 0..100. `0x80` = full Game, `0xb2` (50) = centre, `0xe4` = full Chat. Pushed on every wheel step (dual layout, 2026-12-01). Mixing is done in the headset; this only reports the position |
| 003F | GET | `01` | polled first, twice: connection state? |
| 0003 | GET | `32 00` | |
| 0035 | GET | `ff` | |
| **0023** | GET, SET, NOTIFY | `01` | **Sidetone**: bit 7 = on, bits 0–1 = level 1 Low / 2 Medium / 3 High. SET `81`/`82`/`83` = on at that level, SET `00` = off. Every SET is acked, then NOTIFY with the new state; after off the NOTIFY keeps the level (`01`–`03`). See [Other settings](#other-settings) |
| **0C00** | GET, NOTIFY | `7f` | **Mic plugged in**: `ff` = plugged in, `7f` = unplugged. Bounces on plug-in. See [Mic plug and mute](#mic-plug-and-mute) |
| **0C03** | GET, NOTIFY | `ff` | **Mic muted**: `ff` = muted, `7f` = live. Unplugging forces `ff`. Every change is pushed ~4 times |
| 0012 | GET | `08 87` | firmware version? |
| 0005 | GET | `01` | |
| 0001 | GET | `40 00` | |
| 0004 | GET | `26 21` | firmware / hardware version? |
| 000C | GET | `19 1e 0c` | version or date? |
| 0010 | GET | `7f` | |
| 0F80 | GET | `b0` | |
| 0F81 | GET | `b1` | |
| 003C | GET | unsupported | |
| 0E7E | GET | unsupported | |

## EQ

Decoded 2026-12-01 from `captures_settings/20261201-123924-eq` (QuantumENGINE on Windows, dual
layout). Implemented in `src/qtach/eq.py`. `tests/test_eq.py` reproduces all 7 captured
parameter/coefficient pairs **byte for byte** (vectors in `tests/data/eq_vectors.json`). Analysis
tools for Windows (no Python needed): `tools/hid-messages.ps1` (reassembles messages from a pcap
into JSON), `tools/eq-decode.ps1`, `tools/eq-coef.ps1`, `tools/eq-encode-check.ps1`.

Every EQ change in QuantumENGINE is **two SETs, in this order**, each acked with status `0000`.
The coefficient SET got two acks.

1. **`0E02` parameters**: what the headset stores and dumps back after `SET 0E01 ff`.
2. **`0E7F` coefficients**: what the DSP runs. The host computes them from the parameters.

QuantumENGINE has 10 fixed bands (31, 62, 125, 250, 500 Hz, 1, 2, 4, 8, 16 kHz), gain −12…+12 dB,
type 1 (peaking), Q 1.0. Its UI never changes the type or Q (capture step E8 had nothing to change).
There is no EQ on/off switch (E10).

### `0E02` parameters (149 + name length bytes)

```
preset(1) 01 nbands(1) u32 0 u32 samplerate 00×8          19-byte header
nbands × [ type(1) freq(f32) gain(f32) q(f32) ]           13 bytes each, little-endian floats
name                                                       ASCII, rest of the data, no terminator
```

- preset: `00` Flat, `50` Bass Boost, `c1` custom. A custom curve edited back to all-zero went
  back to `00`, but one saved under its own name ("NEW") stayed `c1`.
- samplerate: `48000` in the host's SETs. The headset's own NOTIFY dump also said `48000` when read
  from Linux (2026-12-01 13:42); an earlier note of `0x30` (48) is unconfirmed. Always write `48000`.
- name: "BASS BOOST", "FLAT", "FLAT (1)", "NEW" seen. The maximum length is unknown.

### `0E7F` coefficients (always 858 bytes)

```
00 4c 03 04 00 00 00                                       0x034c = 844 bytes of sections, 4 sections
4 × section:
  id 00 67 00 nfilters(0a) 00                              id 01/02/05/06 = 44.1/48/88.2/96 kHz
  nfilters × [ b0  b1/2  b2  a1/2  a2 ]                    Q1.23, 4 bytes each (see below)
  make-up gain                                             Q6.18
03 08 00  u32 peak  u32 peak                               peak of the curve in 0.01 dB
```

- **Number format:** signed 24-bit fixed point stored as `[mid, hi, 00, lo]`. Example: 1.0 →
  0x7fffff → `ff 7f 00 ff`; 1/1.19 → 0x6b9022 → `90 6b 00 22`.
- **Filters:** RBJ audio-EQ-cookbook peaking biquads, normalised by a0, at the section's sample
  rate. b1 and a1 are stored halved.
- **Order:** stable sort by gain, highest first (boosts, then flat bands, then cuts; band order on
  ties). The capture with 31 Hz +1 and 16 kHz +12 (16k first) rules out "boosts in band order".
- **Normalisation:** every filter's b-coefficients are divided by its own b0. The first filter's
  are then multiplied by **1/1.19** (−1.51 dB headroom). The section's **make-up gain** is
  `1.19 × Π b0` over all filters (flat: 1.19 = `c2 04 00 8f`). So the overall level is unchanged.
- **Peak field:** max of the cascade's magnitude response on 200 log-spaced points from 20 Hz to
  22050 Hz, rounded to 0.01 dB. A result ≤ 0 is sent as `1`, or as `0` if any band is cut (fitted
  to: flat 1, 1 kHz −12 → 0, 1 kHz +12 → 1200, 31 Hz +12 → 1198, Bass Boost → 925).
- Identical curves give identical blocks, whatever the name or preset byte.

**Written from Linux (2026-12-01 13:43, `Headset.set_eq` path, captured bytes):** Flat (no-op), then
Bass Boost. Each SET 0E02 is acked once; SET 0E7F is acked twice, ~0.42 s apart, as on Windows.
`SET 0E01 ff` read back exactly what was written. Bass Boost was **clearly audible**, so the DSP runs
the host-computed coefficients. Restored to Flat afterwards.
Then a **custom curve not captured from QuantumENGINE** (`qtach eq -- -2 0 0 0 0 0 0 3 3 0`, preset
`c1`, name "QTACH") was written and read back correctly.

Quirk: right after an EQ write, the first `SET 0E01 ff` is acked but the dump doesn't come (seen
every time when asking straight after the second 0E7F ack; ~1 s later it works). Fresh reads
occasionally miss it too. `Headset.read_eq` asks up to 3 times. Pre-test state saved in `captures_linux/eq-before-1342.json`.

Open: what `00 67 00` in each section header and `03 08 00` before the peak mean (they never change).
A sender other than QuantumENGINE hasn't been tried yet. The first write from Linux should be a
curve that was captured (e.g. Flat, then Bass Boost), with a read-back via `0E01`.

## Other settings

From `captures_settings/20261201-131439-misc` (2026-12-01, QuantumENGINE "misc" run).

| setting in QuantumENGINE | where it goes |
|---|---|
| **Sidetone** Off / Low / Medium / High | headset: HID **0x0023** (see the command table) |
| **Mic gain** 0–100 | standard USB audio: `SET_CUR` Volume (`wValue 0x0200`) on feature unit 6, interface 2 (`wIndex 0x0602`), signed 1/256 dB: 100 → `0x0000` (0 dB), 0 → `0xb600` (−74 dB). QuantumENGINE animates the slider with ~30 intermediate SET_CURs. On Linux this is just the ALSA/PipeWire mic volume |
| Mic test, DRC, Noise reduction Off/Low/Mid/High, Noise gate Off/Low/Mid/High | **nothing over USB**: host-side, in the "JBL Capture Effect" APO on the mic endpoint (QuantumUSBAudio.inf), like spatial sound |

Sidetone sequence as captured (SET → ack → NOTIFY):

```
SET 0023 83   ack   NOTIFY 0023 83      High, on
SET 0023 81   ack   NOTIFY 0023 81      Low, on
SET 0023 82   ack   NOTIFY 0023 82      Medium, on
SET 0023 00   ack   NOTIFY 0023 02      off (remembers Medium)
```

The startup GET 0023 → `01` therefore means sidetone off, level Low.

**Written from Linux (2026-12-01):** `qtach sidetone low` → ack, NOTIFY `0023 81`, GET `81`, and
clearly audible. Then `qtach sidetone off`.

## Mic plug and mute

From `captures_settings/20261201-132141-micplug` (Windows, 2026-12-01): unplug/plug the
detachable mic twice, mute/unmute with the headset's button, unplug and replug while muted.

The headset reports both events **twice, on two channels**:

1. **Vendor NOTIFYs** (report 0x86): `0C00` mic present (`ff`/`7f`), `0C03` mic muted (`ff`/`7f`).
   - Unplug: `0C00 7f`, then `0C03 ff` (unplugging mutes).
   - Plug-in **bounces** for ~0.5 s, e.g. `0C00 ff 7f ff 7f ff` and `0C03` flipping 7 times,
     ending at `0C00 ff`, `0C03 7f` (live). That happened even when the mic was muted before unplugging.
   - Mute button: `0C03 ff` ×4. Unmute: `0C03 7f` ×4.
2. **Standard HID**, input report **0x2F** on the dongle's HID interface (EP 0x82), **one report
   per change, sent after the bounce has settled**: `2f 02` = muted, `2f 00` = live. Unplugging
   sends `2f 02`, plugging in sends `2f 00`, and the button does the same.

Report 0x2F is the Telephony "Headset" collection in the report descriptor:

```
05 0b 09 05 a1 01          Usage Page Telephony, Usage Headset, Collection Application
85 2f                      Report ID 0x2F
09 20 95 01 81 22          input bit 0: Hook Switch   (Data,Var,Abs,No Preferred State)
09 2f 95 01 81 22          input bit 1: Phone Mute    (Data,Var,Abs,No Preferred State)
09 24 09 21 09 97 09 2a 09 50 95 05 81 06   input bits 2-6: Redial, Flash, 0x97, Line, Speed Dial (Rel)
09 07 05 09 09 01 95 01 81 02               input bit 7: Button 1
05 08 85 2f 09 17 09 09 09 18 09 20 09 21 09 2a 95 06 91 22 95 02 91 01
                           output (LED page): Off-Hook, Mute, Ring, Hold, Microphone, 0x2A + 2 bits pad
c0
```

**Windows** treats Phone Mute as a state and **never writes the LED output report** (nothing
host→device in the whole capture apart from QuantumService's 0x88 reports).

**On Linux** (probed 2026-12-01 with `tools/micmute_probe.py`, log `captures_linux/micmute-1333.txt`,
KDE Plasma on Wayland, dual layout): hid-input maps Telephony Phone Mute (`0x000b002f`) to
`KEY_MICMUTE` on its own input device (with `LED_MUTE`, exposed as `inputN::mute`). The state
becomes a **held key**: `2f 02` = press (and the key stays down while muted), `2f 00` = release.
No `EV_REP`, so the kernel doesn't repeat it.

- **No LED feedback loop**: in the whole run the host never wrote LED_MUTE or any output report,
  and toggling mic mute in KDE sent nothing to the dongle. (The earlier loop theory was wrong.)
- **The spam** (KDE's mic mute OSD flickering) happened exactly on the *press* events (button
  mute, unplug) and not on releases, while the PipeWire source mute did not change. Most likely
  KDE re-fires its "Mute Microphone" shortcut while the key is held.
- **Stuck mute**: there are two separate mutes. The headset's own (button/unplug) and PipeWire's
  software mute on `pro-input-0`, which WirePlumber saves in `~/.local/state/wireplumber/stream-properties`
  and restores on every replug/boot. Nothing synced them: the headset said live while PipeWire
  stayed muted. (`~/.config/plasmaparc` `GlobalMuteSourcesMutedDevices` also still named the old
  chat-only `mono-fallback` source.)

**Fix (2026-12-01):**
- `packaging/72-jbl-quantum.hwdb`: `evdev:input:b0003v0ECBp2125*` → `KEYBOARD_KEY_b002f=reserved`,
  so the state no longer arrives as a key (installed by `install.sh`). **Confirmed:** no more spam
  on button mute or unplug (2026-12-01).
- qtach-tray (`src/qtach/micsync.py`) reads `0C03` on connect and follows its NOTIFYs. After 0.6 s
  of quiet (plug bounce, ×4 repeats) it sets the PipeWire mic mute once if it differs. Checked live:
  PipeWire went from muted to live to match the headset. Desktop mute → headset: no command known.

## Spatial sound (host-side, not a headset feature)

QuantumENGINE's spatial sound runs **on the PC**, not in the headset (checked 2026-12-01 in
`QuantumUSBAudio.inf` and the registry). The INF installs the Q650 Game interface (MI_00) as
`QuantumAudio.Game.SysFxSpatialAPO`:
- The Windows endpoint is declared **7.1** (`PKEY_AudioEndpoint_PhysicalSpeakers 0x63F`, 48 kHz),
  so games render 8 channels.
- An endpoint-effect APO, `{3D640EF5-6952-3BE3-9ED4-D2D20BC847B3}`, "JBL 3D effect & Equalizer",
  `C:\Windows\System32\JBLQuantumENGINE\apo\SpatialAPO.dll` (Harman, 2024), turns that into binaural
  stereo before the audio reaches USB. It's JBL's own code, not Dolby.
- The dongle only ever receives 2-channel PCM on EP 0x01 (Game).

**Confirmed by capture** (`captures_settings/20261201-131111-spatial3`, 2026-12-01): spatial
on → off → on, then Room Size Medium → Large → Medium and Medium → Small → Medium. Over 86 s the
dongle got only the 1 Hz keepalive (89 reports), nothing from the headset, and no USB audio class
requests or alt-setting changes. QuantumENGINE's spatial options (on/off, Room Size
Small/Medium/Large) never leave the PC.

So there is no headset command to switch it on. The Linux equivalent is a PipeWire filter-chain
virtual 7.1 sink with an HRIR (e.g. a HeSuVi or SOFA spatializer) feeding "JBL Quantum 650 Game".
That won't be JBL's tuning (the HRTF is inside SpatialAPO.dll). Not done yet. The EQ, on the other
hand, does run in the headset (0E7F coefficients, see [EQ](#eq)).

## USB audio modes and the Game/Chat wheel

> **Solved (2026-12-01 12:07): boot with `usbcore.quirks=0ecb:2125:a`.**
> The dongle picks dual or chat-only from **how the host reads its string descriptors before
> SET_CONFIGURATION**. Linux by default reads each string with a single 255-byte request, and the
> dongle then drops to chat-only about 400 ms after enumeration starts. With quirk `a`
> (`USB_QUIRK_STRING_FETCH_255`) Linux reads 2 bytes (the length) and then the full descriptor,
> as Windows does, and the dongle stays dual. Verified on cold plugs with `packaging/qtach-mode-probe`
> (logs + usbmon in `captures_linux/`):
>
> | run | change | result |
> |-----|--------|--------|
> | 11:49, 11:51 | exact Windows CDC handshake to the bootloader (`--mode windows`) | chat-only |
> | 11:54 | no hid-generic bind, so no LED output report 0x2F (`--hold-hid`) | chat-only |
> | 12:01 | kernel doesn't configure; we SET_CONFIG + vendor HID within 15 ms (`--ping`) | chat-only (the SET_REPORT was never ACKed) |
> | 12:05 | quirks `aid` | **dual** |
> | 12:06 | quirk `i` only (no DEVICE_QUALIFIER) | chat-only |
> | 12:07 | quirk `a` only | **dual** |
>
> Without the quirk, the drop always lands 400–430 ms after the first address-0 request, whatever
> the host does after SET_CONFIGURATION. Everything below about bootloader hand-offs and host
> detection is the history of the investigation.

The dongle `0ecb:2125` comes up in one of two USB layouts. This is why the HID interface
number changes between plugs:

| layout | interfaces | playback streams | HID |
|--------|-----------|------------------|-----|
| dual (normal) | 6 | 2: Game + Chat (`cannot get freq at ep 0x1` / `ep 0x2` in dmesg) | if 5 |
| chat-only | 4 | 1 (interface 0 is named "JBL Quantum 650 Wireless Chat") | if 3 |

On Linux, every plug goes through the same steps (seen on 2026-11-30 and 2026-12-01):

```
+0.00 s  0e8d:0003  MediaTek bootloader, CDC-ACM            ~0.6 s
+1.40 s  0ecb:2125  dual layout, HID if5                    ~0.3 s
+1.70 s  disconnect, 1 ms after usbhid binds HID if5
+2.20 s  0ecb:2125  chat-only layout, HID if3               stays
```

**Not caused by Linux drivers:** with `usb5/interface_authorized_default=0` (no driver bound to any
interface), the dongle still switched after about 260 ms (2026-12-01). Before the switch the host
had only done standard enumeration. Most likely the dongle identifies the host from its enumeration
pattern: Windows asks for an MS OS string descriptor (`0xEE`) and uses its own order and lengths for
descriptor requests. A host that doesn't look like Windows then gets the single-stream (console)
layout.

**Userspace can't get in first (tested 2026-12-01 with `packaging/qtach-msos-probe`):**
- udev `RUN` fires about 1 s after enumeration, which is too late.
- The devtmpfs node `/dev/bus/usb/BBB/DDD` only shows up (inotify) once the kernel has finished
  setting up the device (about 300 ms after "New USB device found", together with the HID bind),
  which is the moment the dongle disconnects. The probe got ENODEV.
- In the chat-only layout, string `0xEE` STALLs, so there is no MS OS descriptor in that mode.
- Chat-only config descriptor: 224 bytes, 4 interfaces. AS if1 = 2 ch out on EP 0x01, AS if2 =
  1 ch in on EP 0x81, 16-bit, 16 kHz / 48 kHz. HID if3, EP 0x82.

Next: capture a Windows enumeration from before plug-in. Whatever Windows sends in the first
~300 ms (beyond standard descriptor reads) is what keeps the dongle in its dual layout. A fix on
Linux would then have to be kernel-side (a usbcore quirk or a small driver), or a USB reset sent
from userspace followed by those requests.

**Windows capture of a switch to dual (2026-12-01, `captures_switch/20261201-111643`, decode with
`tools/usbpcap-setup.ps1`):** the "Windows host detection" idea above is probably wrong. The dongle
also starts single-stream on Windows (HID on MI_03), and Windows has cached `osvc = {0,0}` (no MS OS
descriptor). It went dual only after the MediaTek bootloader appeared:

```
11:18:44.5  dongle unplugged by hand (after switching the headset to BT and back, it wouldn't relink)
11:18:48.88 0e8d:0003 bootloader, usbser.sys (COM7):
            SET_CONFIGURATION 1, SET_INTERFACE if1 alt0, GET_LINE_CODING (-> 00 c2 01 00 00 00 08),
            SET_CONTROL_LINE_STATE 0, SET_LINE_CODING 115200 8N1, GET_LINE_CODING,
            SET_CONTROL_LINE_STATE 0 x2. Bulk IN read posted, no bulk OUT data.
11:18:49    bootloader gone
11:18:50.26 0ecb:2125 dual, 6 interfaces, and it stays dual: standard enumeration, UAC GET_CUR/MIN/MAX/RES
            on FU 0x0a (if0), 0x02 and 0x06 (if2), SET_INTERFACE alt0, SET_IDLE if5, then QuantumService
            HID traffic from +262 ms
```

Windows saw the bootloader only on 2026-11-30 15:05:18 and 2026-12-01 11:18:48. Both times the
dongle came up dual 2 s later. The single-stream arrivals (2026-11-30 15:02, 2026-12-01 11:07) were
Windows **boots** (system start 15:02:13; services 11:07), not replugs. The dongle stayed powered
through the reboot from Linux and kept the single-stream mode it had chosen there. So **the mode is
chosen at a cold power-up of the dongle (bootloader hand-off) and then kept across host reboots**:
a cold plug on Windows gives dual, a cold plug on Linux gives single. Leading hypothesis: the firmware's dual/single choice is made around
the bootloader hand-off, and the CDC handshake (or its timing) is what differs from Linux. On Linux,
cdc_acm sets 9600 8N1 at probe and raises DTR/RTS on open, while Windows used 115200 8N1 with DTR/RTS
low. Not tested yet.

So on Linux the dongle switches **itself** from dual to chat-only. Something the host does or
doesn't do during those first 300 ms triggers it. Unknown so far: Windows probably sends a request
that Linux doesn't (an MS OS descriptor, a UAC sample-rate request...). To find it, capture an
enumeration on Windows, starting USBPcap *before* plugging the dongle in. In the chat-only layout,
Linux has one ALSA card with one `PCM Playback Volume` (0..74).

**Game/Chat wheel, dual layout (tested 2026-12-01 11:35, after a warm reboot from Windows kept the
dongle dual):** each wheel step sends **NOTIFY 0x0014** with one byte, `0x80 + pos` (pos 0..100,
centre `0xb2`). Turned to the Game end it read `0x80`, to the Chat end `0xe4`. `qtach get 0x0014`
reads the current position. The ALSA volumes did **not** change, but the balance **is applied by
the headset/dongle itself**. In a tone test (2026-12-01 11:39: 220 Hz hum on Game, 880 Hz beeps on
Chat, wheel end to end several times) the Game end made Chat quieter, and the Chat end made Game
quieter or silent. The host's volumes stayed at 51/54. Linux needs no host-side mixing, so the
notify is only useful to show the wheel position. The asymmetry may be perceptual (a quiet 220 Hz
tone is hard to hear) and wasn't measured.

Stream mapping in the dual layout (sysfs `interface` strings):

| USB | name | stream | ALSA | PipeWire (pro-audio) |
|-----|------|--------|------|----------------------|
| if0 AC (FU 0x0a → Speaker) + if1 AS, EP 0x01 | "…Wireless Game" | Game | dev 0, `PCM` index 0 | `pro-output-0` |
| if2 AC (FU 0x02 → Headset, mic FU 0x06) + if3 AS, EP 0x02 | "…Wireless Chat" | Chat | dev 1, `PCM` index 1 | `pro-output-1` |

The warm-reboot result confirms the cold-power-up hypothesis above: booted from Windows into Linux
without unplugging, the dongle stayed dual (6 interfaces, HID if5).

**Game/Chat wheel (tested 2026-12-01, chat-only layout):** turning it from end to end sent **no**
vendor report (not on 0x86, not on the raw hidraw node) and **did not change** the ALSA volume.
In this layout the mixing is done inside the headset or dongle, so the host can't see it.
**Still to do:** repeat the test in the dual layout. Watch both ALSA playback volumes
(`amixer -c <card> contents`) and `qtach monitor`; the wheel may show up as a UAC volume change on
one of the streams.

Also seen:
- `0ecb:2126`, same serial, briefly at boot: this is probably the headset itself over its USB-C cable.
- `0e8d:0003` (MediaTek, CDC-ACM `ttyACM0`) for about 1 s on 2026-11-30 15:51 between two
  enumerations: the chip's bootloader/download mode. Don't send it anything.

## How to identify more

1. **Read-only, on Linux:** `qtach monitor` prints every message. Press headset buttons, turn
   the volume or mic-monitoring wheel, mute the mic, plug in the charger, and watch which
   NOTIFY appears. `qtach get 0x00XX` reads a value before and after a change.
2. **Settings (SET):** capture on Windows with `capture-settings.ps1` (plan: `docs/CAPTURE-EQ-RGB.md`) while changing *one* setting in
   QuantumENGINE at a time (EQ band, sidetone, auto-off timer, voice prompts…), and note the
   time of each change. Add the command to `commands.py` before building UI for it.
3. Only send SET values that were seen in a capture: an unknown write could change state the
   headset keeps across power cycles.
