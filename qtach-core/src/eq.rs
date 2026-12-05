//! 10-band EQ: parameters (cmd 0x0E02) and DSP coefficients (cmd 0x0E7F).
//!
//! Writing an EQ is two SETs, in this order: 0x0E02 parameters (what the headset stores and
//! dumps back after `SET 0E01 ff`), then 0x0E7F coefficients (what its DSP runs, computed here).
//! `encode_coefficients` reproduces every captured QuantumENGINE block byte for byte
//! (tests/data/eq_vectors.json). The maths mirrors the Python reference exactly, including
//! Python's round-half-to-even and CPython's complex division.

use std::f64::consts::PI;
use std::fmt;

pub const PARAMS: u16 = 0x0E02;
pub const DUMP_REQUEST: u16 = 0x0E01;
pub const COEFFICIENTS: u16 = 0x0E7F;

pub const FREQUENCIES: [f64; 10] = [31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
pub const GAIN_MIN: i32 = -12;
pub const GAIN_MAX: i32 = 12;

pub const PRESET_FLAT: u8 = 0x00;
pub const PRESET_BASS_BOOST: u8 = 0x50;
pub const PRESET_CUSTOM: u8 = 0xC1;

pub const CUSTOM_NAME: &str = "QTACH";
/// Longest name seen ("BASS BOOST"); the real limit is unknown.
pub const NAME_MAX: usize = 10;

const HEADER_LEN: usize = 19;
const BAND_LEN: usize = 13;
const SECTIONS: [(u8, f64); 4] = [(1, 44100.0), (2, 48000.0), (5, 88200.0), (6, 96000.0)];
const HEADROOM: f64 = 1.0 / 1.19;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub freq: f64,
    pub gain: f64,
    pub q: f64,
    /// 1 = peaking, the only type QuantumENGINE has sent.
    pub kind: u8,
}

impl Band {
    pub fn new(freq: f64, gain: f64) -> Band {
        Band { freq, gain, q: 1.0, kind: 1 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Eq {
    pub bands: Vec<Band>,
    pub name: String,
    pub preset: u8,
    /// Header field; always 48000 in SETs.
    pub samplerate: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EqError(pub String);

impl fmt::Display for EqError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for EqError {}

impl Eq {
    pub fn from_gains(gains: &[i32], name: &str, preset: u8) -> Result<Eq, EqError> {
        if gains.len() != FREQUENCIES.len() {
            return Err(EqError(format!("need {} gains, got {}", FREQUENCIES.len(), gains.len())));
        }
        if let Some(g) = gains.iter().find(|g| !(GAIN_MIN..=GAIN_MAX).contains(*g)) {
            return Err(EqError(format!("gain {g} dB outside {GAIN_MIN:+}..{GAIN_MAX:+}")));
        }
        Ok(Eq {
            bands: FREQUENCIES.iter().zip(gains).map(|(f, g)| Band::new(*f, *g as f64)).collect(),
            name: name.to_string(),
            preset,
            samplerate: 48000,
        })
    }

    pub fn gains(&self) -> Vec<f64> {
        self.bands.iter().map(|b| b.gain).collect()
    }

    /// Gains rounded to whole dB (the only values QuantumENGINE's UI can make).
    pub fn int_gains(&self) -> Vec<i32> {
        self.bands.iter().map(|b| b.gain.round() as i32).collect()
    }

    /// Same curve, ready to write (samplerate forced to 48000 as in every captured SET).
    pub fn for_write(&self) -> Eq {
        Eq { samplerate: 48000, ..self.clone() }
    }
}

pub fn flat() -> Eq {
    Eq::from_gains(&[0; 10], "FLAT", PRESET_FLAT).unwrap()
}

pub fn bass_boost() -> Eq {
    Eq::from_gains(&[6, 6, 4, 2, 0, 0, 0, 2, 1, 0], "BASS BOOST", PRESET_BASS_BOOST).unwrap()
}

/// QuantumENGINE's built-in presets: (CLI name, curve).
pub fn presets() -> Vec<(&'static str, Eq)> {
    vec![("flat", flat()), ("bass-boost", bass_boost())]
}

pub fn preset(name: &str) -> Option<Eq> {
    let key = name.to_ascii_lowercase().replace(' ', "-");
    presets().into_iter().find(|(n, _)| *n == key).map(|(_, e)| e)
}

pub fn validate_name(name: &str) -> Result<String, EqError> {
    let ok = !name.is_empty()
        && name.len() <= NAME_MAX
        && name.chars().all(|c| c.is_ascii() && !c.is_ascii_control());
    if ok {
        Ok(name.to_ascii_uppercase())
    } else {
        Err(EqError(format!("name must be 1-{NAME_MAX} printable ASCII characters")))
    }
}

/// A user curve. Whole dB only, like QuantumENGINE's sliders. All-zero with the default name
/// gives Flat, as QuantumENGINE does for an unnamed custom curve edited back to zero.
pub fn custom(gains: &[i32], name: &str) -> Result<Eq, EqError> {
    let name = validate_name(name)?;
    if gains.iter().all(|g| *g == 0) && name == CUSTOM_NAME {
        return Ok(flat());
    }
    Eq::from_gains(gains, &name, PRESET_CUSTOM)
}

pub fn freq_label(freq: f64) -> String {
    if freq >= 1000.0 {
        format!("{} kHz", freq / 1000.0)
    } else {
        format!("{freq} Hz")
    }
}

/// Multi-line text view: one row per band with a bar.
pub fn describe(e: &Eq) -> String {
    let kind = if e.preset == PRESET_FLAT || e.preset == PRESET_BASS_BOOST { "preset" } else { "custom" };
    let name = if e.name.is_empty() { "(no name)" } else { &e.name };
    let mut lines = vec![format!("{name}  ({kind} {:#04x})", e.preset)];
    for b in &e.bands {
        let n = b.gain.abs().round() as usize;
        let left = if b.gain < 0.0 { " ".repeat(12 - n.min(12)) + &"█".repeat(n) } else { " ".repeat(12) };
        let right = if b.gain > 0.0 { "█".repeat(n) } else { String::new() };
        lines.push(format!("  {:>6} {:+5.1} dB  {left}│{right}", freq_label(b.freq), b.gain));
    }
    lines.join("\n")
}

// ---- universal EQ model (every model with an EQ) ---------------------------------------------

/// What a model's EQ looks like, so one UI can draw any of them: real band frequencies, the
/// device's gain range and step, and its built-in presets.
#[derive(Debug, PartialEq)]
pub struct EqSpec {
    pub bands_hz: &'static [f64],
    pub gain_min: f64,
    pub gain_max: f64,
    /// Smallest change the device (or its app) makes, in dB.
    pub step: f64,
    /// Built-in presets, in the device's order (labels as shown).
    pub presets: &'static [&'static str],
    /// Bands can be set freely; otherwise the curve is read-only and only presets apply.
    pub custom: bool,
}

/// Quantum 650: QuantumENGINE's 10 bands, whole dB, -12..+12.
pub const SPEC_650: EqSpec = EqSpec {
    bands_hz: &FREQUENCIES,
    gain_min: GAIN_MIN as f64,
    gain_max: GAIN_MAX as f64,
    step: 1.0,
    presets: &["FLAT", "BASS BOOST"],
    custom: true,
};

impl EqSpec {
    /// Short band label for a slider: "31", "125", "1K", "16K".
    pub fn band_label(&self, i: usize) -> String {
        let f = self.bands_hz.get(i).copied().unwrap_or(0.0);
        if f >= 1000.0 {
            format!("{}K", f / 1000.0)
        } else {
            format!("{f}")
        }
    }

    /// `gain` clamped to the range and rounded to the step.
    pub fn snap(&self, gain: f64) -> f64 {
        let g = (gain / self.step).round() * self.step;
        g.clamp(self.gain_min, self.gain_max)
    }

    /// Largest magnitude of the range, for a symmetric UI scale.
    pub fn span(&self) -> f64 {
        self.gain_min.abs().max(self.gain_max.abs())
    }

    pub fn preset_index(&self, name: &str) -> Option<usize> {
        self.presets.iter().position(|p| p.eq_ignore_ascii_case(name))
    }
}

/// A model's current EQ in the universal shape.
#[derive(Debug, Clone, PartialEq)]
pub struct EqState {
    /// Index into `EqSpec::presets`; None for a custom (or unknown) curve.
    pub preset: Option<usize>,
    /// Shown name: the preset's, the custom curve's, or "" when unknown.
    pub name: String,
    /// dB, one per band; empty when the curve hasn't been read.
    pub gains: Vec<f64>,
}

impl EqState {
    /// A Quantum 650 curve.
    pub fn from_650(e: &Eq) -> EqState {
        let preset = match e.preset {
            PRESET_FLAT | PRESET_BASS_BOOST => SPEC_650.preset_index(&e.name),
            _ => None,
        };
        EqState { preset, name: e.name.clone(), gains: e.gains() }
    }
}

// ---- parameters (0x0E02) ----------------------------------------------------------------------

/// Parse 0x0E02 data, from a SET or from the headset's NOTIFY dump.
pub fn parse_params(data: &[u8]) -> Result<Eq, EqError> {
    if data.len() < HEADER_LEN {
        return Err(EqError(format!("EQ parameters too short: {} bytes", data.len())));
    }
    let (preset, n) = (data[0], data[2] as usize);
    let samplerate = u32::from_le_bytes(data[7..11].try_into().unwrap());
    let end = HEADER_LEN + n * BAND_LEN;
    if data.len() < end {
        return Err(EqError(format!("EQ parameters truncated: {n} bands need {end} bytes, got {}", data.len())));
    }
    let f32_at = |o: usize| f32::from_le_bytes(data[o..o + 4].try_into().unwrap()) as f64;
    let bands = (0..n)
        .map(|i| {
            let o = HEADER_LEN + i * BAND_LEN;
            Band { kind: data[o], freq: f32_at(o + 1), gain: f32_at(o + 5), q: f32_at(o + 9) }
        })
        .collect();
    let name = data[end..].iter().map(|&b| if b.is_ascii() { b as char } else { '\u{fffd}' }).collect();
    Ok(Eq { bands, name, preset, samplerate })
}

/// 0x0E02 data for a SET, laid out exactly as QuantumENGINE sends it.
pub fn encode_params(e: &Eq) -> Vec<u8> {
    let mut out = vec![e.preset, 0x01, e.bands.len() as u8];
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&e.samplerate.to_le_bytes());
    out.extend_from_slice(&[0u8; 8]);
    for b in &e.bands {
        out.push(b.kind);
        for v in [b.freq, b.gain, b.q] {
            out.extend_from_slice(&(v as f32).to_le_bytes());
        }
    }
    out.extend_from_slice(e.name.as_bytes());
    out
}

// ---- coefficients (0x0E7F) --------------------------------------------------------------------

/// RBJ audio-EQ-cookbook peaking filter, normalised by a0: (b0, b1, b2, a1, a2).
pub fn peaking(freq: f64, gain_db: f64, q: f64, fs: f64) -> [f64; 5] {
    let a = 10f64.powf(gain_db / 40.0);
    let w = 2.0 * PI * freq / fs;
    let alpha = w.sin() / (2.0 * q);
    let cos = w.cos();
    let a0 = 1.0 + alpha / a;
    [(1.0 + alpha * a) / a0, -2.0 * cos / a0, (1.0 - alpha * a) / a0, -2.0 * cos / a0, (1.0 - alpha / a) / a0]
}

/// Python's round(): nearest, ties to even.
fn py_round(x: f64) -> i64 {
    x.round_ties_even() as i64
}

/// Signed 24-bit fixed point, stored as [mid, hi, 00, lo].
fn fixed(x: f64, frac_bits: u32) -> [u8; 4] {
    let v = py_round(x * (1u64 << frac_bits) as f64).clamp(-0x80_0000, 0x7F_FFFF);
    let v = (v as u32) & 0xFF_FFFF;
    [((v >> 8) & 0xFF) as u8, (v >> 16) as u8, 0, (v & 0xFF) as u8]
}

/// DSP order: stable sort by gain, highest first (boosts, then flat bands, then cuts).
pub fn filter_order(bands: &[Band]) -> Vec<Band> {
    let mut v = bands.to_vec();
    v.sort_by(|a, b| b.gain.partial_cmp(&a.gain).unwrap_or(std::cmp::Ordering::Equal));
    v
}

#[derive(Clone, Copy)]
struct C(f64, f64);

impl C {
    fn add(self, o: C) -> C {
        C(self.0 + o.0, self.1 + o.1)
    }
    fn scale(self, k: f64) -> C {
        C(k * self.0, k * self.1)
    }
    /// CPython's _Py_c_quot (Smith's method).
    fn div(self, b: C) -> C {
        let (a, br, bi) = (self, b.0, b.1);
        if br.abs() >= bi.abs() {
            let ratio = bi / br;
            let denom = br + bi * ratio;
            C((a.0 + a.1 * ratio) / denom, (a.1 - a.0 * ratio) / denom)
        } else {
            let ratio = br / bi;
            let denom = br * ratio + bi;
            C((a.0 * ratio + a.1) / denom, (a.1 * ratio - a.0) / denom)
        }
    }
    fn abs(self) -> f64 {
        self.0.hypot(self.1)
    }
}

/// Peak of the whole curve in 0.01 dB, as in the last 8 bytes of 0x0E7F: magnitude response on
/// 200 log-spaced points from 20 Hz to 22050 Hz, rounded. <= 0 is sent as 1, or 0 if any band is cut.
pub fn peak_centi_db(bands: &[Band], fs: f64) -> u32 {
    let filters: Vec<[f64; 5]> = bands.iter().map(|b| peaking(b.freq, b.gain, b.q, fs)).collect();
    let mut peak = f64::NEG_INFINITY;
    for k in 0..200 {
        let w = 2.0 * PI * 20.0 * (22050.0f64 / 20.0).powf(k as f64 / 199.0) / fs;
        let z1 = C(w.cos(), -w.sin());
        let z2 = C((2.0 * w).cos(), -(2.0 * w).sin());
        let mut db = 0.0;
        for [b0, b1, b2, a1, a2] in &filters {
            let num = C(*b0, 0.0).add(z1.scale(*b1)).add(z2.scale(*b2));
            let den = C(1.0, 0.0).add(z1.scale(*a1)).add(z2.scale(*a2));
            db += 20.0 * num.div(den).abs().log10();
        }
        peak = peak.max(db);
    }
    let value = py_round(peak * 100.0);
    if value <= 0 {
        if bands.iter().any(|b| b.gain < 0.0) { 0 } else { 1 }
    } else {
        value as u32
    }
}

/// 0x0E7F data: biquad coefficients for the DSP at 44.1, 48, 88.2 and 96 kHz.
///
/// header `00 4c 03 04 00 00 00`; per section `id 00 67 00 nfilters 00 | nfilters x [b0 b1/2 b2
/// a1/2 a2] (Q1.23) | make-up gain (Q6.18)`; tail `03 08 00 | u32 peak | u32 peak`.
pub fn encode_coefficients(bands: &[Band]) -> Vec<u8> {
    let order = filter_order(bands);
    let mut out = vec![0x00, 0x4c, 0x03, 0x04, 0x00, 0x00, 0x00];
    for (sid, fs) in SECTIONS {
        out.extend_from_slice(&[sid, 0x00, 0x67, 0x00, order.len() as u8, 0x00]);
        let mut makeup = 1.0 / HEADROOM;
        for (i, band) in order.iter().enumerate() {
            let [b0, b1, b2, a1, a2] = peaking(band.freq, band.gain, band.q, fs);
            makeup *= b0;
            let s = (if i == 0 { HEADROOM } else { 1.0 }) / b0;
            for v in [b0 * s, b1 * s / 2.0, b2 * s, a1 / 2.0, a2] {
                out.extend_from_slice(&fixed(v, 23));
            }
        }
        out.extend_from_slice(&fixed(makeup, 18));
    }
    let peak = peak_centi_db(bands, 48000.0);
    out.extend_from_slice(&[0x03, 0x08, 0x00]);
    out.extend_from_slice(&peak.to_le_bytes());
    out.extend_from_slice(&peak.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_650() {
        assert_eq!(SPEC_650.bands_hz.len(), 10);
        assert_eq!((0..10).map(|i| SPEC_650.band_label(i)).collect::<Vec<_>>(),
                   ["31", "62", "125", "250", "500", "1K", "2K", "4K", "8K", "16K"]);
        assert_eq!(SPEC_650.snap(12.6), 12.0);
        assert_eq!(SPEC_650.snap(-3.4), -3.0);
        assert_eq!(SPEC_650.span(), 12.0);
        let s = EqState::from_650(&bass_boost());
        assert_eq!((s.preset, s.name.as_str()), (Some(1), "BASS BOOST"));
        let c = EqState::from_650(&custom(&[1, 0, 0, 0, 0, 0, 0, 0, 0, -2], "mine").unwrap());
        assert_eq!((c.preset, c.name.as_str(), c.gains[9]), (None, "MINE", -2.0));
    }

    const VECTORS: &str = include_str!("../../tests/data/eq_vectors.json");
    const GAINS: [(&str, [i32; 10]); 7] = [
        ("flat", [0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
        ("bass_boost", [6, 6, 4, 2, 0, 0, 0, 2, 1, 0]),
        ("peak_1k_plus12", [0, 0, 0, 0, 0, 12, 0, 0, 0, 0]),
        ("cut_1k_minus12", [0, 0, 0, 0, 0, -12, 0, 0, 0, 0]),
        ("low_31_plus12", [12, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
        ("two_band_31_16k_plus12", [12, 0, 0, 0, 0, 0, 0, 0, 0, 12]),
        ("boost_order_31_plus1_16k_plus12", [1, 0, 0, 0, 0, 0, 0, 0, 0, 12]),
    ];

    fn vector(name: &str, field: &str) -> Vec<u8> {
        let v: serde_json::Value = serde_json::from_str(VECTORS).unwrap();
        let h = v[name][field].as_str().unwrap();
        (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn coefficients_match_all_captures_byte_for_byte() {
        for (name, gains) in GAINS {
            let e = Eq::from_gains(&gains, "", PRESET_CUSTOM).unwrap();
            assert_eq!(encode_coefficients(&e.bands), vector(name, "coefs"), "{name}");
        }
    }

    #[test]
    fn params_roundtrip_all_captures() {
        for (name, gains) in GAINS {
            let raw = vector(name, "params");
            let e = parse_params(&raw).unwrap();
            assert_eq!(e.int_gains(), gains.to_vec(), "{name}");
            assert_eq!(encode_params(&e), raw, "{name}");
            // and the coefficients from the parsed (f32) bands are the same
            assert_eq!(encode_coefficients(&e.bands), vector(name, "coefs"), "{name}");
        }
    }

    #[test]
    fn presets_match_quantumengine() {
        for (p, key) in [(flat(), "flat"), (bass_boost(), "bass_boost")] {
            assert_eq!(encode_params(&p), vector(key, "params"), "{key}");
            assert_eq!(encode_coefficients(&p.bands), vector(key, "coefs"), "{key}");
        }
    }

    #[test]
    fn custom_rules() {
        let c = custom(&[0, 0, 0, 0, 0, 12, 0, 0, 0, 0], "qtach").unwrap();
        assert_eq!((c.preset, c.name.as_str()), (PRESET_CUSTOM, "QTACH"));
        assert_eq!(custom(&[0; 10], CUSTOM_NAME).unwrap(), flat());
        assert!(custom(&[13, 0, 0, 0, 0, 0, 0, 0, 0, 0], "X").is_err());
        assert!(custom(&[0; 9], "X").is_err());
        assert!(custom(&[1; 10], "TOO LONG NAME").is_err());
        assert!(custom(&[1; 10], "").is_err());
    }

    #[test]
    fn fixed_point_examples() {
        assert_eq!(fixed(1.0, 23), [0xff, 0x7f, 0x00, 0xff]);
        assert_eq!(fixed(1.0 / 1.19, 23), [0x90, 0x6b, 0x00, 0x22]);
        assert_eq!(fixed(1.19, 18), [0xc2, 0x04, 0x00, 0x8f]);
    }
}
