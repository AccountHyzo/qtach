//! Low-battery alert logic (no GUI).

use std::collections::BTreeSet;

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

#[cfg(test)]
mod tests {
    use super::*;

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
