"""MicMuteSync: debounces the 0C03 bursts from captures_linux/micmute-1333.txt into one apply."""
import time
import unittest

from qtach.device import State
from qtach.micsync import MicMuteSync
from qtach.protocol import Reassembler


def notify_0c03(value: int):
    return Reassembler().feed(bytes.fromhex(f"86 00 dd 03 00 01 00 07 00 00 00 03 0c 01 00 {value:02x}").ljust(64, b"\0"))


class MicMuteSyncTest(unittest.TestCase):
    def setUp(self):
        self.applied = []
        self.sync = MicMuteSync(self.applied.append, settle=0.05)

    def test_plug_in_bounce_applies_final_state_once(self):
        for v in (0x7f, 0x7f, 0x7f, 0x7f, 0xff, 0x7f, 0x7f, 0x7f, 0x7f, 0x7f):  # 13:34:10-11
            self.sync.on_frame(notify_0c03(v))
        time.sleep(0.15)
        self.assertEqual(self.applied, [False])

    def test_button_mute(self):
        for _ in range(3):
            self.sync.on_frame(notify_0c03(0xff))
        time.sleep(0.15)
        self.assertEqual(self.applied, [True])

    def test_disconnect_cancels_pending(self):
        self.sync.on_frame(notify_0c03(0xff))
        self.sync.on_state(State.HEADSET_OFF)
        time.sleep(0.15)
        self.assertEqual(self.applied, [])

    def test_other_commands_ignored(self):
        f = Reassembler().feed(bytes.fromhex("86 00 dd 03 00 01 00 07 00 00 00 00 0c 01 00 ff").ljust(64, b"\0"))
        self.sync.on_frame(f)  # 0C00 mic present
        time.sleep(0.15)
        self.assertEqual(self.applied, [])
