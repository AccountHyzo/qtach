"""System tray icon with battery level and low-battery notifications (PyQt6)."""
from __future__ import annotations

import logging
import signal
import sys
import threading

from PyQt6.QtCore import QObject, QRectF, Qt, pyqtSignal
from PyQt6.QtGui import QAction, QColor, QIcon, QPainter, QPen, QPixmap
from PyQt6.QtWidgets import QApplication, QMenu, QSystemTrayIcon

from . import commands, config
from .alerts import LowBatteryAlerter
from .device import Headset, Listener, State
from .micsync import MicMuteSync
from .window import MainWindow

APP_NAME = "JBL Quantum 650"


class Bridge(QObject, Listener):
    """Moves device events from background threads onto the Qt thread."""

    state_changed = pyqtSignal(object)
    battery_changed = pyqtSignal(int)
    game_chat_changed = pyqtSignal(int)

    def on_state(self, state):
        self.state_changed.emit(state)

    def on_battery(self, percent):
        self.battery_changed.emit(percent)

    def on_game_chat(self, position):
        self.game_chat_changed.emit(position)


def battery_icon(percent: int | None, fg: QColor) -> QIcon:
    size = 64
    pm = QPixmap(size, size)
    pm.fill(Qt.GlobalColor.transparent)
    p = QPainter(pm)
    p.setRenderHint(QPainter.RenderHint.Antialiasing)
    body = QRectF(4, 16, 50, 32)
    p.setPen(QPen(fg, 5))
    p.drawRoundedRect(body, 6, 6)
    p.fillRect(QRectF(55, 26, 6, 12), fg)  # terminal
    if percent is None:
        p.setPen(QPen(fg, 5))
        p.drawLine(18, 24, 40, 40)
        p.drawLine(40, 24, 18, 40)
    else:
        color = QColor("#e5484d") if percent <= 10 else QColor("#f5a524") if percent <= 20 else QColor("#3fb950")
        inner = body.adjusted(6, 6, -6, -6)
        inner.setWidth(max(3.0, inner.width() * percent / 100))
        p.fillRect(inner, color)
    p.end()
    return QIcon(pm)


class Tray:
    def __init__(self, app: QApplication, cfg: config.Config) -> None:
        self.app = app
        self.state = State.NO_DONGLE
        self.percent: int | None = None
        self.game_chat: int | None = None
        self.alerter = LowBatteryAlerter(cfg.thresholds)

        self.tray = QSystemTrayIcon()
        self.window: MainWindow | None = None
        menu = QMenu()
        open_action = menu.addAction(QIcon.fromTheme("audio-headset"), "Open…", self.show_window)
        menu.setDefaultAction(open_action)
        menu.addSeparator()
        self.status_action = QAction(APP_NAME)
        self.status_action.setEnabled(False)
        menu.addAction(self.status_action)
        # Read-only: the wheel is on the headset; this shows where it is.
        self.wheel_action = QAction("")
        self.wheel_action.setEnabled(False)
        menu.addAction(self.wheel_action)
        menu.addSeparator()
        menu.addAction("Refresh", self.headset_refresh)
        menu.addAction("Quit", app.quit)
        self.menu = menu
        self.tray.setContextMenu(menu)
        self.tray.activated.connect(self.on_activated)

        self.bridge = Bridge()
        self.bridge.state_changed.connect(self.on_state)
        self.bridge.battery_changed.connect(self.on_battery)
        self.bridge.game_chat_changed.connect(self.on_game_chat)
        self.headset = Headset(cfg.keepalive_interval, cfg.poll_interval)
        self.headset.add_listener(self.bridge)
        if cfg.sync_mic_mute:
            self.headset.add_listener(MicMuteSync())
        self.sync_mic_mute = cfg.sync_mic_mute

        self.render()
        self.tray.show()
        self.headset.start()
        app.aboutToQuit.connect(self.headset.stop)

    def on_activated(self, reason) -> None:
        if reason == QSystemTrayIcon.ActivationReason.Trigger:  # left click toggles the window
            if self.window is not None and self.window.isVisible():
                self.window.hide()
            else:
                self.show_window()

    def show_window(self) -> None:
        if self.window is None:
            self.window = MainWindow(APP_NAME)
        self.window.set_headset(self.state, self.percent)
        self.window.set_game_chat(self.game_chat)
        self.window.show()
        self.window.raise_()
        self.window.activateWindow()

    def headset_refresh(self) -> None:
        self.headset.refresh()

    def on_state(self, state: State) -> None:
        if state == State.CONNECTED and self.state != State.CONNECTED and self.sync_mic_mute:
            # The reply goes through MicMuteSync like a NOTIFY: PipeWire follows the headset.
            threading.Thread(target=self._read_mic_mute, daemon=True).start()
        self.state = state
        if state != State.CONNECTED:
            self.percent = None
            self.game_chat = None
        self.render()

    def _read_mic_mute(self) -> None:
        try:
            self.headset.get(commands.MIC_MUTED.id)
        except Exception as e:
            logging.getLogger(__name__).info("mic mute read: %s", e)

    def on_game_chat(self, position: int) -> None:
        self.game_chat = position
        self.render()

    def on_battery(self, percent: int) -> None:
        self.state, self.percent = State.CONNECTED, percent
        self.render()
        crossed = self.alerter.update(percent)
        if crossed is not None:
            critical = crossed <= min(self.alerter.thresholds)
            self.tray.showMessage(
                f"{APP_NAME}: battery low",
                f"Battery at {percent}%. Charge the headset soon." if not critical
                else f"Battery at {percent}%. The headset will turn off soon.",
                QSystemTrayIcon.MessageIcon.Critical if critical else QSystemTrayIcon.MessageIcon.Warning,
                0 if critical else 10_000,
            )

    def render(self) -> None:
        text = {
            State.NO_DONGLE: "dongle not connected",
            State.HEADSET_OFF: "headset off",
            State.CONNECTED: f"battery {self.percent}%",
        }[self.state]
        self.status_action.setText(f"{APP_NAME}: {text}")
        if self.game_chat is None:
            self.wheel_action.setVisible(False)
        else:
            self.wheel_action.setVisible(True)
            self.wheel_action.setText(f"{commands.game_chat_slider(self.game_chat)}   "
                                      f"{commands.describe_game_chat(self.game_chat)}")
        self.tray.setToolTip(f"{APP_NAME}\n{text}")
        fg = self.app.palette().windowText().color()
        if self.state != State.CONNECTED:
            fg.setAlphaF(0.5)
        self.tray.setIcon(battery_icon(self.percent, fg))
        if self.window is not None:
            self.window.set_headset(self.state, self.percent)
            self.window.set_game_chat(self.game_chat)


def main() -> None:
    logging.basicConfig(level=logging.DEBUG if "-v" in sys.argv else logging.INFO,
                        format="%(levelname)s %(name)s: %(message)s")
    signal.signal(signal.SIGINT, signal.SIG_DFL)
    app = QApplication(sys.argv)
    app.setApplicationName("qtach-tray")
    app.setDesktopFileName("qtach-tray")
    app.setQuitOnLastWindowClosed(False)
    if not QSystemTrayIcon.isSystemTrayAvailable():
        sys.exit("No system tray available.")
    _tray = Tray(app, config.load())
    sys.exit(app.exec())


if __name__ == "__main__":
    main()
