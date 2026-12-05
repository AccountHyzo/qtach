//! Supported JBL models and what qtach can do with each, per connection.
//!
//! One table for USB and Bluetooth matching, so front ends ask "does this headset have EQ / per-bud
//! battery / sidetone?" instead of guessing from which fields happen to be filled in.

use crate::link::Link;

/// How qtach controls a model, when it can.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// Quantum 650 protocol over HID (dongle or USB-C cable): `device::Headset`.
    Hid650,
    /// Earbuds' vendor RFCOMM channel (`buds::BudsWatcher`), on this channel.
    BudsRfcomm(u8),
    /// Detected only.
    None,
}

/// What a connected headset offers right now (depends on the model and how it's connected).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Caps {
    /// One battery level (HID or BlueZ).
    pub battery: bool,
    /// Left and right bud levels.
    pub battery_lr: bool,
    /// The level carries a charging flag.
    pub charging: bool,
    /// Built-in EQ presets can be picked.
    pub eq_presets: bool,
    /// Band gains can be set freely (and saved curves applied).
    pub eq_custom: bool,
    pub sidetone: bool,
    pub anc: bool,
    pub game_chat: bool,
    /// Mic boom present / muted.
    pub mic: bool,
}

impl Caps {
    pub const NONE: Caps = Caps {
        battery: false,
        battery_lr: false,
        charging: false,
        eq_presets: false,
        eq_custom: false,
        sidetone: false,
        anc: false,
        game_chat: false,
        mic: false,
    };
    /// Any EQ at all (presets or custom).
    pub fn eq(&self) -> bool {
        self.eq_presets || self.eq_custom
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Model {
    pub id: &'static str,
    pub name: &'static str,
    /// USB product IDs (vendor 0ecb) of the headset itself; the 650's dongle is found by `hidraw`.
    pub usb_pids: &'static [&'static str],
    /// Matched as a substring of the BlueZ name.
    pub bt_name: Option<&'static str>,
    /// Control over USB (dongle or cable).
    pub usb_control: Control,
    /// Control over Bluetooth.
    pub bt_control: Control,
    /// PipeWire card-name prefix of its Game/Chat/Mic nodes (`audio::PREFIX`...).
    pub audio: Option<&'static str>,
}

pub const QUANTUM_650: Model = Model {
    id: "quantum-650",
    name: "JBL Quantum 650 Wireless",
    usb_pids: &["2126"], // over its USB-C cable
    bt_name: Some("JBL Quantum 650"),
    usb_control: Control::Hid650,
    bt_control: Control::None,
    audio: Some(crate::audio::PREFIX),
};

pub const QUANTUM_400: Model = Model {
    id: "quantum-400",
    name: "JBL Quantum 400",
    usb_pids: &["2039"], // wired; different protocol, not decoded yet
    bt_name: None,
    usb_control: Control::None,
    bt_control: Control::None,
    audio: Some(crate::audio::PREFIX_Q400),
};

pub const WAVE_BEAM_2: Model = Model {
    id: "wave-beam-2",
    name: "JBL Wave Beam 2",
    usb_pids: &[], // the case's USB-C is charge-only
    bt_name: Some("JBL Wave Beam 2"),
    usb_control: Control::None,
    bt_control: Control::BudsRfcomm(3), // docs/WAVE-BEAM-2.md
    audio: None,
};

pub const MODELS: &[&Model] = &[&QUANTUM_650, &QUANTUM_400, &WAVE_BEAM_2];

pub const NOTE_NEEDS_WIRED: &str = "CONTROLS NEED THE DONGLE OR USB CABLE";
pub const NOTE_UNSUPPORTED: &str = "CONTROLS NOT SUPPORTED FOR THIS HEADSET YET";
/// Earbuds whose control channel isn't open (yet): shown until it is.
pub const NOTE_CHANNEL: &str = "WAITING FOR THE BUDS' CONTROL CHANNEL";

pub fn by_usb_pid(pid: &str) -> Option<&'static Model> {
    MODELS.iter().copied().find(|m| m.usb_pids.iter().any(|p| p.eq_ignore_ascii_case(pid)))
}

pub fn by_bt_name(name: &str) -> Option<&'static Model> {
    MODELS.iter().copied().find(|m| m.bt_name.is_some_and(|n| name.contains(n)))
}

impl Model {
    pub fn control(&self, link: Link) -> Control {
        match link {
            Link::Dongle | Link::Usb => self.usb_control,
            Link::Bluetooth => self.bt_control,
        }
    }

    /// What this model offers over `link`. Bluetooth headsets always have BlueZ's battery level.
    pub fn caps(&self, link: Link) -> Caps {
        let bluez = Caps { battery: link == Link::Bluetooth, ..Caps::NONE };
        match self.control(link) {
            Control::Hid650 => Caps {
                battery: true,
                battery_lr: false,
                charging: true,
                eq_presets: true,
                eq_custom: true,
                sidetone: true,
                anc: false,
                game_chat: true,
                mic: true,
            },
            Control::BudsRfcomm(_) => Caps { battery: true, battery_lr: true, eq_presets: true, anc: true, ..Caps::NONE },
            Control::None => bluez,
        }
    }

    /// The EQ qtach can drive over `link`, in the universal shape (`eq::EqSpec`).
    pub fn eq_spec(&self, link: Link) -> Option<&'static crate::eq::EqSpec> {
        match self.control(link) {
            Control::Hid650 => Some(&crate::eq::SPEC_650),
            Control::BudsRfcomm(_) => Some(&crate::buds::EQ_SPEC),
            Control::None => None,
        }
    }

    /// Why there are no controls over `link`, for the UI; "" when the HID session has them.
    pub fn note(&self, link: Link) -> &'static str {
        match self.control(link) {
            Control::None if self.usb_control != Control::None => NOTE_NEEDS_WIRED,
            Control::None => NOTE_UNSUPPORTED,
            Control::BudsRfcomm(_) => NOTE_CHANNEL,
            Control::Hid650 => "",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching() {
        assert_eq!(by_usb_pid("2126"), Some(&QUANTUM_650));
        assert_eq!(by_usb_pid("2039"), Some(&QUANTUM_400));
        assert_eq!(by_usb_pid("2125"), None); // the dongle isn't a headset
        assert_eq!(by_bt_name("JBL Wave Beam 2"), Some(&WAVE_BEAM_2));
        assert_eq!(by_bt_name("JBL Quantum 650"), Some(&QUANTUM_650));
        assert_eq!(by_bt_name("Other"), None);
    }

    #[test]
    fn caps_follow_the_link() {
        let usb = QUANTUM_650.caps(Link::Dongle);
        assert!(usb.eq_custom && usb.sidetone && usb.charging && !usb.battery_lr);
        let bt = QUANTUM_650.caps(Link::Bluetooth);
        assert_eq!(bt, Caps { battery: true, ..Caps::NONE });
        assert_eq!(QUANTUM_650.note(Link::Bluetooth), NOTE_NEEDS_WIRED);
        assert_eq!(QUANTUM_650.note(Link::Usb), "");

        let buds = WAVE_BEAM_2.caps(Link::Bluetooth);
        assert!(buds.battery_lr && buds.anc && buds.eq_presets && !buds.eq_custom && !buds.charging);
        assert_eq!(WAVE_BEAM_2.note(Link::Bluetooth), NOTE_CHANNEL);

        assert_eq!(QUANTUM_400.caps(Link::Usb), Caps::NONE);

        // the EQ caps agree with the spec
        for m in MODELS {
            for link in [Link::Dongle, Link::Usb, Link::Bluetooth] {
                let (caps, spec) = (m.caps(link), m.eq_spec(link));
                assert_eq!(caps.eq(), spec.is_some(), "{} {link:?}", m.id);
                assert_eq!(caps.eq_custom, spec.is_some_and(|s| s.custom), "{} {link:?}", m.id);
            }
        }
        assert_eq!(QUANTUM_400.note(Link::Usb), NOTE_UNSUPPORTED);
    }
}
