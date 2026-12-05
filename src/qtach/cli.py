"""qtach: command-line access to the headset.

  qtach battery          print battery percent
  qtach info             name, serial, battery, Game/Chat wheel
  qtach sidetone [off|low|medium|high]   read or set sidetone
  qtach eq [flat|bass-boost|G31 G62 ... G16k] [--name NAME]   show or set the EQ
  qtach get 0x0012       raw GET of any command (for reverse engineering)
  qtach monitor          print every message the headset sends
"""
from __future__ import annotations

import argparse
import logging
import sys
import time

from . import commands
from . import eq as eqmod
from .device import CommandError, Headset, Listener, NotConnected


def _connect(args) -> Headset:
    hs = Headset(keepalive_interval=0 if args.no_keepalive else 1.0, supervise=False).start()
    if not hs.wait_for_dongle(3):
        sys.exit("JBL Quantum 650 (dongle 0ecb:2125 or USB-C cable 0ecb:2126) not found, or no permission "
                 "(install packaging/70-jbl-quantum.rules).")
    return hs


def cmd_battery(args) -> None:
    with _connect(args) as hs:
        print(f"{hs.read(commands.BATTERY)}%")


def cmd_info(args) -> None:
    with _connect(args) as hs:
        for c in (commands.DEVICE_NAME, commands.SERIAL, commands.BATTERY, commands.GAME_CHAT,
                  commands.SIDETONE, commands.MIC_PRESENT, commands.MIC_MUTED):
            try:
                value = hs.read(c)
                if c is commands.GAME_CHAT:
                    value = f"{value}  ({commands.describe_game_chat(value)})"
                print(f"{c.description:<38} {value}")
            except (TimeoutError, CommandError) as e:
                print(f"{c.description:<38} ({e})")


def cmd_sidetone(args) -> None:
    with _connect(args) as hs:
        if args.level:
            hs.set(commands.SIDETONE.id, bytes([commands.SIDETONE_SET[args.level]]))
        print(hs.read(commands.SIDETONE))


def cmd_eq(args) -> None:
    target = None
    if len(args.curve) == 1 and args.curve[0] in eqmod.PRESETS:
        target = eqmod.PRESETS[args.curve[0]]
    elif len(args.curve) == len(eqmod.FREQUENCIES):
        try:
            target = eqmod.custom([int(g) for g in args.curve], args.name or eqmod.CUSTOM_NAME)
        except ValueError as e:
            sys.exit(f"qtach eq: {e}")
    elif args.curve:
        sys.exit(f"qtach eq: give a preset ({', '.join(eqmod.PRESETS)}) or "
                 f"{len(eqmod.FREQUENCIES)} whole-dB gains for "
                 + " ".join(f"{f / 1000:g}k" if f >= 1000 else str(f) for f in eqmod.FREQUENCIES)
                 + f" ({eqmod.GAIN_MIN:+g}..{eqmod.GAIN_MAX:+g})")
    with _connect(args) as hs:
        if target is not None:
            hs.set_eq(target)
        print(eqmod.describe(hs.read_eq()))


def cmd_get(args) -> None:
    with _connect(args) as hs:
        data = hs.get(int(args.cmd, 0))
        known = commands.BY_ID.get(int(args.cmd, 0))
        print(data.hex(" ") + (f"   -> {known.decode(data)!r}" if known else ""))


def cmd_monitor(args) -> None:
    class Printer(Listener):
        def on_frame(self, frame):
            name = commands.BY_ID.get(frame.cmd)
            print(f"{time.strftime('%H:%M:%S')} {frame}" + (f"  [{name.name}]" if name else ""), flush=True)

        def on_state(self, state):
            print(f"{time.strftime('%H:%M:%S')} -- {state.value}", flush=True)

    hs = Headset(keepalive_interval=0 if args.no_keepalive else 1.0, supervise=False)
    hs.add_listener(Printer())
    hs.start()
    try:
        while True:
            time.sleep(3600)
    except KeyboardInterrupt:
        hs.stop()


def main() -> None:
    p = argparse.ArgumentParser(prog="qtach", description="JBL Quantum 650 Wireless control")
    p.add_argument("-v", "--verbose", action="store_true")
    p.add_argument("--no-keepalive", action="store_true", help="don't send the 1 Hz keepalive")
    sub = p.add_subparsers(dest="command", required=True)
    sub.add_parser("battery").set_defaults(func=cmd_battery)
    sub.add_parser("info").set_defaults(func=cmd_info)
    st = sub.add_parser("sidetone", help="read, or set to off/low/medium/high")
    st.add_argument("level", nargs="?", choices=list(commands.SIDETONE_SET))
    st.set_defaults(func=cmd_sidetone)
    e = sub.add_parser("eq", help="show the EQ, or set a preset / 10 gains in dB "
                                  "(e.g. 'qtach eq -- -2 0 0 0 0 0 0 0 0 3')")
    e.add_argument("curve", nargs="*", help="flat, bass-boost, or 10 gains in whole dB")
    e.add_argument("--name", help=f"name for a custom curve (default {eqmod.CUSTOM_NAME})")
    e.set_defaults(func=cmd_eq)
    g = sub.add_parser("get", help="raw GET, e.g. 'qtach get 0x000d'")
    g.add_argument("cmd")
    g.set_defaults(func=cmd_get)
    sub.add_parser("monitor", help="print every message from the headset").set_defaults(func=cmd_monitor)
    args = p.parse_args()
    logging.basicConfig(level=logging.DEBUG if args.verbose else logging.WARNING,
                        format="%(levelname)s %(name)s: %(message)s")
    try:
        args.func(args)
    except (TimeoutError, NotConnected, CommandError) as e:
        sys.exit(f"{e}. Is the headset switched on?" if isinstance(e, TimeoutError) else str(e))


if __name__ == "__main__":
    main()
