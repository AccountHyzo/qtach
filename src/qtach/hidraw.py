"""Linux hidraw transport for the JBL Quantum 650 Wireless: dongle (0ecb:2125) or headset over USB-C (0ecb:2126)."""
from __future__ import annotations

import fcntl
import glob
import os

from .protocol import REPORT_LEN

VID = 0x0ECB
# Dongle first, then the headset over its cable: when both are connected the dongle is used.
PIDS = (0x2125, 0x2126)
# The vendor HID interface number changes between plugs (seen as 3 and 5), so the
# node is identified by its report descriptor: "Usage Page (0xFF12)" holds 0x86/0x87/0x88.
VENDOR_PAGE = b"\x06\x12\xff"


class DeviceGone(OSError):
    """The dongle was unplugged or the node became unusable."""


def _hidiocsfeature(length: int) -> int:
    return (3 << 30) | (length << 16) | (ord("H") << 8) | 0x06  # _IOWR('H', 0x06, len)


def find_device() -> str | None:
    nodes = sorted(glob.glob("/sys/class/hidraw/hidraw*"))
    for pid in PIDS:
        for node in nodes:
            dev = os.path.realpath(os.path.join(node, "device"))
            try:
                with open(os.path.join(dev, "uevent")) as f:
                    uevent = f.read().upper()
                if f"HID_ID=0003:{VID:08X}:{pid:08X}" not in uevent:
                    continue
                with open(os.path.join(dev, "report_descriptor"), "rb") as f:
                    if VENDOR_PAGE in f.read():
                        return "/dev/" + os.path.basename(node)
            except OSError:
                continue
    return None


class Hidraw:
    def __init__(self, path: str) -> None:
        self.path = path
        self.fd = os.open(path, os.O_RDWR | os.O_CLOEXEC)

    def fileno(self) -> int:
        return self.fd

    def send_feature(self, report: bytes) -> None:
        try:
            fcntl.ioctl(self.fd, _hidiocsfeature(REPORT_LEN), report.ljust(REPORT_LEN, b"\0"))
        except OSError as e:
            raise DeviceGone(e.errno, e.strerror) from e

    def read(self) -> bytes:
        try:
            data = os.read(self.fd, REPORT_LEN)
        except OSError as e:
            raise DeviceGone(e.errno, e.strerror) from e
        if not data:
            raise DeviceGone("end of file")
        return data

    def close(self) -> None:
        try:
            os.close(self.fd)
        except OSError:
            pass
