"""Main window: battery, Game/Chat balance, volumes. Opened from the tray (PyQt6).

Each feature is one QGroupBox section built by a `_..._section` method. EQ goes in as a new
section (protocol decoded: eq.py, Headset.read_eq/set_eq). There is no RGB: the Q650 has no lights.
"""
from __future__ import annotations

import logging
import subprocess

from PyQt6.QtCore import QObject, Qt, QTimer, pyqtSignal
from PyQt6.QtGui import QIcon
from PyQt6.QtWidgets import (QGridLayout, QGroupBox, QHBoxLayout, QLabel, QProgressBar, QSlider,
                             QToolButton, QVBoxLayout, QWidget)

from . import audio, commands
from .device import State

log = logging.getLogger(__name__)

ROWS = (  # role, label, icon (on), icon (muted)
    ("game", "Game", "audio-volume-high", "audio-volume-muted"),
    ("chat", "Chat", "audio-volume-high", "audio-volume-muted"),
    ("mic", "Mic", "microphone-sensitivity-high", "microphone-sensitivity-muted"),
)


class _AudioBridge(QObject):
    nodes_changed = pyqtSignal(dict)


class VolumeRow:
    def __init__(self, grid: QGridLayout, row: int, role: str, label: str, icon_on: str, icon_off: str):
        self.role, self.icon_on, self.icon_off = role, icon_on, icon_off
        self.node: audio.Node | None = None
        self.label = QLabel(label)
        self.mute = QToolButton()
        self.mute.setCheckable(True)
        self.mute.setAutoRaise(True)
        self.slider = QSlider(Qt.Orientation.Horizontal)
        self.slider.setRange(0, 100)
        self.slider.setPageStep(5)
        self.value = QLabel("–")
        self.value.setMinimumWidth(40)
        self.value.setAlignment(Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter)
        for col, w in enumerate((self.label, self.mute, self.slider, self.value)):
            grid.addWidget(w, row, col)
        # Coalesce slider moves into one pactl call per 40 ms.
        self._pending: int | None = None
        self._timer = QTimer(singleShot=True, interval=40)
        self._timer.timeout.connect(self._apply_volume)
        self.slider.valueChanged.connect(self._on_slider)
        self.mute.toggled.connect(self._on_mute)

    def update(self, node: audio.Node | None) -> None:
        self.node = node
        for w in (self.label, self.mute, self.slider, self.value):
            w.setEnabled(node is not None)
        if node is None:
            self.value.setText("–")
            self.slider.setToolTip("Not available: dongle unplugged, or in its single-stream "
                                   "mode (see README, usbcore.quirks)")
            return
        self.slider.setToolTip(node.description)
        if not self.slider.isSliderDown() and self._pending is None:
            self.slider.blockSignals(True)
            self.slider.setValue(min(node.volume, 100))
            self.slider.blockSignals(False)
            self.value.setText(f"{node.volume}%")
        self.mute.blockSignals(True)
        self.mute.setChecked(node.mute)
        self.mute.blockSignals(False)
        self._update_icon()

    def _update_icon(self) -> None:
        muted = self.mute.isChecked()
        self.mute.setIcon(QIcon.fromTheme(self.icon_off if muted else self.icon_on))
        self.mute.setToolTip("Unmute" if muted else "Mute")

    def _on_slider(self, value: int) -> None:
        self.value.setText(f"{value}%")
        self._pending = value
        self._timer.start()

    def _apply_volume(self) -> None:
        value, self._pending = self._pending, None
        if self.node is not None and value is not None:
            try:
                audio.set_volume(self.node, value)
            except (OSError, subprocess.SubprocessError) as e:
                log.warning("set volume: %s", e)

    def _on_mute(self, muted: bool) -> None:
        self._update_icon()
        if self.node is not None:
            try:
                audio.set_mute(self.node, muted)
            except (OSError, subprocess.SubprocessError) as e:
                log.warning("set mute: %s", e)


class MainWindow(QWidget):
    def __init__(self, title: str) -> None:
        super().__init__()
        self.setWindowTitle(title)
        self.setWindowIcon(QIcon.fromTheme("audio-headset"))
        self.setMinimumWidth(400)
        layout = QVBoxLayout(self)
        layout.addWidget(self._headset_section())
        layout.addWidget(self._balance_section())
        layout.addWidget(self._volume_section())
        layout.addStretch()

        self._bridge = _AudioBridge()
        self._bridge.nodes_changed.connect(self._on_nodes)
        self._watcher = audio.Watcher(self._bridge.nodes_changed.emit)
        self.set_headset(State.NO_DONGLE, None)
        self.set_game_chat(None)

    # ---- sections ----------------------------------------------------------
    def _headset_section(self) -> QGroupBox:
        box = QGroupBox("Headset")
        v = QVBoxLayout(box)
        self.status = QLabel()
        self.battery = QProgressBar()
        self.battery.setRange(0, 100)
        self.battery.setFormat("Battery %p%")
        v.addWidget(self.status)
        v.addWidget(self.battery)
        return box

    def _balance_section(self) -> QGroupBox:
        box = QGroupBox("Game/Chat balance")
        box.setToolTip("Set with the Game/Chat wheel on the headset. The headset mixes the two "
                       "outputs itself; this shows where the wheel is.")
        v = QVBoxLayout(box)
        h = QHBoxLayout()
        self.balance = QSlider(Qt.Orientation.Horizontal)
        self.balance.setRange(0, 100)
        self.balance.setTickPosition(QSlider.TickPosition.TicksBelow)
        self.balance.setTickInterval(50)
        # Follows the wheel; not draggable (no SET command for it is known).
        self.balance.setAttribute(Qt.WidgetAttribute.WA_TransparentForMouseEvents)
        self.balance.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        h.addWidget(QLabel("Game"))
        h.addWidget(self.balance, 1)
        h.addWidget(QLabel("Chat"))
        v.addLayout(h)
        self.balance_text = QLabel()
        self.balance_text.setAlignment(Qt.AlignmentFlag.AlignCenter)
        v.addWidget(self.balance_text)
        return box

    def _volume_section(self) -> QGroupBox:
        box = QGroupBox("Volume")
        box.setToolTip("PipeWire volumes. The volume wheel on the headset changes the default output.")
        grid = QGridLayout(box)
        grid.setColumnStretch(2, 1)
        self.rows = {role: VolumeRow(grid, i, role, label, on, off)
                     for i, (role, label, on, off) in enumerate(ROWS)}
        return box

    # ---- updates from the tray / headset ----------------------------------
    def set_headset(self, state: State, percent: int | None) -> None:
        self.status.setText({
            State.NO_DONGLE: "Dongle not connected",
            State.HEADSET_OFF: "Headset off or out of range",
            State.CONNECTED: "Connected",
        }[state])
        self.battery.setEnabled(percent is not None)
        self.battery.setValue(percent or 0)
        self.battery.setFormat("Battery %p%" if percent is not None else "Battery –")

    def set_game_chat(self, position: int | None) -> None:
        self.balance.setEnabled(position is not None)
        self.balance.setValue(50 if position is None else position)
        self.balance_text.setText("–" if position is None else commands.describe_game_chat(position))

    # ---- audio ---------------------------------------------------------------
    def _on_nodes(self, nodes: dict) -> None:
        for role, row in self.rows.items():
            row.update(nodes.get(role))

    def showEvent(self, event) -> None:
        self._watcher.start()  # only watch PipeWire while the window is open
        super().showEvent(event)

    def hideEvent(self, event) -> None:
        self._watcher.stop()
        super().hideEvent(event)

    def closeEvent(self, event) -> None:
        event.ignore()  # closing hides; Quit is in the tray menu
        self.hide()
