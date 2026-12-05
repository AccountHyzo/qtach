//! The dongle's PipeWire nodes (Game, Chat, Mic), and Bluetooth headsets' outputs: volume and
//! mute through pactl.
//!
//! Needs the dual USB layout (usbcore.quirks=0ecb:2125:a) and the Pro Audio profile, where
//! pro-output-0 = Game, pro-output-1 = Chat and pro-input-0 = Mic (docs/PROTOCOL.md).

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use log::warn;
use serde_json::Value;

pub const PREFIX: &str = "usb-Harman_International_Inc._JBL_Quantum_650_Wireless";
/// Headsets with Game/Chat/Mic outputs in the Pro Audio layout (packaging/51-jbl-quantum.conf).
/// The Quantum 400 has the same layout: if1 Game, if4 Chat, if3 Mic (checked 2026-12-03).
pub const PREFIX_Q400: &str = "usb-JBL_Quantum_400";

/// The connected headset's prefix: with the 650's dongle and a Quantum 400 both plugged in, both
/// have a `pro-output-0`, and only the one in use should get the sliders.
static ACTIVE: Mutex<&str> = Mutex::new(PREFIX);

/// Point `list_nodes` at another headset. True when it changed.
pub fn set_active(prefix: &'static str) -> bool {
    let mut a = ACTIVE.lock().unwrap();
    std::mem::replace(&mut *a, prefix) != prefix
}
/// role -> (pactl kind, node-name suffix)
pub const ROLES: [(&str, &str, &str); 3] =
    [("game", "sink", "pro-output-0"), ("chat", "sink", "pro-output-1"), ("mic", "source", "pro-input-0")];

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub role: String,
    /// "sink" or "source"
    pub kind: String,
    pub name: String,
    pub description: String,
    /// percent, averaged over channels
    pub volume: u32,
    pub mute: bool,
}

fn percent(node: &Value) -> u32 {
    let vals: Vec<u32> = node["volume"]
        .as_object()
        .map(|o| {
            o.values()
                .filter_map(|ch| ch["value_percent"].as_str()?.trim_end_matches('%').trim().parse().ok())
                .collect()
        })
        .unwrap_or_default();
    if vals.is_empty() {
        0
    } else {
        ((vals.iter().sum::<u32>() as f64) / vals.len() as f64).round() as u32
    }
}

/// Role of a Bluetooth headset's output: "bt-" + its address ("bt-00:11:22:33:44:55").
pub fn bluetooth_role(address: &str) -> String {
    format!("bt-{}", address.to_uppercase())
}

/// Pick the JBL nodes out of `pactl -f json list sinks/sources`, plus every Bluetooth output
/// (`bluez_output.00_11_22_33_44_55.1`) under `bluetooth_role(address)`.
pub fn parse_nodes(sinks: &Value, sources: &Value, prefix: &str) -> HashMap<String, Node> {
    let mut found = HashMap::new();
    for (kind, items) in [("sink", sinks), ("source", sources)] {
        for item in items.as_array().into_iter().flatten() {
            let name = item["name"].as_str().unwrap_or_default();
            if name.ends_with(".monitor") {
                continue;
            }
            let node = |role: String| Node {
                role: role.clone(),
                kind: kind.into(),
                name: name.into(),
                description: item["description"].as_str().unwrap_or(name).into(),
                volume: percent(item),
                mute: item["mute"].as_bool().unwrap_or(false),
            };
            if kind == "sink" {
                if let Some(addr) = name.strip_prefix("bluez_output.").and_then(|r| r.split('.').next()) {
                    let role = bluetooth_role(&addr.replace('_', ":"));
                    found.insert(role.clone(), node(role));
                    continue;
                }
            }
            if !name.contains(prefix) {
                continue;
            }
            for (role, rkind, suffix) in ROLES {
                if rkind == kind && name.ends_with(suffix) {
                    found.insert(role.to_string(), node(role.to_string()));
                }
            }
        }
    }
    found
}

fn pactl(args: &[&str]) -> Result<String, String> {
    let out = Command::new("pactl").args(args).output().map_err(|e| format!("pactl: {e}"))?;
    if !out.status.success() {
        return Err(format!("pactl {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn list_nodes() -> HashMap<String, Node> {
    let get = |what| pactl(&["-f", "json", "list", what]).and_then(|s| serde_json::from_str::<Value>(&s).map_err(|e| e.to_string()));
    match (get("sinks"), get("sources")) {
        (Ok(sinks), Ok(sources)) => parse_nodes(&sinks, &sources, *ACTIVE.lock().unwrap()),
        (Err(e), _) | (_, Err(e)) => {
            warn!("{e}");
            HashMap::new()
        }
    }
}

/// Turn a JBL card (by USB product id, "2125") on (Pro Audio) or off, so its Game/Chat/Mic nodes
/// disappear while there's nothing behind them, like the dongle with the headset off. No-op if
/// the card isn't there or already has that profile.
pub fn set_card_enabled(product_id: &str, on: bool) -> Result<(), String> {
    let cards: Value = serde_json::from_str(&pactl(&["-f", "json", "list", "cards"])?).map_err(|e| e.to_string())?;
    let want = if on { "pro-audio" } else { "off" };
    for c in cards.as_array().into_iter().flatten() {
        let p = &c["properties"];
        let ours = p["device.vendor.id"].as_str() == Some("0x0ecb")
            && p["device.product.id"].as_str().is_some_and(|id| id.trim_start_matches("0x").eq_ignore_ascii_case(product_id));
        if ours && c["active_profile"].as_str() != Some(want) {
            let name = c["name"].as_str().unwrap_or_default();
            pactl(&["set-card-profile", name, want])?;
        }
    }
    Ok(())
}

pub fn set_volume(node: &Node, percent: u32) -> Result<(), String> {
    pactl(&[&format!("set-{}-volume", node.kind), &node.name, &format!("{}%", percent.min(150))]).map(|_| ())
}

pub fn set_mute(node: &Node, mute: bool) -> Result<(), String> {
    pactl(&[&format!("set-{}-mute", node.kind), &node.name, if mute { "1" } else { "0" }]).map(|_| ())
}

/// Runs `pactl subscribe` and calls `on_change(nodes)` (on its own thread) after any sink, source
/// or card change, coalesced to one refresh per 100 ms burst. Stops when dropped.
pub struct Watcher {
    child: Option<Child>,
    dirty: Arc<(Mutex<Option<bool>>, Condvar)>, // Some(true) = dirty, None = stop
}

impl Watcher {
    pub fn start(on_change: impl Fn(HashMap<String, Node>) + Send + 'static) -> Watcher {
        let dirty: Arc<(Mutex<Option<bool>>, Condvar)> = Arc::new((Mutex::new(Some(true)), Condvar::new()));
        let child = Command::new("pactl").arg("subscribe").stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
        let mut child = match child {
            Ok(c) => Some(c),
            Err(e) => {
                warn!("pactl subscribe: {e}");
                None
            }
        };
        if let Some(stdout) = child.as_mut().and_then(|c| c.stdout.take()) {
            let d = dirty.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if ["sink", "source", "card", "server"].iter().any(|k| line.contains(k)) {
                        let mut g = d.0.lock().unwrap();
                        if g.is_none() {
                            return;
                        }
                        *g = Some(true);
                        d.1.notify_all();
                    }
                }
            });
        }
        let d = dirty.clone();
        std::thread::spawn(move || loop {
            {
                let g = d.0.lock().unwrap();
                let g = d.1.wait_while(g, |s| *s == Some(false)).unwrap();
                if g.is_none() {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
            {
                let mut g = d.0.lock().unwrap();
                if g.is_none() {
                    return;
                }
                *g = Some(false);
            }
            on_change(list_nodes());
        });
        Watcher { child, dirty }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        *self.dirty.0.lock().unwrap() = None;
        self.dirty.1.notify_all();
        if let Some(c) = self.child.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_active_headsets_nodes() {
        let sinks = serde_json::json!([
            {"name": format!("alsa_output.{PREFIX}_X-00.pro-output-0"), "mute": false, "volume": {}},
            {"name": format!("alsa_output.{PREFIX_Q400}-00.pro-output-0"), "mute": false, "volume": {}},
            {"name": format!("alsa_output.{PREFIX_Q400}-00.pro-output-1"), "mute": false, "volume": {}}
        ]);
        let n = parse_nodes(&sinks, &serde_json::json!([]), PREFIX_Q400);
        assert_eq!(n.len(), 2);
        assert!(n["game"].name.contains(PREFIX_Q400) && n["chat"].name.contains(PREFIX_Q400));
    }

    #[test]
    fn picks_bluetooth_output() {
        let sinks = serde_json::json!([
            {"name": "bluez_output.00_11_22_33_44_55.1", "description": "JBL Wave Beam 2", "mute": false,
             "volume": {"front-left": {"value_percent": "60%"}, "front-right": {"value_percent": "60%"}}},
            {"name": "bluez_output.00_11_22_33_44_55.1.monitor", "mute": false}
        ]);
        let n = parse_nodes(&sinks, &serde_json::json!([]), PREFIX);
        assert_eq!(n.len(), 1);
        assert_eq!(n[&bluetooth_role("00:11:22:33:44:55")].volume, 60);
    }

    #[test]
    fn picks_jbl_nodes() {
        let sinks = serde_json::json!([
            {"name": format!("alsa_output.{PREFIX}_X-00.pro-output-0"), "description": "JBL Game",
             "mute": false, "volume": {"aux0": {"value_percent": "100%"}, "aux1": {"value_percent": "50%"}}},
            {"name": format!("alsa_output.{PREFIX}_X-00.pro-output-0.monitor"), "mute": false},
            {"name": "alsa_output.other", "mute": false}
        ]);
        let sources = serde_json::json!([
            {"name": format!("alsa_input.{PREFIX}_X-00.pro-input-0"), "mute": true,
             "volume": {"aux0": {"value_percent": "88%"}}}
        ]);
        let n = parse_nodes(&sinks, &sources, PREFIX);
        assert_eq!(n.len(), 2);
        assert_eq!((n["game"].volume, n["game"].mute), (75, false));
        assert_eq!((n["mic"].kind.as_str(), n["mic"].volume, n["mic"].mute), ("source", 88, true));
    }
}
