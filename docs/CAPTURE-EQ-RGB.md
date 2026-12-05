# Capture plan: EQ, RGB (and other settings) on Windows

Goal: record the HID SET commands QuantumENGINE sends when each setting changes, so qtach can
send the same bytes on Linux. Analysis happens back on Linux; on Windows we only **capture and
label**. After these are decoded, qtach gets ported to Rust (decided 2026-12-01).

Read `docs/PROTOCOL.md` first: framing, known commands, and the USB-mode notes.

## Before you start

- **Dongle must be in dual mode** (HID on MI_05). Coming from Linux with the usbcore quirk, a
  *warm* reboot into Windows keeps it dual; don't unplug the dongle. `capture-settings.ps1` logs
  the layout at the start; if it says `single`, note it and carry on anyway (settings
  traffic is probably the same), but mention it.
- Headset **on** and connected; battery not critical.
- USBPcap installed (it was used for `capture.ps1` / `capture-switch.ps1`).
- **Decline any firmware update** QuantumENGINE offers. Don't click "reset to defaults" unless
  it's a planned step.
- Write down the current values of everything first (screenshot each QuantumENGINE page), so
  they can be restored afterwards.

## How to capture

```powershell
.\capture-settings.ps1 -Name eq     # one run per group: eq, rgb, misc
```

It captures every root hub, idles 10 s for a baseline (keepalive/battery noise), then prompts.
For each step: **type the label, press Enter, then make exactly one change**, wait ~3 s, next
label. `q` stops. Output: `captures_settings/<timestamp>-<name>/USBPcap*.pcap` + `timeline.txt`.

Rules:
- One change per label. Put the **exact before → after value** in the label
  (e.g. `E3 band 1kHz 0 -> +12 dB`), since that's how bytes get mapped to values.
- If a slider sends while dragging, prefer clicking/keyboard to jump to a value; if you must
  drag, say so in the label.
- If something unexpected happens (UI glitch, extra change), type a label describing it.
- Short runs (~5–10 min each) are easier to analyse than one long one.

## Run 1: EQ (`-Name eq`): done 2026-12-01, decoded

Captured in `captures_settings/20261201-123924-eq` (the `...123758-eq` run was a false start).
Fully decoded; see PROTOCOL.md "EQ". E8 (Q) and E10 (on/off) don't exist in the UI.

Known: SET `0E01 ff` makes the headset dump the EQ as NOTIFY `0E02` (10 bands,
`type freq(f32) gain(f32) q(f32)`). Unknown: how a change is written.

| label | action |
|-------|--------|
| E1 | switch preset: current → another built-in preset |
| E2 | switch back to the original preset |
| E3 | pick/create a custom preset; one band (1 kHz) 0 → max (+dB) |
| E4 | same band max → min |
| E5 | same band min → 0 |
| E6 | a different band (31 Hz) 0 → max (shows band indexing) |
| E7 | a third band (16 kHz) 0 → max |
| E8 | change Q / bandwidth of a band, if the UI allows |
| E9 | save / rename the custom preset, if the UI has it |
| E10 | EQ on/off toggle, if there is one (off, then on) |
| E11 | restore the original preset |

## Run 2: RGB: skipped

The Quantum 650 Wireless has no RGB lighting (confirmed by the user 2026-12-01), so there is
nothing to capture. QuantumENGINE's lighting card (`AlwaysShowLightingCardProf`) is generic UI.

## Run 3 (bonus): other settings (`-Name misc`): done 2026-12-01

Captured in `captures_settings/20261201-131439-misc`, results in PROTOCOL.md "Other settings":
sidetone = HID 0x0023, mic gain = standard USB audio volume, and mic test / DRC / noise
reduction / noise gate are host-side only. Spatial sound (on/off, Room Size) was captured
separately (`20261201-131111-spatial3`) and is host-side too.

Toggle each one and back, one label each: sidetone on/off and level min/max, mic level min/max,
auto power-off timer (two different values), voice prompts on/off, mic LED / mute tone, any
other switch on the Q650 pages. Also guess at `0C00` (`7f`): it may be one of these levels.

## Afterwards

- Close QuantumENGINE, reboot into Linux. The captures land in the project folder (Linux-side
  files may come back owned by `nobody`; that's fine).
- On Linux: `tools/usbpcap_dump.py <pcap> --from HH:MM:SS --to HH:MM:SS` around each timeline
  label; new commands go into `commands.py` and `docs/PROTOCOL.md`. Only SET values seen in a
  capture are ever sent from qtach.

If you're Claude on Windows: run the script, guide the user through the tables, and keep the
labels precise. Don't send anything to the headset yourself, and don't edit files outside
`captures_settings/` unless asked; if you do, write a short `NOTES.md` in the run folder.
