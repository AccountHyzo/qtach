//! Low-battery alert logic (no GUI).

use std::collections::{BTreeSet, HashMap};

use crate::battery::{Battery, Levels};

/// Fires once per threshold on the way down; re-arms after charging past threshold + margin.
pub struct LowBatteryAlerter {
    pub thresholds: Vec<u8>, // descending
    rearm_margin: u8,
    fired: BTreeSet<u8>,
}

impl LowBatteryAlerter {
    pub fn new(thresholds: &[u8]) -> Self {
        let mut t: Vec<u8> = thresholds.iter().copied().collect::<BTreeSet<_>>().into_iter().collect();
        t.reverse();
        LowBatteryAlerter { thresholds: t, rearm_margin: 5, fired: BTreeSet::new() }
    }

    pub fn set_thresholds(&mut self, thresholds: &[u8]) {
        *self = LowBatteryAlerter { fired: std::mem::take(&mut self.fired), ..Self::new(thresholds) };
    }

    /// The lowest threshold newly crossed, if any.
    pub fn update(&mut self, percent: u8) -> Option<u8> {
        let margin = self.rearm_margin;
        self.fired.retain(|t| (percent as u16) < *t as u16 + margin as u16);
        let crossed: Vec<u8> =
            self.thresholds.iter().copied().filter(|t| percent <= *t && !self.fired.contains(t)).collect();
        self.fired.extend(crossed.iter().copied());
        crossed.into_iter().min()
    }

    pub fn is_critical(&self, threshold: u8) -> bool {
        self.thresholds.last() == Some(&threshold)
    }
}

/// A low-battery alert to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub percent: u8,
    pub critical: bool,
    /// "left bud" / "right bud" for earbuds; None for a single level.
    pub part: Option<&'static str>,
}

impl Alert {
    /// Notification text for headset `name`: (summary, body).
    pub fn text(&self, name: &str) -> (String, String) {
        let summary = match self.part {
            Some(part) => format!("{name}: {part} battery low"),
            None => format!("{name}: battery low"),
        };
        let what = if self.part.is_some() { "The bud" } else { "The headset" };
        let body = if self.critical {
            format!("Battery at {}%. {what} will turn off soon.", self.percent)
        } else {
            format!("Battery at {}%. Charge it soon.", self.percent)
        };
        (summary, body)
    }
}

/// One `LowBatteryAlerter` per headset (and per bud), so switching headsets doesn't re-fire or
/// swallow another one's alerts. Keyed by a headset ID (`model::Model::id`).
pub struct DeviceAlerts {
    thresholds: Vec<u8>,
    alerters: HashMap<String, LowBatteryAlerter>,
}

impl DeviceAlerts {
    pub fn new(thresholds: &[u8]) -> Self {
        DeviceAlerts { thresholds: thresholds.to_vec(), alerters: HashMap::new() }
    }

    pub fn set_thresholds(&mut self, thresholds: &[u8]) {
        self.thresholds = thresholds.to_vec();
        for a in self.alerters.values_mut() {
            a.set_thresholds(thresholds);
        }
    }

    /// Feed a reading of headset `id`. No alerts while charging or from a stale reading.
    pub fn update(&mut self, id: &str, b: &Battery) -> Vec<Alert> {
        if b.is_charging() || b.stale {
            return vec![];
        }
        let parts: Vec<(Option<&'static str>, Option<u8>)> = match b.levels {
            Levels::Single(p) => vec![(None, Some(p))],
            Levels::Buds { left, right } => vec![(Some("left bud"), left), (Some("right bud"), right)],
        };
        let mut out = vec![];
        for (part, level) in parts {
            let Some(percent) = level else { continue }; // in the case: keep its state
            let key = format!("{id}/{}", part.unwrap_or(""));
            let thresholds = &self.thresholds;
            let a = self.alerters.entry(key).or_insert_with(|| LowBatteryAlerter::new(thresholds));
            if let Some(t) = a.update(percent) {
                out.push(Alert { percent, critical: a.is_critical(t), part });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buds::Buds;

    #[test]
    fn per_device_and_per_bud() {
        let mut d = DeviceAlerts::new(&[20, 10]);
        assert_eq!(d.update("q650", &Battery::hid(15, false)), vec![Alert { percent: 15, critical: false, part: None }]);
        assert_eq!(d.update("q650", &Battery::hid(15, true)), vec![]); // charging
        // another headset has its own state
        let mut buds = Buds::default();
        (buds.left, buds.right) = (Some(50), Some(9));
        let a = d.update("wb2", &Battery::buds(&buds).unwrap());
        assert_eq!(a, vec![Alert { percent: 9, critical: true, part: Some("right bud") }]);
        assert_eq!(a[0].text("JBL Wave Beam 2").0, "JBL Wave Beam 2: right bud battery low");
        assert_eq!(d.update("wb2", &Battery::buds(&buds).unwrap()), vec![]); // once
        assert_eq!(d.update("q650", &Battery::hid(14, false)), vec![]); // 20 already fired
        assert_eq!(d.update("q650", &Battery::bluez(9)), vec![Alert { percent: 9, critical: true, part: None }]);
    }

    #[test]
    fn fires_once_and_rearms() {
        let mut a = LowBatteryAlerter::new(&[20, 10]);
        assert_eq!(a.update(50), None);
        assert_eq!(a.update(20), Some(20));
        assert_eq!(a.update(19), None);
        assert_eq!(a.update(9), Some(10));
        assert!(a.is_critical(10));
        assert_eq!(a.update(22), None); // not past 20 + 5 yet
        assert_eq!(a.update(26), None);
        assert_eq!(a.update(20), Some(20));
    }
    #[test]
    fn jump_reports_lowest() {
        assert_eq!(LowBatteryAlerter::new(&[20, 10]).update(5), Some(10));
    }
}
