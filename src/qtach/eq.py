"""10-band EQ: parameters (cmd 0x0E02) and DSP coefficients (cmd 0x0E7F).

Decoded from QuantumENGINE on 2026-12-01 (captures_settings/20261201-123924-eq, see docs/PROTOCOL.md
"EQ"). Writing an EQ is two SETs, in this order, each acked with status 0:

  1. 0x0E02  parameters: what the headset stores and reports back (NOTIFY 0x0E02 after SET 0x0E01 ff)
  2. 0x0E7F  coefficients: what its DSP actually runs, computed on the host

encode_coefficients() reproduces every captured 0E7F block byte for byte (tests/test_eq.py).
"""
from __future__ import annotations

import math
import struct
from dataclasses import dataclass, field
from typing import List, Sequence, Tuple

PARAMS = 0x0E02        # SET: write parameters. NOTIFY: parameter dump
DUMP_REQUEST = 0x0E01  # SET ff: headset answers with NOTIFY 0x0E02
COEFFICIENTS = 0x0E7F  # SET: DSP coefficient block

FREQUENCIES = (31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000)
GAIN_MIN, GAIN_MAX = -12.0, 12.0  # QuantumENGINE's slider range (dB)

# Preset byte (first byte of the parameters). Seen: 0x00 Flat, 0x50 Bass Boost, 0xc1 custom.
PRESET_FLAT, PRESET_BASS_BOOST, PRESET_CUSTOM = 0x00, 0x50, 0xC1

_HEADER_LEN = 19
_BAND_LEN = 13
# Coefficient block: one section per sample rate the DSP can run at, in this order.
_SECTIONS = ((1, 44100), (2, 48000), (5, 88200), (6, 96000))
_HEADROOM = 1 / 1.19  # b0 of the first filter in every section (0x6b9022)


@dataclass(frozen=True)
class Band:
    freq: float
    gain: float = 0.0
    q: float = 1.0
    type: int = 1  # 1 = peaking; the only type QuantumENGINE has sent


@dataclass(frozen=True)
class Eq:
    bands: Tuple[Band, ...] = field(default_factory=lambda: tuple(Band(f) for f in FREQUENCIES))
    name: str = ""
    preset: int = PRESET_CUSTOM
    samplerate: int = 48000  # header field; always 48000 in SETs (dumps read on Linux say 48000 too)

    @staticmethod
    def from_gains(gains: Sequence[float], name: str = "", preset: int = PRESET_CUSTOM) -> "Eq":
        if len(gains) != len(FREQUENCIES):
            raise ValueError(f"need {len(FREQUENCIES)} gains, got {len(gains)}")
        for g in gains:
            if not GAIN_MIN <= g <= GAIN_MAX:
                raise ValueError(f"gain {g} dB outside {GAIN_MIN:+g}..{GAIN_MAX:+g}")
        return Eq(tuple(Band(f, float(g)) for f, g in zip(FREQUENCIES, gains)), name, preset)

    @property
    def gains(self) -> Tuple[float, ...]:
        return tuple(b.gain for b in self.bands)


# Built-in presets, exactly as QuantumENGINE writes them (tests/data/eq_vectors.json).
PRESETS = {
    "flat": Eq.from_gains((0,) * 10, "FLAT", PRESET_FLAT),
    "bass-boost": Eq.from_gains((6, 6, 4, 2, 0, 0, 0, 2, 1, 0), "BASS BOOST", PRESET_BASS_BOOST),
}
CUSTOM_NAME = "QTACH"
NAME_MAX = 10  # longest name seen ("BASS BOOST"); the real limit is unknown


def custom(gains: Sequence[int], name: str = CUSTOM_NAME) -> Eq:
    """A user curve. Whole dB only, like QuantumENGINE's sliders. All-zero gives Flat, as
    QuantumENGINE does for an unnamed custom curve edited back to zero."""
    if any(int(g) != g for g in gains):
        raise ValueError("gains must be whole dB")
    if not (name.isascii() and name.isprintable() and 0 < len(name) <= NAME_MAX):
        raise ValueError(f"name must be 1-{NAME_MAX} printable ASCII characters")
    if not any(gains) and name == CUSTOM_NAME:
        return PRESETS["flat"]
    return Eq.from_gains(gains, name.upper(), PRESET_CUSTOM)


def describe(e: Eq) -> str:
    """Multi-line text view: one row per band with a bar."""
    title = {PRESET_FLAT: "preset", PRESET_BASS_BOOST: "preset"}.get(e.preset, "custom")
    lines = [f"{e.name or '(no name)'}  ({title} {e.preset:#04x})"]
    for b in e.bands:
        f = f"{b.freq / 1000:g} kHz" if b.freq >= 1000 else f"{b.freq:g} Hz"
        n = round(abs(b.gain))
        left = " " * (12 - n) + "█" * n if b.gain < 0 else " " * 12
        right = "█" * n if b.gain > 0 else ""
        lines.append(f"  {f:>6} {b.gain:+5.1f} dB  {left}│{right}")
    return "\n".join(lines)


# ---- parameters (0x0E02) ------------------------------------------------------------------------
def parse_params(data: bytes) -> Eq:
    """Parse 0x0E02 data, from a SET or from the headset's NOTIFY dump.

    Layout: preset(1) 01 nbands(1) u32(0) u32 samplerate 8x00 | nbands x [type(1) freq gain q (f32)]
    | name (ASCII, rest of the data, no terminator).
    """
    if len(data) < _HEADER_LEN:
        raise ValueError(f"EQ parameters too short: {len(data)} bytes")
    preset, n = data[0], data[2]
    samplerate = struct.unpack_from("<I", data, 7)[0]
    end = _HEADER_LEN + n * _BAND_LEN
    if len(data) < end:
        raise ValueError(f"EQ parameters truncated: {n} bands need {end} bytes, got {len(data)}")
    bands = []
    for i in range(n):
        t, f, g, q = struct.unpack_from("<Bfff", data, _HEADER_LEN + i * _BAND_LEN)
        bands.append(Band(f, g, q, t))
    name = data[end:].decode("ascii", errors="replace")
    return Eq(tuple(bands), name, preset, samplerate)


def encode_params(eq: Eq) -> bytes:
    """0x0E02 data for a SET, laid out exactly as QuantumENGINE sends it."""
    name = eq.name.encode("ascii")
    out = bytes([eq.preset, 0x01, len(eq.bands)]) + struct.pack("<II", 0, eq.samplerate) + bytes(8)
    for b in eq.bands:
        out += struct.pack("<Bfff", b.type, b.freq, b.gain, b.q)
    return out + name


# ---- coefficients (0x0E7F) ----------------------------------------------------------------------
def peaking(freq: float, gain_db: float, q: float, fs: float) -> Tuple[float, float, float, float, float]:
    """RBJ audio-EQ-cookbook peaking filter, normalised by a0: (b0, b1, b2, a1, a2)."""
    a = 10 ** (gain_db / 40)
    w = 2 * math.pi * freq / fs
    alpha = math.sin(w) / (2 * q)
    cos = math.cos(w)
    a0 = 1 + alpha / a
    return ((1 + alpha * a) / a0, -2 * cos / a0, (1 - alpha * a) / a0, -2 * cos / a0, (1 - alpha / a) / a0)


def _fixed(x: float, frac_bits: int) -> bytes:
    """Signed 24-bit fixed point, stored as [mid, hi, 00, lo]."""
    v = int(round(x * (1 << frac_bits)))
    v = max(-0x800000, min(0x7FFFFF, v)) & 0xFFFFFF
    return bytes([(v >> 8) & 0xFF, v >> 16, 0, v & 0xFF])


def filter_order(bands: Sequence[Band]) -> List[Band]:
    """DSP order: stable sort by gain, highest first (boosts, then flat bands, then cuts)."""
    return [b for _, b in sorted(enumerate(bands), key=lambda ib: (-ib[1].gain, ib[0]))]


def peak_centi_db(bands: Sequence[Band], fs: float = 48000) -> int:
    """Peak of the whole curve in 0.01 dB, as in the last 8 bytes of 0x0E7F.

    Fitted to all 8 captured values (2026-12-01): magnitude response on 200 log-spaced points from
    20 Hz to 22050 Hz, rounded. A result <= 0 is sent as 1, or as 0 if any band is cut (flat -> 1,
    1 kHz -12 dB -> 0). The 44.1 and 48 kHz responses give the same values.
    """
    filters = [peaking(b.freq, b.gain, b.q, fs) for b in bands]
    peak = -math.inf
    for k in range(200):
        w = 2 * math.pi * 20 * (22050 / 20) ** (k / 199) / fs
        z1, z2 = complex(math.cos(w), -math.sin(w)), complex(math.cos(2 * w), -math.sin(2 * w))
        db = 0.0
        for b0, b1, b2, a1, a2 in filters:
            db += 20 * math.log10(abs((b0 + b1 * z1 + b2 * z2) / (1 + a1 * z1 + a2 * z2)))
        peak = max(peak, db)
    value = int(round(peak * 100))
    if value <= 0:
        value = 0 if any(b.gain < 0 for b in bands) else 1
    return value


def encode_coefficients(bands: Sequence[Band], peak: int | None = None) -> bytes:
    """0x0E7F data: biquad coefficients for the DSP at 44.1, 48, 88.2 and 96 kHz.

      header   00 4c 03 04 00 00 00            (0x034c = 844 bytes of sections, 4 sections)
      section  id 00 67 00 nfilters 00 | nfilters x [b0 b1/2 b2 a1/2 a2] (Q1.23) | make-up gain (Q6.18)
      tail     03 08 00 | u32 peak | u32 peak   (peak in 0.01 dB)

    Each filter is RBJ peaking with b divided by its own b0. The first filter's b is then scaled
    to _HEADROOM, and the section's make-up gain = (1 / _HEADROOM) x product of the original b0s.
    """
    order = filter_order(bands)
    out = bytearray(b"\x00\x4c\x03\x04\x00\x00\x00")
    for sid, fs in _SECTIONS:
        out += bytes([sid, 0x00, 0x67, 0x00, len(order), 0x00])
        makeup = 1 / _HEADROOM
        for i, band in enumerate(order):
            b0, b1, b2, a1, a2 = peaking(band.freq, band.gain, band.q, fs)
            makeup *= b0
            s = (_HEADROOM if i == 0 else 1.0) / b0
            for v in (b0 * s, b1 * s / 2, b2 * s, a1 / 2, a2):
                out += _fixed(v, 23)
        out += _fixed(makeup, 18)
    if peak is None:
        peak = peak_centi_db(bands)
    out += b"\x03\x08\x00" + struct.pack("<II", peak, peak)
    return bytes(out)
