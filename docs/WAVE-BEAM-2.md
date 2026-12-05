# JBL Wave Beam 2: Bluetooth control channel

Notes from 2026-12-03: passive probing on Linux (nothing sent), then an Android HCI snoop log of
the JBL Headphones app (GrapheneOS, Pixel 6). Raw captures and scripts are in
`captures_linux/wave_beam_2/`:
- `sdp.py <addr> <uuid>` dumps SDP records.
- `rfcomm_listen.py <addr> <channel> <seconds>` opens a channel and prints what arrives.
- `snoop_rfcomm.py <out.btsnoop> <seconds>` records the phone's snoop stream and decodes channel 3;
  `--file <in.btsnoop>` decodes a saved one. The phone serves the stream on its loopback port
  8872 only, so first run `adb forward tcp:8872 tcp:8872` (wireless debugging works).
- `phone_1733.btsnoop` / `phone_1733_decoded.txt`: the app session below.

## Transport

- Bluetooth only. The case's USB-C is power only: plugged into the PC it enumerates nothing.
- **One controller at a time:** the buds connect to several devices at once (audio), but only one
  can hold the control channel. While the phone's JBL app has it, connecting to RFCOMM 3 from the
  PC is refused (`ECONNREFUSED`); disconnect the phone to control them from qtach.
- BlueZ name `JBL Wave Beam 2`, modalias `bluetooth:v0094p0123d1000`. BlueZ `Battery1` gives
  one combined level.

SDP records:

| RFCOMM ch | Service | UUID |
|---|---|---|
| 1 | Headset (HSP) | `0x1108` |
| 2 | Hands-Free (HFP) | `0x111e` |
| **3** | **SerialPort (vendor)** | `00000000-0000-0000-0099-aabbccddeeff` |
| 7 | Google Fast Pair | `df21fe2c-2515-4fdb-8886-f12c4d67927c` |
| 11 | SerialPort (plain SPP) | `0x1101` |

**Channel 3 is the control channel.** The buds push status on it without being asked. Channel 11
stayed silent for 10 s.

## Framing

```
05 | type | len (u16 LE) | id (u16 LE) | payload (len - 2 bytes)
```

Several frames can arrive in one read; split them by `len`. Types: **`5a` command** (app → buds),
**`5b` response**, `5c`/`5d` notifications (buds → app). This matches the framing of Airoha's RACE
protocol (unconfirmed). If it is RACE, the same channel also carries firmware-update and flash
commands: **only send commands seen from the app**.

**Relay to the other bud:** `0x0D01` wraps a whole frame for the partner bud:
`0D01: 05 0c 05 5a <len u16> <inner id u16> <inner payload>`. The app sends every setting write
twice: once relayed with `0x0D01`, once directly.

## Commands from the JBL app (snoop log, 2026-12-03 17:34–17:43)

Times are the app's frames; the user's notes were within a few seconds.

**ANC: `0x0E06`**, the buds echo the payload in the `5b` response and send it again on join.

| setting | payload |
|---|---|
| Noise cancelling (ANC on) | `00 0a 01 01 01` |
| TalkThru | `00 0a 09 04 01` |
| Ambient Aware | `00 0a 0a 04 01` |
| ANC off | `00 0b 01` (response `00 0b 01 00 00 00 00`) |

**EQ:** one change sends, in order:
1. `0x0E2B`: band parameters (applied now). After `01 00 00 00`, 10 bands of
   `01 02 | freq i32 | gain i32 | freq i32 | q i32`, then a 4-byte trailer. Frequency and gain are
   in hundredths (`80 0c 00 00` = 3200 = 32 Hz; gain `90 01 00 00` = 400 = +4.00 dB,
   `6a ff ff ff` = -150 = -1.50 dB). Q `64` = 1.00. Bands: 32, 64, 125, 250, 500 Hz, 1, 2, 4, 8, 16 kHz.
   EQ off sends all gains 0 and `00 02` instead of `01 02`.
2. `0x0E03`: filter coefficients, computed by the app (like the Quantum 650's `0E7F`).
3. Stored with `0x0A01` (write key) on both buds: key `0xEF00` = the band list, `0xEF10` = the
   preset number, `0xEF20` = an unknown u32, `0xF27C` = the coefficients. Then `0x09FD 00 7c f2` and
   `0x0900 00 00 03`.

| preset (matched by time) | `0xEF10` value |
|---|---|
| EQ off | `01` |
| Jazz | `02` |
| Vocal | `03` |
| Bass | `04` |
| Club | `07` |
| Studio | `08` |
| Extreme Bass | `0a` |

The preset numbers are matched to the user's notes by time; `03` also appeared once at 17:37:08,
before Jazz, probably an extra tap.

**Other settings**

| setting | command | payload |
|---|---|---|
| Voice Aware on / off | `0x2C82` | `07 00 01` / `07 00 00`, each followed by `06 00 01 00` |
| Auto power off on / off | `0x2C82` | `01 00 01 00 08 07` / `01 00 00 00 08 07` |
| Auto standby (user: on / off) | `0x0A01` key `0xF518` | `00 00` / `01 00` (inverted: probably a "disable" flag) |
| Find my bud | `0x2C01` | `00 <bud> <on>`: `01 01` right on, `01 00` right off, `00 01` left on, `00 00` left off |
| Touch gestures | `0x0A0A` | 8 bytes of zeros, then relayed per bud; payloads not decoded |

Find my bud: the four frames came as right on, right off, left on, left off (17:42:20/28/42/50),
not in the order of the user's notes, so `<bud>` 1 = right is the likely reading.

**Reads the app makes on open**

| command | payload | reply | meaning |
|---|---|---|---|
| `0x0A00` (read key) | `02 f2 64 00`, `03 f2 64 00` | `0f 00` + "JBL Wave Beam 2" | device name (per bud) |
| `0x1C07` | `01 ff` | `00 01 ff 07` + "0.4.2.0" | firmware version |
| `0x0CD6` | `00` | `5b 00`, then `5d 00 00 64` | battery (100) |
| `0x0901` | `05 00` | `05 00 00 0a 00 00` | status field `05` |
| `0x0901` | `07 00` | `07 00 00 00 00` | status field `07` |
| `0x2C83` | `01 00` | `00 01 00 00 00 08 07` | auto power off state |
| `0x0E06` | (reply only) | `00 0b 01 00 00 00 00` | current ANC mode (off) |

## Messages seen passively

| id | type | payload | meaning |
|---|---|---|---|
| `0x0900` | `5d` | `14 00 00 XX` | Sent once on connect. `XX` is **not** "other bud connected": it was 0 at 18:27 while the other bud answered a relayed battery query. Meaning unknown. |
| `0x0901` | `5c` | `69 00 00 00`, then `69 00 00 01` | Sent on connect and after a bud joins. Some state going 0 → 1. |
| `0x0CD6` | `5d` | `00 00 64` | **Battery**, every 20 s. Last byte = percent (`0x64` = 100). The two zero bytes may select the bud (unconfirmed). |
| `0x0901` | `5c` | `65 00 00 64` | **Battery, main bud** (the one holding the link), every 20 s with `0x0CD6`. |
| `0x0901` | `5c` | `66 00 00 64` | **Battery, other bud.** Only in the burst when a bud joins, not in the 20 s report. |
| `0x0CD6` | `5d` | `00 00 PCT` | Answer to the battery query `0x0CD6 00`: **main bud**. |
| `0x0D01` | `5d` | `05 0d 05 5d 05 00 d6 0c 00 00 PCT` | Answer to the same query relayed (`0x0D01 05 0c 05 5a 03 00 d6 0c 00`, as the app sends it): **other bud**. |
| `0x0A00` | `5b` | `05 00 00 SS 01 02 14` | Reply to reading key `0xF2B5`: **SS = side of the main bud**, 1 left, 2 right. The main role moves to the other bud when the main one goes in the case. |
| `0x0D00` | `5d` | `00 00 05 xx 03 05` / `00 00 03 05` | **Connected buds**, pushed when one joins or leaves. Two entries (`05 xx` the other bud, `03 05` this one) with both out; one entry when a bud goes into the case. Doesn't say which side. |
| `0x0E06` | `5b` | `00 0a 01 01 01 00` | **ANC on** (current mode, reported when a bud joins). |
| `0x0E06` | `5b` | `00 0b 01 00 00 00 00` | **ANC off** (current mode). Seen just before a connection reset. |
| `0x0901` | `5d` | `05 00 00 01 00 00` | Burst when a bud joins. Sub-field `05` = 1. |

`0x0901` carries several sub-fields, selected by the first payload byte: `05`, `65`, `66`, `69`.

## Behaviour

- **Bud joins** (taken out of the case, or back in range): `0x0D00`, `0x0E06 …0a…`, `0x0901 05`,
  then battery `0x0901 65` and `66`.
- **Connection reset:** once, right after a join, the buds sent `0x0E06 …0b…` and then reset the
  RFCOMM link (`ECONNRESET`). The Bluetooth audio connection stayed up. **A client must reconnect.**
- **Wear detection** (bud out of the ear and back) and **touch presses** (play/pause) sent
  **nothing** on this channel. Play/pause goes over AVRCP.
- **ANC** couldn't be toggled from the buds' touch controls; see the app commands above.

## In qtach

`qtach-core/src/buds.rs` (`BudsWatcher`) listens on channel 3 while the buds are connected and
maps the main/other battery levels to **L/R** using the side from key `0xF2B5`, read on connect
and whenever a bud joins or leaves (the app's exact read frame). It also sets **ANC**, sending
only the app's four `0x0E06` frames byte for byte; the chips follow the buds' `5b` response. The
buds have no read command for the ANC mode, so it shows as unknown until it changes.
**EQ presets:** each preset replays the app's exact 21-frame sequence
(`qtach-core/data/wave_beam_2/eq_*.bin`, cut from the snoop log), waiting for the buds' `5b`
response to each frame like the app did; about 2 s. The current preset is read back from key
`0xEF00` (`0x0A00 00 ef e8 03`, the app's read) on connect and after a change, and matched against
the presets' stored curves; anything else shows as custom/unknown. The EQ page also draws the 10 band gains from that
read (read-only). Curve layout: `01 00 00 00 00`, then 10 × `flags u16 | freq i32 | gain i32 |
freq i32 | q i32` (hundredths; 185 bytes).
Levels are kept across the buds' channel resets. When a bud goes into the case (`0x0D00` shrinks
to one entry), both levels are cleared and qtach re-reads the side and the battery (`0x0CD6 00`, the
app's query), so the bud still out shows again within a second. Both buds' levels are asked for
the app's way (direct + relayed `0x0CD6`) on connect, when a bud joins or leaves, and every 60 s,
skipped while a preset is being sent.

## Open questions

- Presets were captured with both buds out. With one bud in the case, the relayed (`0x0D01`) frames
  may not reach it; untested.
- Gesture payloads (`0x0A0A`) and `0xEF20` aren't decoded yet.
