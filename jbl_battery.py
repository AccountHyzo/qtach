#!/usr/bin/env python3
"""
Battery level for the JBL Quantum 650 Wireless (USB dongle 0ecb:2125) on Linux.
No dependencies: talks to /dev/hidrawN directly.

Protocol (captured from JBL QuantumService on Windows, 2026-11-30):
  Request : feature report 0x88 on the HID interface with vendor page 0xFF12
            88 00 DD <op> 00 <nparts> <part> <len> 00 <cmd lo> <cmd hi>
  Reply   : input report 0x86
            86 00 DD <op> 00 <nparts> <part> <len> 00 <status lo> <status hi>
               <cmd lo> <cmd hi> <dlen lo> <dlen hi> <data...>
  op: 01 = get, 02 = set, 03 = notify (pushed by the headset), 04 = keepalive
  cmd 0x000D = battery percent (1 byte)

Usage:
  jbl_battery.py            print battery percent and exit
  jbl_battery.py --watch    keep running and print pushed battery updates

Permissions: hidraw nodes are root-only by default. Add a udev rule:
  /etc/udev/rules.d/70-jbl-quantum.rules
    KERNEL=="hidraw*", ATTRS{idVendor}=="0ecb", ATTRS{idProduct}=="2125", TAG+="uaccess"
  then: sudo udevadm control --reload && sudo udevadm trigger   (and replug the dongle)
"""
import fcntl
import glob
import os
import select
import sys
import time

VID, PID = 0x0ECB, 0x2125
VENDOR_PAGE = b"\x06\x12\xff"  # HID: Usage Page (0xFF12)
REPORT_LEN = 64
CMD_BATTERY = 0x000D

OP_GET, OP_NOTIFY = 0x01, 0x03


def hidiocsfeature(length: int) -> int:
    # _IOC(_IOC_WRITE | _IOC_READ, 'H', 0x06, length)
    return (3 << 30) | (length << 16) | (ord("H") << 8) | 0x06


def find_hidraw() -> str:
    for node in sorted(glob.glob("/sys/class/hidraw/hidraw*")):
        dev = os.path.realpath(os.path.join(node, "device"))
        try:
            uevent = open(os.path.join(dev, "uevent")).read()
        except OSError:
            continue
        if f"HID_ID=0003:{VID:08X}:{PID:08X}" not in uevent.upper():
            continue
        # The USB interface number varies (seen as both 3 and 5), so identify the
        # node by its report descriptor: vendor usage page 0xFF12 holds 0x86/0x87/0x88.
        try:
            desc = open(os.path.join(dev, "report_descriptor"), "rb").read()
        except OSError:
            continue
        if VENDOR_PAGE in desc:
            return "/dev/" + os.path.basename(node)
    sys.exit("JBL Quantum 650 dongle (0ecb:2125) not found.")


def send_get(fd: int, cmd: int) -> None:
    buf = bytearray(REPORT_LEN)
    buf[0:11] = bytes([0x88, 0x00, 0xDD, OP_GET, 0x00, 0x01, 0x00, 0x02, 0x00, cmd & 0xFF, cmd >> 8])
    fcntl.ioctl(fd, hidiocsfeature(REPORT_LEN), bytes(buf))


def parse(report: bytes):
    """Return (op, cmd, data) for a 0x86 reply/notify, or None."""
    if len(report) < 15 or report[0] != 0x86 or report[2] != 0xDD:
        return None
    if report[5] != 0x01:  # multi-part messages (e.g. EQ dumps) are not needed here
        return None
    status = report[9] | (report[10] << 8)
    cmd = report[11] | (report[12] << 8)
    dlen = report[13] | (report[14] << 8)
    if status != 0:
        return None
    return report[3], cmd, bytes(report[15:15 + dlen])


def read_until(fd: int, want_cmd: int, timeout: float):
    end = time.monotonic() + timeout
    while (left := end - time.monotonic()) > 0:
        if not select.select([fd], [], [], left)[0]:
            break
        msg = parse(os.read(fd, REPORT_LEN))
        if msg and msg[1] == want_cmd and msg[2]:
            return msg
    return None


def main() -> None:
    path = find_hidraw()
    fd = os.open(path, os.O_RDWR)
    try:
        send_get(fd, CMD_BATTERY)
        msg = read_until(fd, CMD_BATTERY, 2.0)
        if not msg:
            sys.exit("No battery reply. Is the headset switched on and paired to the dongle?")
        print(f"{msg[2][0]}%")
        sys.stdout.flush()

        if "--watch" in sys.argv:
            while True:
                msg = read_until(fd, CMD_BATTERY, 3600)
                if msg and msg[0] == OP_NOTIFY:
                    print(f"{time.strftime('%H:%M:%S')} {msg[2][0]}%", flush=True)
    finally:
        os.close(fd)


if __name__ == "__main__":
    main()
