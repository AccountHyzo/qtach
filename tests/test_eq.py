"""EQ encoding, checked byte for byte against QuantumENGINE's own SETs (tests/data/eq_vectors.json,
from captures_settings/20261201-123924-eq). Kept free of other qtach modules so it also runs on an
old Python 3.7 (the one found on the Windows side)."""
import json
import os
import struct
import unittest

from qtach import eq
from qtach.protocol import Op, encode_parts

with open(os.path.join(os.path.dirname(__file__), "data", "eq_vectors.json")) as fh:
    VECTORS = {k: v for k, v in json.load(fh).items() if not k.startswith("_")}

GAINS = {
    "flat": (0, 0, 0, 0, 0, 0, 0, 0, 0, 0),
    "bass_boost": (6, 6, 4, 2, 0, 0, 0, 2, 1, 0),
    "peak_1k_plus12": (0, 0, 0, 0, 0, 12, 0, 0, 0, 0),
    "cut_1k_minus12": (0, 0, 0, 0, 0, -12, 0, 0, 0, 0),
    "low_31_plus12": (12, 0, 0, 0, 0, 0, 0, 0, 0, 0),
    "two_band_31_16k_plus12": (12, 0, 0, 0, 0, 0, 0, 0, 0, 12),
    "boost_order_31_plus1_16k_plus12": (1, 0, 0, 0, 0, 0, 0, 0, 0, 12),
}


class ParamsTest(unittest.TestCase):
    def test_parse_captured(self):
        for name, v in VECTORS.items():
            with self.subTest(name):
                e = eq.parse_params(bytes.fromhex(v["params"]))
                self.assertEqual(e.gains, GAINS[name])
                self.assertEqual([b.freq for b in e.bands], list(eq.FREQUENCIES))
                self.assertEqual({(b.q, b.type) for b in e.bands}, {(1.0, 1)})
                self.assertEqual(e.samplerate, 48000)

    def test_names_and_presets(self):
        bb = eq.parse_params(bytes.fromhex(VECTORS["bass_boost"]["params"]))
        self.assertEqual((bb.preset, bb.name), (eq.PRESET_BASS_BOOST, "BASS BOOST"))
        flat = eq.parse_params(bytes.fromhex(VECTORS["flat"]["params"]))
        self.assertEqual((flat.preset, flat.name), (eq.PRESET_FLAT, "FLAT"))
        new = eq.parse_params(bytes.fromhex(VECTORS["boost_order_31_plus1_16k_plus12"]["params"]))
        self.assertEqual((new.preset, new.name), (eq.PRESET_CUSTOM, "NEW"))

    def test_encode_roundtrip_bytes(self):
        for name, v in VECTORS.items():
            with self.subTest(name):
                raw = bytes.fromhex(v["params"])
                self.assertEqual(eq.encode_params(eq.parse_params(raw)), raw)

    def test_from_gains_matches_capture(self):
        raw = bytes.fromhex(VECTORS["bass_boost"]["params"])
        e = eq.Eq.from_gains(GAINS["bass_boost"], "BASS BOOST", eq.PRESET_BASS_BOOST)
        self.assertEqual(eq.encode_params(e), raw)

    def test_gain_range(self):
        with self.assertRaises(ValueError):
            eq.Eq.from_gains((13, 0, 0, 0, 0, 0, 0, 0, 0, 0))
        with self.assertRaises(ValueError):
            eq.Eq.from_gains((0,) * 9)

    def test_headset_dump(self):
        """The headset's own NOTIFY dump (tests/test_protocol.py) has 48 in the rate field, no name."""
        dump = bytes.fromhex("00010a00000000300000000000000000000000") + b"".join(
            struct.pack("<Bfff", 1, f, 0, 1) for f in eq.FREQUENCIES)
        e = eq.parse_params(dump)
        self.assertEqual((e.samplerate, e.name, e.gains), (48, "", (0,) * 10))


class CoefficientsTest(unittest.TestCase):
    def test_matches_capture_exactly(self):
        for name, v in VECTORS.items():
            with self.subTest(name):
                bands = eq.Eq.from_gains(GAINS[name]).bands
                self.assertEqual(eq.encode_coefficients(bands).hex(), v["coefs"])

    def test_length(self):
        self.assertEqual(len(eq.encode_coefficients(eq.Eq().bands)), 858)

    def test_filter_order_is_by_gain(self):
        bands = eq.Eq.from_gains((1, 0, 0, 0, 0, -3, 0, 0, 6, 12)).bands
        self.assertEqual([b.freq for b in eq.filter_order(bands)],
                         [16000, 8000, 31, 62, 125, 250, 500, 2000, 4000, 1000])

    def test_flat_section_is_headroom_and_makeup(self):
        c = eq.encode_coefficients(eq.Eq().bands)
        self.assertEqual(c[13:17], bytes.fromhex("906b0022"))   # first b0 = 1/1.19 in Q1.23
        self.assertEqual(c[213:217], bytes.fromhex("c204008f"))  # make-up 1.19 in Q6.18

    def test_peak_field(self):
        expected = {"flat": 1, "bass_boost": 925, "peak_1k_plus12": 1200, "cut_1k_minus12": 0,
                    "low_31_plus12": 1198, "two_band_31_16k_plus12": 1199,
                    "boost_order_31_plus1_16k_plus12": 1199}
        for name, value in expected.items():
            with self.subTest(name):
                self.assertEqual(eq.peak_centi_db(eq.Eq.from_gains(GAINS[name]).bands), value)


class MultipartTest(unittest.TestCase):
    def test_params_split_like_capture(self):
        data = bytes.fromhex(VECTORS["bass_boost"]["params"])
        reports = encode_parts(Op.SET, eq.PARAMS, data)
        self.assertEqual(len(reports), 3)
        # first report as captured at 12:39:54.256
        self.assertEqual(reports[0][:16].hex(), "8800dd020003003700020e9f0050010a")
        self.assertEqual([r[7] for r in reports], [0x37, 0x37, len(data) + 4 - 2 * 0x37])
        self.assertEqual(b"".join(r[9:9 + r[7]] for r in reports), struct.pack("<HH", 0x0E02, len(data)) + data)

    def test_coefficients_need_16_reports(self):
        reports = encode_parts(Op.SET, eq.COEFFICIENTS, eq.encode_coefficients(eq.Eq().bands))
        self.assertEqual([r[5] for r in reports], [16] * 16)
        self.assertEqual([r[6] for r in reports], list(range(16)))
        self.assertEqual(reports[0][:15].hex(), "8800dd020010003700" + "7f0e5a03004c")
        self.assertTrue(all(len(r) == 64 for r in reports))


if __name__ == "__main__":
    unittest.main()


class PresetTest(unittest.TestCase):
    def test_presets_match_quantumengine(self):
        for name, key in (("flat", "flat"), ("bass-boost", "bass_boost")):
            with self.subTest(name):
                p = eq.PRESETS[name]
                self.assertEqual(eq.encode_params(p).hex(), VECTORS[key]["params"])
                self.assertEqual(eq.encode_coefficients(p.bands).hex(), VECTORS[key]["coefs"])

    def test_custom(self):
        c = eq.custom((0, 0, 0, 0, 0, 12, 0, 0, 0, 0))
        self.assertEqual((c.preset, c.name), (eq.PRESET_CUSTOM, "QTACH"))
        self.assertEqual(eq.encode_coefficients(c.bands).hex(), VECTORS["peak_1k_plus12"]["coefs"])

    def test_custom_zero_is_flat(self):
        self.assertIs(eq.custom((0,) * 10), eq.PRESETS["flat"])

    def test_custom_rejects(self):
        for gains, name in (((13,) + (0,) * 9, "X"), ((1.5,) + (0,) * 9, "X"), ((0,) * 9, "X"),
                            ((1,) * 10, "TOO LONG NAME"), ((1,) * 10, "")):
            with self.subTest(gains=gains, name=name), self.assertRaises(ValueError):
                eq.custom(gains, name)
