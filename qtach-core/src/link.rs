//! How the headset is connected to this PC: 2.4 GHz dongle, USB-C cable or Bluetooth, and which
//! headset it is when qtach has no control session with it (other models, Bluetooth).
//!
//! USB comes from sysfs. Bluetooth comes from BlueZ (`busctl`, one call), which also gives the
//! battery level the headset reports over HFP, so it takes a few ms: don't call it on a UI thread.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::model::{self, Caps, Control, Model};

pub use crate::model::{NOTE_NEEDS_WIRED, NOTE_UNSUPPORTED};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Dongle,
    Usb,
    Bluetooth,
}

impl Link {
    pub fn label(self) -> &'static str {
        match self {
            Link::Dongle => "2.4 GHz · DONGLE",
            Link::Usb => "USB · CABLE",
            Link::Bluetooth => "BLUETOOTH",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkInfo {
    pub link: Link,
    pub model: &'static Model,
    /// Battery from BlueZ, only for Bluetooth (the HID session reports it for the dongle/cable).
    pub bt_battery: Option<u8>,
    /// Name from BlueZ or the USB strings, when there's no HID session to ask the headset itself.
    pub name: Option<String>,
    /// Earbuds that push per-bud battery: (Bluetooth address, RFCOMM channel).
    pub buds: Option<(String, u8)>,
}

impl LinkInfo {
    /// What the headset offers over this link.
    pub fn caps(&self) -> Caps {
        self.model.caps(self.link)
    }
    /// Why there are no (or not yet) controls, for the UI ("" when the HID session is up).
    pub fn note(&self) -> &'static str {
        self.model.note(self.link)
    }
    /// Whose Game/Chat/Mic nodes the LEVELS sliders drive (`audio::set_active`); None = none.
    pub fn audio(&self) -> Option<&'static str> {
        self.model.audio
    }
}

/// `hid_connected`: the control session (dongle or 650 cable) has a headset answering.
/// - With a session: the USB-C cable wins over the dongle, because with the cable in the headset
///   plays over USB even though the dongle keeps answering.
/// - Without one: any other recognised USB headset, else Bluetooth.
pub fn detect(hid_connected: bool) -> Option<LinkInfo> {
    let usb = usb_headsets();
    if hid_connected {
        let controls = |m: &Model| m.usb_control == Control::Hid650;
        let link = if usb.iter().any(|(_, m)| controls(m)) { Link::Usb } else { Link::Dongle };
        // the session is always the 650
        return Some(LinkInfo { link, model: &model::QUANTUM_650, bt_battery: None, name: None, buds: None });
    }
    // Without the session: any recognised USB headset is shown as connected, without controls.
    if let Some((name, model)) = usb.into_iter().next() {
        return Some(LinkInfo { link: Link::Usb, model, bt_battery: None, name: Some(name), buds: None });
    }
    bluetooth_headset().map(|bt| {
        let buds = match bt.model.bt_control {
            Control::BudsRfcomm(ch) => bt.address.map(|a| (a, ch)),
            _ => None,
        };
        LinkInfo { link: Link::Bluetooth, model: bt.model, bt_battery: bt.battery, name: Some(bt.name), buds }
    })
}

fn read_trim(p: &Path) -> String {
    fs::read_to_string(p).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// Recognised USB headsets on the bus: (name, model), in sysfs order.
fn usb_headsets() -> Vec<(String, &'static Model)> {
    let Ok(dir) = fs::read_dir("/sys/bus/usb/devices") else { return vec![] };
    let mut found: Vec<(String, (String, &'static Model))> = dir
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !read_trim(&p.join("idVendor")).eq_ignore_ascii_case("0ecb") {
                return None;
            }
            let pid = read_trim(&p.join("idProduct"));
            let model = model::by_usb_pid(&pid)?;
            let name = usb_name(&read_trim(&p.join("manufacturer")), &read_trim(&p.join("product")));
            Some((e.file_name().to_string_lossy().into_owned(), (name, model)))
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found.into_iter().map(|(_, v)| v).collect()
}

/// "JBL" + "Quantum 400" -> "JBL Quantum 400"; "Harman International Inc." + "JBL Quantum 650
/// Wireless" -> the product alone (it already carries the brand).
fn usb_name(manufacturer: &str, product: &str) -> String {
    let first = |s: &str| s.split_whitespace().next().unwrap_or("").to_lowercase();
    if manufacturer.is_empty() || product.to_lowercase().starts_with(&first(manufacturer)) || product.starts_with("JBL") {
        product.to_string()
    } else {
        format!("{manufacturer} {product}")
    }
}

/// Some((name, battery)) when BlueZ has a supported headset connected. None when not connected or
/// BlueZ is absent.
#[derive(Debug, PartialEq)]
struct BtHeadset {
    name: String,
    model: &'static Model,
    battery: Option<u8>,
    address: Option<String>,
}

fn bluetooth_headset() -> Option<BtHeadset> {
    if !Path::new("/sys/class/bluetooth").exists() {
        return None;
    }
    let out = Command::new("busctl")
        .args(["--system", "--json=short", "--timeout=2", "call", "org.bluez", "/",
               "org.freedesktop.DBus.ObjectManager", "GetManagedObjects"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_bluez(&out.stdout)
}

fn parse_bluez(json: &[u8]) -> Option<BtHeadset> {
    let v: serde_json::Value = serde_json::from_slice(json).ok()?;
    for ifaces in v.get("data")?.get(0)?.as_object()?.values() {
        let Some(dev) = ifaces.get("org.bluez.Device1") else { continue };
        let name = dev.pointer("/Name/data").and_then(|n| n.as_str()).unwrap_or("");
        let connected = dev.pointer("/Connected/data").and_then(|c| c.as_bool()).unwrap_or(false);
        let Some(model) = model::by_bt_name(name) else { continue };
        if connected {
            let battery = ifaces
                .pointer("/org.bluez.Battery1/Percentage/data")
                .and_then(|p| p.as_u64())
                .map(|p| p.min(100) as u8);
            let address = dev.pointer("/Address/data").and_then(|a| a.as_str()).map(str::to_string);
            return Some(BtHeadset {
                name: name.to_string(),
                model,
                battery,
                address,
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{parse_bluez, usb_name, BtHeadset};
    use crate::model;

    #[test]
    fn usb_names() {
        assert_eq!(usb_name("JBL", "Quantum 400"), "JBL Quantum 400");
        assert_eq!(usb_name("Harman International Inc.", "JBL Quantum 650 Wireless"), "JBL Quantum 650 Wireless");
        assert_eq!(usb_name("", "Quantum 400"), "Quantum 400");
    }

    #[test]
    fn bluez_connected_with_battery() {
        let j = br#"{"type":"a{oa{sa{sv}}}","data":[{"/org/bluez/hci0":{"org.bluez.Adapter1":{}},
            "/org/bluez/hci0/dev_00_11_22_33_44_66":{
              "org.bluez.Device1":{"Name":{"type":"s","data":"JBL Quantum 650"},"Connected":{"type":"b","data":true}},
              "org.bluez.Battery1":{"Percentage":{"type":"y","data":61}}}}]}"#;
        assert_eq!(
            parse_bluez(j),
            Some(BtHeadset {
                name: "JBL Quantum 650".into(),
                model: &model::QUANTUM_650,
                battery: Some(61),
                address: None,
            })
        );
    }
    #[test]
    fn bluez_earbuds_are_bluetooth_only() {
        let j = br#"{"type":"a{oa{sa{sv}}}","data":[{"/org/bluez/hci0/dev_00":{
              "org.bluez.Device1":{"Name":{"type":"s","data":"JBL Wave Beam 2"},"Connected":{"type":"b","data":true},
                                   "Address":{"type":"s","data":"00:11:22:33:44:55"}},
              "org.bluez.Battery1":{"Percentage":{"type":"y","data":100}}}}]}"#;
        assert_eq!(
            parse_bluez(j),
            Some(BtHeadset {
                name: "JBL Wave Beam 2".into(),
                model: &model::WAVE_BEAM_2,
                battery: Some(100),
                address: Some("00:11:22:33:44:55".into()),
            })
        );
    }
    #[test]
    fn bluez_paired_but_disconnected() {
        let j = br#"{"type":"a{oa{sa{sv}}}","data":[{"/org/bluez/hci0/dev_1":{
              "org.bluez.Device1":{"Name":{"type":"s","data":"JBL Quantum 650"},"Connected":{"type":"b","data":false}}}}]}"#;
        assert_eq!(parse_bluez(j), None);
    }
}
