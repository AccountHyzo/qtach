"""Headset session: owns the hidraw node, reconnects, keeps alive, matches replies.

Front ends (CLI, tray, a future settings window or D-Bus service) only talk to
`Headset` and receive events through a `Listener`. Callbacks run on the
background threads, so GUI code must hand them over to its own thread.
"""
from __future__ import annotations

import logging
import select
import threading
import time
from concurrent.futures import Future
from enum import Enum

from . import commands
from .hidraw import DeviceGone, Hidraw, find_device
from . import eq as eqmod
from .protocol import Frame, Op, Reassembler, encode, encode_parts

log = logging.getLogger(__name__)


class State(str, Enum):
    NO_DONGLE = "no-dongle"
    HEADSET_OFF = "headset-off"  # dongle present, headset not answering
    CONNECTED = "connected"


class NotConnected(Exception):
    pass


class CommandError(Exception):
    pass


class Listener:
    def on_state(self, state: State) -> None: ...
    def on_battery(self, percent: int) -> None: ...
    def on_game_chat(self, position: int) -> None: ...  # 0 Game .. 50 centre .. 100 Chat
    def on_frame(self, frame: Frame) -> None: ...  # every message, for features and debugging


class Headset:
    RECONNECT_INTERVAL = 2.0
    HEADSET_OFF_RETRY = 5.0
    EQ_SECOND_ACK_WAIT = 1.5

    def __init__(self, keepalive_interval: float = 1.0, poll_interval: float = 60.0,
                 supervise: bool = True) -> None:
        self.keepalive_interval = keepalive_interval
        self.poll_interval = poll_interval
        self.state = State.NO_DONGLE
        self.battery: int | None = None
        self.game_chat: int | None = None
        self._supervise = supervise
        self._listeners: list[Listener] = []
        self._dev: Hidraw | None = None
        self._dev_lock = threading.Lock()  # guards _dev and _current
        self._req_lock = threading.RLock()  # one request in flight, like QuantumService
        self._current: tuple[Op, int, Future] | None = None
        self._notify_waiters: dict[int, list[Future]] = {}  # cmd -> futures for its next NOTIFY
        self._stop = threading.Event()
        self._kick = threading.Event()
        self._opened = threading.Event()
        self._threads: list[threading.Thread] = []

    # ---- lifecycle -------------------------------------------------------
    def add_listener(self, listener: Listener) -> None:
        self._listeners.append(listener)

    def start(self) -> "Headset":
        targets = [self._io_loop] + ([self._supervisor_loop] if self._supervise else [])
        for target in targets:
            t = threading.Thread(target=target, name=target.__name__, daemon=True)
            t.start()
            self._threads.append(t)
        return self

    def stop(self) -> None:
        self._stop.set()
        self._kick.set()
        for t in self._threads:
            t.join(timeout=3)
        self._close()

    def __enter__(self) -> "Headset":
        return self.start()

    def __exit__(self, *exc) -> None:
        self.stop()

    def refresh(self) -> None:
        """Poll the battery now instead of waiting for the next interval."""
        self._kick.set()

    def wait_for_dongle(self, timeout: float) -> bool:
        return self._opened.wait(timeout)

    # ---- requests --------------------------------------------------------
    def get(self, cmd: int, timeout: float = 2.0) -> bytes:
        return self._request(Op.GET, cmd, None, timeout)

    def set(self, cmd: int, data: bytes, timeout: float = 2.0) -> None:
        """Write a setting. Untested territory: only send values seen in captures."""
        self._request(Op.SET, cmd, data, timeout)

    def read(self, command: commands.Command, timeout: float = 2.0):
        return command.decode(self.get(command.id, timeout))

    def read_eq(self, timeout: float = 2.0, attempts: int = 3) -> eqmod.Eq:
        """Current EQ: SET 0x0E01 ff makes the headset dump it as NOTIFY 0x0E02.

        The dump normally follows the ack within ~20 ms, but now and then the headset acks and
        sends nothing (2026-12-01, a few times in a row right after EQ writes). The request only
        reads, so ask again."""
        for i in range(attempts):
            try:
                return self._read_eq_once(timeout if i == attempts - 1 else min(timeout, 1.0))
            except TimeoutError:
                log.info("no EQ dump, asking again (%d/%d)", i + 1, attempts)
        raise TimeoutError("no EQ dump (NOTIFY 0x0e02)")

    def _read_eq_once(self, timeout: float) -> eqmod.Eq:
        fut: Future = Future()
        with self._dev_lock:
            self._notify_waiters.setdefault(eqmod.PARAMS, []).append(fut)
        try:
            self.set(eqmod.DUMP_REQUEST, b"\xff", timeout)
            return eqmod.parse_params(fut.result(timeout))
        except TimeoutError:
            raise TimeoutError("no EQ dump (NOTIFY 0x0e02)") from None
        finally:
            with self._dev_lock:
                waiters = self._notify_waiters.get(eqmod.PARAMS, [])
                if fut in waiters:
                    waiters.remove(fut)

    def set_eq(self, eq: eqmod.Eq, timeout: float = 2.0) -> None:
        """Write an EQ the way QuantumENGINE does: parameters, then the DSP coefficients.

        The coefficient SET is acked twice, ~0.42 s apart (Windows and Linux, 2026-12-01). Wait for
        the second ack while still holding the request lock, so it can't be taken as the reply to
        the next request."""
        params, coefs = eqmod.encode_params(eq), eqmod.encode_coefficients(eq.bands)
        with self._req_lock:
            self.set(eqmod.PARAMS, params, timeout)
            self.set(eqmod.COEFFICIENTS, coefs, timeout)
            fut: Future = Future()
            with self._dev_lock:
                self._current = (Op.SET, eqmod.COEFFICIENTS, fut)
            try:
                fut.result(self.EQ_SECOND_ACK_WAIT)
            except TimeoutError:
                log.debug("no second ack for 0x0e7f")
            finally:
                with self._dev_lock:
                    self._current = None

    def _request(self, op: Op, cmd: int, data: bytes | None, timeout: float) -> bytes:
        with self._req_lock:
            fut: Future = Future()
            with self._dev_lock:
                if self._dev is None:
                    raise NotConnected("dongle not found")
                self._current = (op, cmd, fut)
                try:
                    for report in encode_parts(op, cmd, data):  # long SETs (EQ) span several reports
                        self._dev.send_feature(report)
                except DeviceGone:
                    self._current = None
                    self._close_locked()
                    raise NotConnected("dongle unplugged") from None
            try:
                return fut.result(timeout)
            except TimeoutError:
                raise TimeoutError(f"no reply to {op.name} {cmd:#06x}") from None
            finally:
                with self._dev_lock:
                    self._current = None

    # ---- background threads ---------------------------------------------
    def _io_loop(self) -> None:
        reasm = Reassembler()
        next_keepalive = 0.0
        while not self._stop.is_set():
            dev = self._dev or self._open()
            if dev is None:
                self._stop.wait(self.RECONNECT_INTERVAL)
                continue
            now = time.monotonic()
            if self.keepalive_interval and now >= next_keepalive:
                next_keepalive = now + self.keepalive_interval
                try:
                    with self._dev_lock:
                        dev.send_feature(encode(Op.KEEPALIVE, commands.KEEPALIVE))
                except DeviceGone:
                    self._close()
                    continue
            wait = max(0.0, next_keepalive - time.monotonic()) if self.keepalive_interval else 0.5
            try:
                if select.select([dev], [], [], min(wait, 0.5))[0]:
                    frame = reasm.feed(dev.read())
                    if frame:
                        self._handle(frame)
            except (DeviceGone, ValueError, OSError):
                log.info("dongle disconnected")
                self._close()

    def _supervisor_loop(self) -> None:
        """Poll the battery: detects the headset coming and going, and covers missed pushes."""
        while not self._stop.is_set():
            if self._dev is None:
                self._kick.wait(self.RECONNECT_INTERVAL)
                self._kick.clear()
                continue
            try:
                self.get(commands.BATTERY.id)  # the reply is handled in _handle
                if self.game_chat is None:  # after that, the wheel pushes every change
                    try:
                        self.get(commands.GAME_CHAT.id)
                    except (TimeoutError, CommandError) as e:
                        log.debug("wheel position: %s", e)
                delay = self.poll_interval
            except (TimeoutError, CommandError):
                self.game_chat = None  # re-read when the headset is back
                self._set_state(State.HEADSET_OFF)
                delay = self.HEADSET_OFF_RETRY
            except NotConnected:
                delay = 0
            self._kick.wait(delay)
            self._kick.clear()

    def _handle(self, frame: Frame) -> None:
        log.debug("rx %s", frame)
        with self._dev_lock:
            cur = self._current
            if cur and cur[0] == frame.op:
                op, cmd, fut = cur
                if op == Op.SET:
                    self._resolve(fut, frame, cmd)
                elif frame.cmd == cmd:
                    self._resolve(fut, frame, cmd)
                elif frame.cmd == 0:  # seen for unsupported commands
                    fut.set_exception(CommandError(f"command {cmd:#06x} not supported: {frame.raw.hex(' ')}"))
            if frame.op == Op.NOTIFY and frame.ok and frame.cmd in self._notify_waiters:
                for waiter in self._notify_waiters.pop(frame.cmd):
                    if not waiter.done():
                        waiter.set_result(frame.data)
        for listener in self._listeners:
            listener.on_frame(frame)
        if frame.cmd == commands.BATTERY.id and frame.ok and frame.data and frame.op in (Op.GET, Op.NOTIFY):
            self._set_state(State.CONNECTED)
            self.battery = min(frame.data[0] & 0x7F, 100)  # bit 7 = charging
            for listener in self._listeners:
                listener.on_battery(self.battery)
        if frame.cmd == commands.GAME_CHAT.id and frame.ok and frame.data and frame.op in (Op.GET, Op.NOTIFY):
            self.game_chat = commands.GAME_CHAT.decode(frame.data)
            for listener in self._listeners:
                listener.on_game_chat(self.game_chat)
        if frame.op == Op.NOTIFY and self.state != State.CONNECTED:
            self._kick.set()  # the headset is talking: re-poll now

    @staticmethod
    def _resolve(fut: Future, frame: Frame, cmd: int) -> None:
        if fut.done():
            return
        if frame.ok:
            fut.set_result(frame.data)
        else:
            fut.set_exception(CommandError(f"command {cmd:#06x} failed with status {frame.status:#06x}"))

    def _open(self) -> Hidraw | None:
        path = find_device()
        if path is None:
            self._set_state(State.NO_DONGLE)
            return None
        try:
            dev = Hidraw(path)
        except PermissionError:
            log.error("no permission for %s: install packaging/70-jbl-quantum.rules", path)
            self._set_state(State.NO_DONGLE)
            return None
        except OSError:
            return None
        log.info("opened %s", path)
        with self._dev_lock:
            self._dev = dev
        # State stays NO_DONGLE until the first battery poll says CONNECTED or HEADSET_OFF.
        self._opened.set()
        self._kick.set()
        return dev

    def _close(self) -> None:
        with self._dev_lock:
            self._close_locked()

    def _close_locked(self) -> None:
        if self._dev is not None:
            self._dev.close()
            self._dev = None
            self._opened.clear()
            if self._current and not self._current[2].done():
                self._current[2].set_exception(NotConnected("dongle unplugged"))
        self.battery = None
        self.game_chat = None
        self._set_state(State.NO_DONGLE)

    def _set_state(self, state: State) -> None:
        if state != self.state:
            self.state = state
            log.info("state: %s", state.value)
            for listener in self._listeners:
                listener.on_state(state)
