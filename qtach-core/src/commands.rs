//! Known commands and their decoders. See docs/PROTOCOL.md for the full table.

pub const BATTERY: u16 = 0x000D;
pub const DEVICE_NAME: u16 = 0x0006;
pub const SERIAL: u16 = 0x0008;
/// Game/Chat wheel: 0x80 + position, 0 = Game end, 50 = centre, 100 = Chat end. Display only.
pub const GAME_CHAT: u16 = 0x0014;
/// Sidetone: bit 7 = on, bits 0-1 = level 1 Low / 2 Medium / 3 High.
pub const SIDETONE: u16 = 0x0023;
/// Mic plugged in: ff / 7f. Bounces for ~0.5 s on plug-in.
pub const MIC_PRESENT: u16 = 0x0C00;
/// Mic muted: ff / 7f. Every change is pushed ~4 times.
pub const MIC_MUTED: u16 = 0x0C03;
/// Sent with Op::Keepalive once a second by QuantumService.
pub const KEEPALIVE: u16 = 0x0043;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sidetone {
    Off,
    Low,
    Medium,
    High,
}

impl Sidetone {
    pub const ALL: [Sidetone; 4] = [Sidetone::Off, Sidetone::Low, Sidetone::Medium, Sidetone::High];

    /// The SET byte. Only these four values were seen from QuantumENGINE.
    pub fn set_value(self) -> u8 {
        match self {
            Sidetone::Off => 0x00,
            Sidetone::Low => 0x81,
            Sidetone::Medium => 0x82,
            Sidetone::High => 0x83,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Sidetone::Off => "off",
            Sidetone::Low => "low",
            Sidetone::Medium => "medium",
            Sidetone::High => "high",
        }
    }
    pub fn parse(s: &str) -> Option<Sidetone> {
        Sidetone::ALL.into_iter().find(|t| t.name() == s.to_ascii_lowercase())
    }
    pub fn index(self) -> i32 {
        self as i32
    }
    pub fn from_index(i: i32) -> Option<Sidetone> {
        Sidetone::ALL.get(usize::try_from(i).ok()?).copied()
    }
}

/// (on/off state, remembered level). After "off" the headset keeps the level.
pub fn decode_sidetone(d: &[u8]) -> Option<(Sidetone, Sidetone)> {
    let b = *d.first()?;
    let level = match b & 0x03 {
        1 => Sidetone::Low,
        2 => Sidetone::Medium,
        3 => Sidetone::High,
        _ => Sidetone::Off,
    };
    Some((if b & 0x80 != 0 { level } else { Sidetone::Off }, level))
}

pub fn describe_sidetone(d: &[u8]) -> String {
    match decode_sidetone(d) {
        Some((Sidetone::Off, level)) => format!("off ({})", level.name()),
        Some((on, _)) => on.name().to_string(),
        None => "?".into(),
    }
}

pub fn decode_flag(d: &[u8]) -> Option<bool> {
    d.first().map(|b| *b == 0xFF)
}

/// Battery byte: bit 7 = charging, bits 0-6 = percent. Over USB-C it read `0xc3` = 67 %, charging.
pub fn decode_battery(d: &[u8]) -> Option<(u8, bool)> {
    d.first().map(|b| ((b & 0x7f).min(100), b & 0x80 != 0))
}

pub fn describe_battery(percent: u8, charging: bool) -> String {
    if charging { format!("{percent}% (charging)") } else { format!("{percent}%") }
}

pub fn decode_game_chat(d: &[u8]) -> Option<u8> {
    d.first().map(|b| b.saturating_sub(0x80).min(100))
}

pub fn decode_ascii(d: &[u8]) -> String {
    let end = d.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
    d[..end].iter().map(|&b| if b.is_ascii() { b as char } else { '\u{fffd}' }).collect()
}

/// 'centre', '60% Game' or '100% Chat'.
pub fn describe_game_chat(pos: u8) -> String {
    let off = pos as i32 - 50;
    match off {
        0 => "centre".into(),
        _ => format!("{}% {}", off.abs() * 2, if off > 0 { "Chat" } else { "Game" }),
    }
}

/// Short name and readable value of a known command, for `qtach get` / `monitor`.
pub fn describe(cmd: u16, data: &[u8]) -> Option<(&'static str, String)> {
    Some(match cmd {
        BATTERY => ("battery", decode_battery(data).map(|(p, c)| describe_battery(p, c))?),
        DEVICE_NAME => ("name", decode_ascii(data)),
        SERIAL => ("serial", decode_ascii(data)),
        GAME_CHAT => ("gamechat", decode_game_chat(data).map(describe_game_chat)?),
        SIDETONE => ("sidetone", describe_sidetone(data)),
        MIC_PRESENT => ("mic", if decode_flag(data)? { "plugged in" } else { "unplugged" }.into()),
        MIC_MUTED => ("micmute", if decode_flag(data)? { "muted" } else { "live" }.into()),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidetone() {
        let d = |b: u8| describe_sidetone(&[b]);
        assert_eq!([d(0x83), d(0x81), d(0x82), d(0x02), d(0x01)], ["high", "low", "medium", "off (medium)", "off (low)"]);
        assert_eq!(Sidetone::ALL.map(|s| s.set_value()), [0x00, 0x81, 0x82, 0x83]);
    }
    #[test]
    fn flags_and_wheel() {
        assert_eq!((decode_flag(&[0xff]), decode_flag(&[0x7f])), (Some(true), Some(false)));
        assert_eq!([0x80, 0xb2, 0xe4].map(|b| decode_game_chat(&[b]).unwrap()), [0, 50, 100]);
        assert_eq!(describe_game_chat(62), "24% Chat");
        assert_eq!(decode_ascii(b"JBL Quantum 650\0\0"), "JBL Quantum 650");
    }
}
