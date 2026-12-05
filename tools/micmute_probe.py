#!/usr/bin/env python3
"""Read-only probe for the mic-mute bug: one merged, timestamped log of every path mute travels.

  hid    input reports from the dongle's hidraw node: 0x2F (Telephony Phone Mute) and the vendor
         NOTIFYs 0C00 (mic present) / 0C03 (mic muted)
  evdev  KEY_MICMUTE presses/releases and LED_MUTE writes on the headset's input device
  usb    host -> device traffic from usbmon, except the 0x88 feature reports (qtach/keepalive):
         this is where an LED output report 0x2F would show up
  pw     PipeWire mute state of the JBL mic source

Sends nothing to the headset. Needs root (evdev + usbmon):
  sudo python3 tools/micmute_probe.py [-o log.txt]
"""
import argparse, datetime, glob, os, pwd, select, struct, subprocess, sys

VID, PID = "0ecb", "2125"
EV_KEY, EV_LED, KEY_MICMUTE, LED_MUTE = 0x01, 0x11, 248, 7
EVFMT = "llHHi"


def sysread(p):
    with open(p) as f:
        return f.read().strip()


def find_usb():
    for d in glob.glob("/sys/bus/usb/devices/*"):
        try:
            if sysread(d + "/idVendor") == VID and sysread(d + "/idProduct") == PID:
                return int(sysread(d + "/busnum")), int(sysread(d + "/devnum"))
        except OSError:
            pass
    sys.exit("dongle 0ecb:2125 not found")


def find_evdev():
    for e in glob.glob("/sys/class/input/event*"):
        if "JBL Quantum 650" in sysread(e + "/device/name") and sysread(e + "/device/capabilities/led") != "0":
            return "/dev/input/" + os.path.basename(e)
    sys.exit("headset input device with LED_MUTE not found")


def find_hidraw():
    for h in glob.glob("/sys/class/hidraw/hidraw*"):
        if f"{VID.upper()}:{PID.upper()}" in os.path.realpath(h + "/device").upper():
            return "/dev/" + os.path.basename(h)
    sys.exit("hidraw node not found")


def as_user(cmd):
    """Run a command in the invoking user's PipeWire session."""
    user = os.environ.get("SUDO_USER") or pwd.getpwuid(os.getuid()).pw_name
    uid = pwd.getpwnam(user).pw_uid
    pre = [] if os.getuid() == uid else ["runuser", "-u", user, "--"]
    return pre + ["env", f"XDG_RUNTIME_DIR=/run/user/{uid}"] + cmd


def jbl_source():
    out = subprocess.run(as_user(["pactl", "list", "short", "sources"]), capture_output=True, text=True).stdout
    for line in out.splitlines():
        f = line.split("\t")
        if "JBL_Quantum_650" in f[1] and not f[1].endswith(".monitor"):
            return f[0], f[1]
    return None, None


def pw_mute(name):
    r = subprocess.run(as_user(["pactl", "get-source-mute", name]), capture_output=True, text=True)
    return r.stdout.strip().removeprefix("Mute: ") or r.stderr.strip()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("-o", "--out", help="also append the log to this file")
    a = ap.parse_args()
    if os.geteuid() != 0:
        sys.exit("needs root: sudo python3 " + sys.argv[0])
    out = open(a.out, "a") if a.out else None

    def log(src, msg):
        line = f"{datetime.datetime.now():%H:%M:%S.%f}"[:-3] + f"  {src:<5} {msg}"
        print(line, flush=True)
        if out:
            out.write(line + "\n"); out.flush()

    bus, dev = find_usb()
    evpath, hidpath = find_evdev(), find_hidraw()
    subprocess.run(["modprobe", "usbmon"], check=False)
    ev = open(evpath, "rb", buffering=0)
    hid = open(hidpath, "rb", buffering=0)
    mon = open(f"/sys/kernel/debug/usb/usbmon/{bus}u", "rb", buffering=0)
    src_idx, src_name = jbl_source()
    pw = subprocess.Popen(as_user(["pactl", "subscribe"]), stdout=subprocess.PIPE, text=True, bufsize=1)
    log("info", f"usb {bus}:{dev:03d}  evdev {evpath}  hidraw {hidpath}  pw source #{src_idx}")
    if src_name:
        log("pw", f"mute={pw_mute(src_name)}")
    last_pw = None
    monbuf = b""
    fds = {ev: "ev", hid: "hid", mon: "mon", pw.stdout: "pw"}
    try:
        while True:
            for f in select.select(list(fds), [], [])[0]:
                kind = fds[f]
                if kind == "ev":
                    _, _, t, c, v = struct.unpack(EVFMT, ev.read(struct.calcsize(EVFMT)))
                    if t == EV_KEY and c == KEY_MICMUTE:
                        log("evdev", f"KEY_MICMUTE {['release', 'PRESS', 'repeat'][v]}")
                    elif t == EV_LED and c == LED_MUTE:
                        log("evdev", f"LED_MUTE <- {v}   (host wrote the mute LED)")
                    elif t == EV_KEY:
                        log("evdev", f"key {c} = {v}")
                elif kind == "hid":
                    r = hid.read(64)
                    if r[0] == 0x2F:
                        log("hid", f"report 2f {r[1]:02x}  ({'MUTED' if r[1] & 2 else 'live'})")
                    elif r[0] == 0x86 and len(r) > 15 and r[3] == 0x03:
                        cmd = r[12] << 8 | r[11]
                        if cmd in (0x0C00, 0x0C03):
                            what = "mic present" if cmd == 0x0C00 else "mic muted"
                            log("hid", f"NOTIFY {cmd:04X} {r[15]:02x}  ({what}: {r[15] == 0xFF})")
                    elif r[0] != 0x86:
                        log("hid", "report " + r.hex(" "))
                elif kind == "mon":
                    monbuf += os.read(mon.fileno(), 65536)
                    *lines, monbuf = monbuf.split(b"\n")
                    for line in lines:
                        w = line.decode(errors="replace").split()
                        # tag ts S|C|E addr status/setup ...   addr = Xo:bus:dev:ep, o = OUT
                        if len(w) < 4 or w[2] != "S":
                            continue
                        typ, b, d, _ = w[3].split(":")
                        if int(b) != bus or int(d) != dev:
                            continue
                        if typ == "Co" and w[4] == "s" and w[7:8] == ["0388"]:
                            continue  # vendor feature report 0x88: qtach / QuantumService
                        if typ in ("Co", "Io") or (typ == "Ci" and w[4] == "s" and w[5] == "a1"):
                            log("usb", " ".join(w[3:]))
                elif kind == "pw":
                    line = pw.stdout.readline()
                    if src_idx and "source" in line and f"#{src_idx}" in line:
                        m = pw_mute(src_name)
                        if m != last_pw:
                            log("pw", f"mute={m}")
                            last_pw = m
    except KeyboardInterrupt:
        pass
    finally:
        pw.terminate()


if __name__ == "__main__":
    main()
