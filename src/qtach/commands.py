"""Known commands. Add new features here first; see docs/PROTOCOL.md for unidentified ones."""
from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Callable


def _ascii(data: bytes) -> str:
    return data.rstrip(b"\0").decode("ascii", errors="replace")


@dataclass(frozen=True)
class Command:
    id: int
    name: str
    description: str
    decode: Callable[[bytes], Any] = field(default=bytes.hex)


# bit 7 = charging, bits 0-6 = percent (0xc3 = 67 %, charging; it read "195%" before)
BATTERY = Command(0x000D, "battery", "Battery level in percent", lambda d: min(d[0] & 0x7F, 100))
DEVICE_NAME = Command(0x0006, "name", "Product name", _ascii)
SERIAL = Command(0x0008, "serial", "Serial number", _ascii)
# Game/Chat wheel: 0x80 + position, 0 = Game end, 50 = centre, 100 = Chat end. Pushed as NOTIFY on
# every step. The headset applies the balance itself; this only reports where the wheel is.
GAME_CHAT = Command(0x0014, "gamechat", "Game/Chat wheel (0 Game .. 100 Chat)",
                    lambda d: max(0, min(100, d[0] - 0x80)))

# Sidetone: bit 7 = on, bits 0-1 = level 1 Low / 2 Medium / 3 High. After "off" the headset keeps
# the level (NOTIFY 02 after SET 00). Only the four values QuantumENGINE was seen sending are allowed.
SIDETONE_LEVELS = {"low": 1, "medium": 2, "high": 3}
SIDETONE_SET = {"off": 0x00, "low": 0x81, "medium": 0x82, "high": 0x83}


def _sidetone(d: bytes) -> str:
    level = {v: k for k, v in SIDETONE_LEVELS.items()}.get(d[0] & 0x03, f"level {d[0] & 3}")
    return level if d[0] & 0x80 else f"off ({level})"


SIDETONE = Command(0x0023, "sidetone", "Sidetone", _sidetone)
# ff / 7f flags. Plug-in bounces for ~0.5 s; mute changes are pushed ~4 times each.
MIC_PRESENT = Command(0x0C00, "mic", "Mic plugged in", lambda d: d[0] == 0xFF)
MIC_MUTED = Command(0x0C03, "micmute", "Mic muted", lambda d: d[0] == 0xFF)

KEEPALIVE = 0x0043  # sent with Op.KEEPALIVE once a second by QuantumService

BY_ID: dict[int, Command] = {c.id: c for c in (BATTERY, DEVICE_NAME, SERIAL, GAME_CHAT,
                                               SIDETONE, MIC_PRESENT, MIC_MUTED)}
BY_NAME: dict[str, Command] = {c.name: c for c in BY_ID.values()}


def describe_game_chat(pos: int) -> str:
    """'centre', '60% Game' or '100% Chat': how far the wheel is turned from the centre."""
    off = pos - 50
    if off == 0:
        return "centre"
    return f"{abs(off) * 2}% {'Chat' if off > 0 else 'Game'}"


def game_chat_slider(pos: int, width: int = 11) -> str:
    """Text slider for menus, e.g. 'Game ━━━━━●━━━━━ Chat'."""
    i = round(pos / 100 * (width - 1))
    return "Game " + "━" * i + "●" + "━" * (width - 1 - i) + " Chat"
