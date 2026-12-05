//! How the headset is connected to this PC: 2.4 GHz dongle, USB-C cable or Bluetooth, and which
//! headset it is when qtach has no control session with it (other models, Bluetooth).
//!
//! USB comes from sysfs. Bluetooth comes from BlueZ (`busctl`, one call), which also gives the
//! battery level the headset reports over HFP, so it takes a few ms: don't call it on a UI thread.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

/// Known Bluetooth headsets, matched by name (substring). `wired_controls`: the model can be
/// controlled over the dongle or its cable, just not over Bluetooth.
/// `buds_channel`: RFCOMM channel where the buds push per-bud battery (see `buds.rs`).
struct BtModel {
    name: &'static str,
    wired_controls: bool,
    buds_channel: Option<u8>,
}
const BT_HEADSETS: &[BtModel] = &[
    BtModel { name: "JBL Quantum 650", wired_controls: true, buds_channel: None },
    // Earbuds: Bluetooth only. Control channel RFCOMM 3, see docs/WAVE-BEAM-2.md.
    BtModel { name: "JBL Wave Beam 2", wired_controls: false, buds_channel: Some(3) },
];

pub const NOTE_NEEDS_WIRED: &str = "CONTROLS NEED THE DONGLE OR USB CABLE";
pub const NOTE_UNSUPPORTED: &str = "CONTROLS NOT SUPPORTED FOR THIS HEADSET YET";

/// USB headsets qtach recognises (vendor 0ecb). `controls`: speaks the Quantum 650 protocol, so
/// the HID session can read battery, EQ, sidetone... The others are only shown as connected.
/// `audio`: PipeWire card-name prefix of its Game/Chat/Mic nodes (`audio::PREFIX`, `audio::PREFIX_Q400`).
struct UsbModel {
    pid: &'static str,
    controls: bool,
    audio: &'static str,
}
const USB_HEADSETS: &[UsbModel] = &[
    // Quantum 650 Wireless over its USB-C cable
    UsbModel { pid: "2126", controls: true, audio: crate::audio::PREFIX },
    // Quantum 400 (wired; different protocol, not decoded yet)
    UsbModel { pid: "2039", controls: false, audio: crate::audio::PREFIX_Q400 },
];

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
    /// Battery from BlueZ, only for Bluetooth (the HID session reports it for the dongle/cable).
    pub bt_battery: Option<u8>,
    /// Name from BlueZ or the USB strings, when there's no HID session to ask the headset itself.
    pub name: Option<String>,
    /// Why there are no controls, for the UI ("" when the HID session is up).
    pub note: &'static str,
    /// Earbuds that push per-bud battery: (Bluetooth address, RFCOMM channel).
    pub buds: Option<(String, u8)>,
    /// Whose Game/Chat/Mic nodes the LEVELS sliders drive (`audio::set_active`); None = none.
    pub audio: Option<&'static str>,
}

/// `hid_connected`: the control session (dongle or 650 cable) has a headset answering.
/// - With a session: the USB-C cable wins over the dongle, because with the cable in the headset
///   plays over USB even though the dongle keeps answering.
/// - Without one: any other recognised USB headset, else Bluetooth.
pub fn detect(hid_connected: bool) -> Option<LinkInfo> {
    let usb = usb_headsets();
    if hid_connected {
        let link = if usb.iter().any(|(_, controls, _)| *controls) { Link::Usb } else { Link::Dongle };
        let audio = Some(crate::audio::PREFIX); // the session is always the 650
        return Some(LinkInfo { link, bt_battery: None, name: None, note: "", buds: None, audio });
    }
    if let Some((name, _, audio)) = usb.into_iter().next() {
        let note = NOTE_UNSUPPORTED;
        return Some(LinkInfo { link: Link::Usb, bt_battery: None, name: Some(name), note, buds: None, audio: Some(audio) });
    }
    bluetooth_headset().map(|bt| LinkInfo {
        link: Link::Bluetooth,
        bt_battery: bt.battery,
        name: Some(bt.name),
        note: if bt.wired_controls { NOTE_NEEDS_WIRED } else { NOTE_UNSUPPORTED },
        buds: bt.address.zip(bt.buds_channel),
        audio: None,
    })
}

fn read_trim(p: &Path) -> String {
    fs::read_to_string(p).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// Recognised USB headsets on the bus: (name, controls, audio prefix), in sysfs order.
fn usb_headsets() -> Vec<(String, bool, &'static str)> {
    let Ok(dir) = fs::read_dir("/sys/bus/usb/devices") else { return vec![] };
    let mut found: Vec<(String, (String, bool, &'static str))> = dir
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !read_trim(&p.join("idVendor")).eq_ignore_ascii_case("0ecb") {
                return None;
            }
            let pid = read_trim(&p.join("idProduct"));
            let model = USB_HEADSETS.iter().find(|m| m.pid.eq_ignore_ascii_case(&pid))?;
            let name = usb_name(&read_trim(&p.join("manufacturer")), &read_trim(&p.join("product")));
            Some((e.file_name().to_string_lossy().into_owned(), (name, model.controls, model.audio)))
        })
        .collect();
    found.sort();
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
    battery: Option<u8>,
    wired_controls: bool,
    address: Option<String>,
    buds_channel: Option<u8>,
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
        let Some(model) = BT_HEADSETS.iter().find(|m| name.contains(m.name)) else { continue };
        if connected {
            let battery = ifaces
                .pointer("/org.bluez.Battery1/Percentage/data")
                .and_then(|p| p.as_u64())
                .map(|p| p.min(100) as u8);
            let address = dev.pointer("/Address/data").and_then(|a| a.as_str()).map(str::to_string);
            return Some(BtHeadset {
                name: name.to_string(),
                battery,
                wired_controls: model.wired_controls,
                address,
                buds_channel: model.buds_channel,
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{parse_bluez, usb_name, BtHeadset};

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
                battery: Some(61),
                wired_controls: true,
                address: None,
                buds_channel: None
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
                battery: Some(100),
                wired_controls: false,
                address: Some("00:11:22:33:44:55".into()),
                buds_channel: Some(3)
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
