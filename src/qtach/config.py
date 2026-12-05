"""User settings from ~/.config/qtach/config.toml (all optional).

    [alerts]
    thresholds = [20, 10]

    [device]
    keepalive_interval = 1.0   # seconds, 0 disables
    poll_interval = 60         # seconds between battery polls

    [mic]
    sync_mute = true           # tray: PipeWire mic mute follows the headset's mute button
"""
from __future__ import annotations

import logging
import os
import tomllib
from dataclasses import dataclass, field

log = logging.getLogger(__name__)
PATH = os.path.join(os.environ.get("XDG_CONFIG_HOME") or os.path.expanduser("~/.config"),
                    "qtach", "config.toml")


@dataclass
class Config:
    thresholds: list[int] = field(default_factory=lambda: [20, 10])
    keepalive_interval: float = 1.0
    poll_interval: float = 60.0
    sync_mic_mute: bool = True


def load(path: str = PATH) -> Config:
    cfg = Config()
    try:
        with open(path, "rb") as f:
            data = tomllib.load(f)
    except FileNotFoundError:
        return cfg
    except (OSError, tomllib.TOMLDecodeError) as e:
        log.warning("ignoring %s: %s", path, e)
        return cfg
    alerts, device = data.get("alerts", {}), data.get("device", {})
    cfg.thresholds = [int(t) for t in alerts.get("thresholds", cfg.thresholds)]
    cfg.keepalive_interval = float(device.get("keepalive_interval", cfg.keepalive_interval))
    cfg.poll_interval = float(device.get("poll_interval", cfg.poll_interval))
    cfg.sync_mic_mute = bool(data.get("mic", {}).get("sync_mute", cfg.sync_mic_mute))
    return cfg
