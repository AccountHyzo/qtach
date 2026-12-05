"""The dongle's PipeWire nodes (Game, Chat, Mic): volume and mute through pactl. No GUI code.

Needs the dual USB layout (usbcore.quirks=0ecb:2125:a) and the Pro Audio profile, where
pro-output-0 = Game, pro-output-1 = Chat and pro-input-0 = Mic (docs/PROTOCOL.md).
"""
from __future__ import annotations

import json
import logging
import subprocess
import threading
from dataclasses import dataclass
from typing import Callable

log = logging.getLogger(__name__)

PREFIX = "usb-Harman_International_Inc._JBL_Quantum_650_Wireless"
ROLES = {  # role -> (pactl kind, node-name suffix)
    "game": ("sink", "pro-output-0"),
    "chat": ("sink", "pro-output-1"),
    "mic": ("source", "pro-input-0"),
}


@dataclass(frozen=True)
class Node:
    role: str
    kind: str  # "sink" or "source"
    name: str
    description: str
    volume: int  # percent, averaged over channels
    mute: bool


def _percent(node: dict) -> int:
    values = [int(ch["value_percent"].rstrip("%")) for ch in node.get("volume", {}).values()]
    return round(sum(values) / len(values)) if values else 0


def parse_nodes(sinks: list[dict], sources: list[dict]) -> dict[str, Node]:
    """Pick the JBL nodes out of `pactl -f json list sinks/sources`."""
    found: dict[str, Node] = {}
    for kind, items in (("sink", sinks), ("source", sources)):
        for item in items:
            name = item.get("name", "")
            if PREFIX not in name or name.endswith(".monitor"):
                continue
            for role, (rkind, suffix) in ROLES.items():
                if rkind == kind and name.endswith(suffix):
                    found[role] = Node(role, kind, name, item.get("description", name),
                                       _percent(item), bool(item.get("mute")))
    return found


def _pactl(*args: str) -> str:
    return subprocess.run(["pactl", *args], capture_output=True, text=True, timeout=3, check=True).stdout


def list_nodes() -> dict[str, Node]:
    try:
        sinks = json.loads(_pactl("-f", "json", "list", "sinks"))
        sources = json.loads(_pactl("-f", "json", "list", "sources"))
    except (OSError, subprocess.SubprocessError, json.JSONDecodeError) as e:
        log.warning("pactl: %s", e)
        return {}
    return parse_nodes(sinks, sources)


def set_volume(node: Node, percent: int) -> None:
    _pactl(f"set-{node.kind}-volume", node.name, f"{max(0, min(150, percent))}%")


def set_mute(node: Node, mute: bool) -> None:
    _pactl(f"set-{node.kind}-mute", node.name, "1" if mute else "0")


class Watcher:
    """Runs `pactl subscribe` and calls `on_change(nodes)` (on its own thread) after any sink,
    source or card change. Changes are coalesced: one refresh per 100 ms burst."""

    def __init__(self, on_change: Callable[[dict[str, Node]], None]) -> None:
        self.on_change = on_change
        self._proc: subprocess.Popen | None = None
        self._dirty = threading.Event()
        self._stop = threading.Event()

    def start(self) -> None:
        if self._proc:
            return
        # Fresh events per run, so a thread from a previous run can't pick up this one's.
        self._stop, self._dirty = threading.Event(), threading.Event()
        try:
            self._proc = subprocess.Popen(["pactl", "subscribe"], stdout=subprocess.PIPE,
                                          stderr=subprocess.DEVNULL, text=True, bufsize=1)
        except OSError as e:
            log.warning("pactl subscribe: %s", e)
            return
        threading.Thread(target=self._read, args=(self._proc, self._dirty), daemon=True).start()
        threading.Thread(target=self._refresh_loop, args=(self._stop, self._dirty), daemon=True).start()
        self._dirty.set()  # initial state

    def stop(self) -> None:
        self._stop.set()
        self._dirty.set()
        if self._proc:
            self._proc.terminate()
            self._proc = None

    @staticmethod
    def _read(proc: subprocess.Popen, dirty: threading.Event) -> None:
        for line in proc.stdout:
            if any(k in line for k in ("sink", "source", "card", "server")):
                dirty.set()

    def _refresh_loop(self, stop: threading.Event, dirty: threading.Event) -> None:
        while not stop.is_set():
            dirty.wait()
            if stop.wait(0.1):
                return
            dirty.clear()
            self.on_change(list_nodes())
