//! One battery reading for every model, whatever reports it: the Quantum 650's HID session, BlueZ
//! (any Bluetooth headset), or the earbuds' control channel (per bud). Front ends and the
//! low-battery alerts read only this.

use crate::buds::Buds;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Levels {
    /// One level for the whole headset.
    Single(u8),
    /// Earbuds: a bud in the case (or not reported yet) is None.
    Buds { left: Option<u8>, right: Option<u8> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Quantum 650 protocol (dongle or cable): pushed, plus polled.
    Hid,
    /// BlueZ `Battery1` (the headset's HFP report).
    Bluez,
    /// Earbuds' RFCOMM channel.
    Buds,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    pub levels: Levels,
    /// None when the source doesn't say.
    pub charging: Option<bool>,
    pub source: Source,
    /// The source has stopped updating it (earbuds whose channel another device holds).
    pub stale: bool,
}

impl Battery {
    pub fn hid(percent: u8, charging: bool) -> Battery {
        Battery { levels: Levels::Single(percent.min(100)), charging: Some(charging), source: Source::Hid, stale: false }
    }

    pub fn bluez(percent: u8) -> Battery {
        Battery { levels: Levels::Single(percent.min(100)), charging: None, source: Source::Bluez, stale: false }
    }

    /// The buds' levels; None until at least one bud has reported.
    pub fn buds(b: &Buds) -> Option<Battery> {
        if b.left.is_none() && b.right.is_none() {
            return None;
        }
        Some(Battery {
            levels: Levels::Buds { left: b.left, right: b.right },
            charging: None,
            source: Source::Buds,
            stale: b.taken && !b.online,
        })
    }

    /// The level to show as one number: the lower bud for earbuds.
    pub fn lowest(&self) -> Option<u8> {
        match self.levels {
            Levels::Single(p) => Some(p),
            Levels::Buds { left, right } => left.into_iter().chain(right).min(),
        }
    }

    /// (left, right) for earbuds.
    pub fn per_bud(&self) -> Option<(Option<u8>, Option<u8>)> {
        match self.levels {
            Levels::Buds { left, right } => Some((left, right)),
            Levels::Single(_) => None,
        }
    }

    pub fn is_charging(&self) -> bool {
        self.charging == Some(true)
    }

    /// "89%", "89%, charging", "L 80% R –".
    pub fn describe(&self) -> String {
        let pct = |b: Option<u8>| b.map_or("–".to_string(), |b| format!("{b}%"));
        match self.levels {
            Levels::Single(p) if self.is_charging() => format!("{p}%, charging"),
            Levels::Single(p) => format!("{p}%"),
            Levels::Buds { left, right } => format!("L {} R {}", pct(left), pct(right)),
        }
    }
}

/// The battery sources a front end hears from, and which one to show.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sources {
    pub hid: Option<Battery>,
    pub bluez: Option<Battery>,
    pub buds: Option<Battery>,
}

impl Sources {
    /// The HID session knows best (it has the charging bit); earbuds' per-bud levels beat BlueZ's
    /// single combined level.
    pub fn current(&self) -> Option<Battery> {
        self.hid.or(self.buds).or(self.bluez)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_prefers_hid_then_buds() {
        let mut s = Sources { bluez: Some(Battery::bluez(70)), ..Default::default() };
        assert_eq!(s.current().unwrap().lowest(), Some(70));
        let mut buds = Buds::default();
        (buds.left, buds.online) = (Some(80), true);
        s.buds = Battery::buds(&buds);
        let c = s.current().unwrap();
        assert_eq!((c.lowest(), c.per_bud()), (Some(80), Some((Some(80), None))));
        s.hid = Some(Battery::hid(40, true));
        assert_eq!(s.current().unwrap().describe(), "40%, charging");
    }

    #[test]
    fn buds_without_levels_are_no_reading() {
        let mut buds = Buds::default();
        buds.online = true;
        assert_eq!(Battery::buds(&buds), None);
        (buds.left, buds.right, buds.online, buds.taken) = (Some(30), Some(20), false, true);
        let b = Battery::buds(&buds).unwrap();
        assert_eq!(b.lowest(), Some(20));
        assert!(b.stale);
        assert_eq!(b.describe(), "L 30% R 20%");
    }
}
