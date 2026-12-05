"""Tests built from real traffic in captures/init_seq.txt."""
import struct
import unittest

from qtach import audio, commands
from qtach.alerts import LowBatteryAlerter
from qtach.protocol import Op, Reassembler, encode


def report(hexstr: str) -> bytes:
    return bytes.fromhex(hexstr).ljust(64, b"\0")


class EncodeTest(unittest.TestCase):
    def test_get_battery_matches_capture(self):
        self.assertEqual(encode(Op.GET, 0x000D)[:11], bytes.fromhex("88 00 dd 01 00 01 00 02 00 0d 00"))

    def test_keepalive_matches_capture(self):
        self.assertEqual(encode(Op.KEEPALIVE, 0x0043)[:11], bytes.fromhex("88 00 dd 04 00 01 00 02 00 43 00"))

    def test_set_matches_capture(self):
        self.assertEqual(encode(Op.SET, 0x0E01, b"\xff")[:14],
                         bytes.fromhex("88 00 dd 02 00 01 00 05 00 01 0e 01 00 ff"))

    def test_length(self):
        self.assertEqual(len(encode(Op.GET, 1)), 64)


class DecodeTest(unittest.TestCase):
    def test_battery_reply(self):
        f = Reassembler().feed(report("86 00 dd 01 00 01 00 07 00 00 00 0d 00 01 00 5a"))
        self.assertEqual((f.op, f.status, f.cmd, f.data), (Op.GET, 0, 0x000D, b"\x5a"))

    def test_battery_notify(self):
        f = Reassembler().feed(report("86 00 dd 03 00 01 00 07 00 00 00 0d 00 01 00 5b"))
        self.assertEqual((f.op, f.data), (Op.NOTIFY, b"\x5b"))

    def test_name(self):
        f = Reassembler().feed(report(
            "86 00 dd 01 00 01 00 15 00 00 00 06 00 0f 00 4a 42 4c 20 51 75 61 6e 74 75 6d 20 36 35 30"))
        self.assertEqual(f.data, b"JBL Quantum 650")

    def test_set_ack(self):
        f = Reassembler().feed(report("86 00 dd 02 00 01 00 02 00 00 00"))
        self.assertEqual((f.op, f.status, f.cmd), (Op.SET, 0, None))

    def test_ignores_other_reports(self):
        self.assertIsNone(Reassembler().feed(report("0c 01 00")))

    def test_multipart_eq_dump(self):
        r = Reassembler()
        parts = [
            "86 00 dd 03 00 03 00 37 00 00 00 02 0e 95 00 00 01 0a 00 00 00 00 30 00 00 00 00 00 00 00 00 00 00 00 01 00 00 f8 41 00 00 00 00 00 00 80 3f 01 00 00 78 42 00 00 00 00 00 00 80 3f 01 00 00 fa",
            "86 00 dd 03 00 03 01 37 00 42 00 00 00 00 00 00 80 3f 01 00 00 7a 43 00 00 00 00 00 00 80 3f 01 00 00 fa 43 00 00 00 00 00 00 80 3f 01 00 00 7a 44 00 00 00 00 00 00 80 3f 01 00 00 fa 44",
            "86 00 dd 03 00 03 02 2d 00 00 00 00 00 80 3f 01 00 00 7a 45 00 00 00 00 00 00 80 3f 01 00 00 fa 45 00 00 00 00 00 00 80 3f 01 00 00 7a 46 00 00 00 00 00 00 80 3f",
        ]
        self.assertIsNone(r.feed(report(parts[0])))
        self.assertIsNone(r.feed(report(parts[1])))
        f = r.feed(report(parts[2]))
        self.assertEqual((f.op, f.cmd, len(f.data)), (Op.NOTIFY, 0x0E02, 0x95))
        # 10 bands of 13 bytes at the end: type(1) freq(f32) gain(f32) q(f32)
        bands = [struct.unpack_from("<Bfff", f.data, 19 + 13 * i) for i in range(10)]
        self.assertEqual([b[1] for b in bands], [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000])

    def test_lost_part_dropped(self):
        r = Reassembler()
        r.feed(report("86 00 dd 03 00 03 00 02 00 00 00"))
        self.assertIsNone(r.feed(report("86 00 dd 03 00 03 02 02 00 00 00")))


class AlerterTest(unittest.TestCase):
    def test_fires_once_per_threshold(self):
        a = LowBatteryAlerter((20, 10))
        self.assertEqual([a.update(p) for p in (50, 21, 20, 19, 15, 10, 9)], [None, None, 20, None, None, 10, None])

    def test_starting_low_reports_lowest(self):
        self.assertEqual(LowBatteryAlerter((20, 10)).update(8), 10)

    def test_rearms_after_charging(self):
        a = LowBatteryAlerter((20,), rearm_margin=5)
        a.update(20)
        self.assertIsNone(a.update(24))
        self.assertIsNone(a.update(20))  # not charged enough to re-arm
        a.update(25)
        self.assertEqual(a.update(20), 20)


if __name__ == "__main__":
    unittest.main()


class GameChatTest(unittest.TestCase):
    """Values from the wheel test on 2026-12-01 (NOTIFY 0x0014)."""

    def test_decode_ends_and_centre(self):
        dec = commands.GAME_CHAT.decode
        self.assertEqual([dec(b"\x80"), dec(b"\xb2"), dec(b"\xe4")], [0, 50, 100])

    def test_notify_frame(self):
        f = Reassembler().feed(report("86 00 dd 03 00 01 00 07 00 00 00 14 00 01 00 c1"))
        self.assertEqual((f.op, f.cmd), (Op.NOTIFY, 0x0014))
        self.assertEqual(commands.GAME_CHAT.decode(f.data), 65)

    def test_describe(self):
        d = commands.describe_game_chat
        self.assertEqual([d(50), d(0), d(100), d(65)], ["centre", "100% Game", "100% Chat", "30% Chat"])

    def test_slider(self):
        self.assertEqual(commands.game_chat_slider(50), "Game ━━━━━●━━━━━ Chat")
        self.assertEqual(commands.game_chat_slider(0), "Game ●━━━━━━━━━━ Chat")


class AudioNodesTest(unittest.TestCase):
    """Shape of `pactl -f json list sinks/sources` on 2026-12-01 (Pro Audio, dual layout)."""

    def _node(self, name, desc, pct, mute=False):
        return {"name": name, "description": desc, "mute": mute,
                "volume": {"aux0": {"value_percent": f"{pct}%"}, "aux1": {"value_percent": f"{pct}%"}}}

    def test_roles(self):
        base = "alsa_output.usb-Harman_International_Inc._JBL_Quantum_650_Wireless_MM0000-LP0000000-00"
        sinks = [self._node(base + ".pro-output-0", "JBL Quantum 650 Game", 70),
                 self._node(base + ".pro-output-1", "JBL Quantum 650 Chat", 40, True),
                 self._node("alsa_output.pci-0000_0a_00.6.analog-stereo", "Speakers", 50)]
        sources = [self._node(base + ".pro-output-0.monitor", "Monitor", 100),
                   self._node(base.replace("output", "input") + ".pro-input-0", "JBL Quantum 650 Mic", 100, True)]
        nodes = audio.parse_nodes(sinks, sources)
        self.assertEqual(sorted(nodes), ["chat", "game", "mic"])
        self.assertEqual((nodes["game"].volume, nodes["game"].kind), (70, "sink"))
        self.assertTrue(nodes["chat"].mute)
        self.assertEqual(nodes["mic"].kind, "source")

    def test_chat_only_layout_has_no_chat(self):
        self.assertEqual(audio.parse_nodes([], []), {})


class SettingsTest(unittest.TestCase):
    """captures_settings/20261201-131439-misc and -132141-micplug."""

    def test_sidetone_set_matches_capture(self):
        self.assertEqual(encode(Op.SET, 0x0023, bytes([commands.SIDETONE_SET["low"]]))[:14],
                         bytes.fromhex("88 00 dd 02 00 01 00 05 00 23 00 01 00 81"))
        self.assertEqual(encode(Op.SET, 0x0023, bytes([commands.SIDETONE_SET["off"]]))[:14],
                         bytes.fromhex("88 00 dd 02 00 01 00 05 00 23 00 01 00 00"))

    def test_sidetone_decode(self):
        d = commands.SIDETONE.decode
        self.assertEqual([d(bytes([b])) for b in (0x83, 0x81, 0x82, 0x02, 0x01)],
                         ["high", "low", "medium", "off (medium)", "off (low)"])

    def test_mic_flags(self):
        self.assertTrue(commands.MIC_PRESENT.decode(b"\xff"))
        self.assertFalse(commands.MIC_PRESENT.decode(b"\x7f"))
        self.assertTrue(commands.MIC_MUTED.decode(b"\xff"))
        self.assertFalse(commands.MIC_MUTED.decode(b"\x7f"))
