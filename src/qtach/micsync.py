"""Keep PipeWire's mic mute equal to the headset's own mute (button / mic unplugged).

The headset pushes NOTIFY 0C03 (ff muted, 7f live) on every change, ~4 times each, and bounces
for ~0.5 s when the mic is plugged in. We wait until it has been quiet for `settle` seconds and
then set the PipeWire source mute once, only if it differs. The headset button is the one
mute that counts; muting in the desktop does not mute the headset (no such command is known).

The headset also sends the state as KEY_MICMUTE (held while muted), which desktops treat as a
toggle key; packaging/72-jbl-quantum.hwdb turns that key off. See docs/PROTOCOL.md.
"""
from __future__ import annotations

import logging
import threading
from typing import Callable

from . import audio, commands
from .device import Listener, State
from .protocol import Frame, Op

log = logging.getLogger(__name__)


def set_pipewire_mic_mute(muted: bool) -> None:
    node = audio.list_nodes().get("mic")
    if node is None:
        log.info("mic source not found in PipeWire; not syncing mute")
        return
    if node.mute != muted:
        log.info("headset mic %s: setting PipeWire mute", "muted" if muted else "live")
        audio.set_mute(node, muted)


class MicMuteSync(Listener):
    def __init__(self, apply: Callable[[bool], None] = set_pipewire_mic_mute,
                 settle: float = 0.6) -> None:
        self.apply = apply
        self.settle = settle
        self.muted: bool | None = None
        self._lock = threading.Lock()
        self._timer: threading.Timer | None = None

    def on_frame(self, frame: Frame) -> None:
        if (frame.cmd == commands.MIC_MUTED.id and frame.ok and frame.data
                and frame.op in (Op.GET, Op.NOTIFY)):
            self.update(commands.MIC_MUTED.decode(frame.data))

    def on_state(self, state: State) -> None:
        if state != State.CONNECTED:
            with self._lock:
                if self._timer:
                    self._timer.cancel()
                self._timer, self.muted = None, None

    def update(self, muted: bool) -> None:
        with self._lock:
            self.muted = muted
            if self._timer:
                self._timer.cancel()
            self._timer = threading.Timer(self.settle, self._fire)
            self._timer.daemon = True
            self._timer.start()

    def _fire(self) -> None:
        with self._lock:
            muted, self._timer = self.muted, None
        if muted is None:
            return
        try:
            self.apply(muted)
        except Exception as e:  # pactl missing or failing must not kill the device thread
            log.warning("mic mute sync: %s", e)
