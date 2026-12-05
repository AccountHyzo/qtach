#!/usr/bin/env python3
"""Dump a USBPcap (.pcap, linktype 249) capture as a timeline, without Wireshark.
usage: usbpcap_dump.py FILE.pcap [--from HH:MM:SS] [--to HH:MM:SS] [--dev N] [--all]"""
import argparse, struct, time
XFER = {0: "ISO", 1: "INTR", 2: "CTRL", 3: "BULK"}
STD = {0: "GET_STATUS", 1: "CLEAR_FEATURE", 3: "SET_FEATURE", 5: "SET_ADDRESS", 6: "GET_DESCRIPTOR",
       8: "GET_CONFIGURATION", 9: "SET_CONFIGURATION", 0x0A: "GET_INTERFACE", 0x0B: "SET_INTERFACE"}
CLS = {0x01: "SET_CUR", 0x81: "GET_CUR", 0x82: "GET_MIN", 0x83: "GET_MAX", 0x84: "GET_RES",
       0x20: "SET_LINE_CODING", 0x21: "GET_LINE_CODING", 0x22: "SET_CONTROL_LINE_STATE",
       0x09: "SET_REPORT(hid)", 0x0A: "SET_IDLE(hid)", 0x0B: "SET_PROTOCOL(hid)"}
DESC = {1: "DEVICE", 2: "CONFIG", 3: "STRING", 6: "QUALIFIER", 0x0F: "BOS", 0x22: "HID_REPORT"}
def name(rt, r, wv):
    typ = (rt >> 5) & 3
    if typ == 0:
        n = STD.get(r, f"STD_{r:02x}")
        return n + (f"({DESC.get(wv >> 8, hex(wv >> 8))},{wv & 0xff})" if r == 6 else "")
    if typ == 1:
        if rt == 0xa1 and r == 1: return "GET_REPORT(hid)"
        return CLS.get(r, f"CLS_{r:02x}")
    return "VENDOR" if typ == 2 else "RESERVED"
def hms(ts): return time.strftime("%H:%M:%S", time.localtime(ts)) + f".{int(ts % 1 * 1000):03d}"
ap = argparse.ArgumentParser(); ap.add_argument("pcap"); ap.add_argument("--from", dest="frm")
ap.add_argument("--to"); ap.add_argument("--dev", type=int); ap.add_argument("--all", action="store_true")
a = ap.parse_args()
data = open(a.pcap, "rb").read()
magic = struct.unpack_from("<I", data)[0]; nano = magic == 0xA1B23C4D
assert struct.unpack_from("<I", data, 20)[0] == 249
off, n, seen = 24, 0, set()
while off + 16 <= len(data):
    sec, frac, incl, _ = struct.unpack_from("<IIII", data, off)
    pkt = data[off + 16: off + 16 + incl]; off += 16 + incl; n += 1
    ts = sec + frac / (1e9 if nano else 1e6); t = hms(ts)
    if a.frm and t < a.frm or a.to and t > a.to: continue
    hlen, irp, status, func, info, bus, dev, ep, xfer, dlen = struct.unpack_from("<HQIHBHHBBI", pkt)
    if a.dev is not None and dev != a.dev: continue
    pl = pkt[hlen:]; st = "" if status == 0 else f" status={status:#x}"
    if xfer == 2:
        stage = pkt[27]
        if stage == 0 and len(pl) >= 8:
            rt, r, wv, wi, wl = struct.unpack_from("<BBHHH", pl)
            print(f"{n:7} {t} d{dev:<3} SETUP {rt:02x} {r:02x} {name(rt, r, wv):28} wV={wv:04x} wI={wi:04x} wL={wl:<4} {pl[8:].hex()}")
        elif (info & 1) and (pl or st):
            print(f"{n:7} {t} d{dev:<3}    <- {pl[:48].hex()}{'…' if len(pl) > 48 else ''}{st}")
        continue
    key = (dev, ep, int(ts * 10))
    if a.all or (key not in seen and (pl or st)):
        seen.add(key)
        print(f"{n:7} {t} d{dev:<3} {XFER.get(xfer, xfer)} ep{ep:02x} len={dlen} {pl[:24].hex()}{st}")
