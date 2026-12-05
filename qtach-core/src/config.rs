//! User settings: ~/.config/qtach/config.toml (same keys as the Python version, plus GUI ones),
//! saved EQ curves: ~/.config/qtach/eq.toml, autostart: ~/.config/autostart/qtach-tray.desktop.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use log::warn;
use serde::{Deserialize, Serialize};

use crate::eq;

pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Alerts {
    /// Notify at these levels; the lowest is critical.
    pub thresholds: Vec<u8>,
}
impl Default for Alerts {
    fn default() -> Self {
        Alerts { thresholds: vec![20, 10] }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceCfg {
    /// Seconds, 0 disables.
    pub keepalive_interval: f64,
    /// Seconds between battery polls.
    pub poll_interval: f64,
}
impl Default for DeviceCfg {
    fn default() -> Self {
        DeviceCfg { keepalive_interval: 1.0, poll_interval: 60.0 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mic {
    /// Tray: PipeWire mic mute follows the headset's mute button.
    pub sync_mute: bool,
}
impl Default for Mic {
    fn default() -> Self {
        Mic { sync_mute: true }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Startup {
    /// Start with only the tray icon.
    pub start_hidden: bool,
}
impl Default for Startup {
    fn default() -> Self {
        Startup { start_hidden: true }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Display {
    pub scanlines: bool,
    /// Tray icon shows the battery as a number ("100", or "R100 / L100" for earbuds).
    pub tray_battery_text: bool,
}
impl Default for Display {
    fn default() -> Self {
        Display { scanlines: true, tray_battery_text: false }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub alerts: Alerts,
    pub device: DeviceCfg,
    pub mic: Mic,
    pub startup: Startup,
    pub display: Display,
}

impl Config {
    pub fn path() -> PathBuf {
        config_dir().join("qtach").join("config.toml")
    }

    pub fn load() -> Config {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &Path) -> Config {
        match fs::read_to_string(path) {
            Ok(s) => toml::from_str(&s).unwrap_or_else(|e| {
                warn!("ignoring {}: {e}", path.display());
                Config::default()
            }),
            Err(_) => Config::default(),
        }
    }

    /// Rewrites the whole file (comments are not kept).
    pub fn save(&self) -> io::Result<()> {
        write_toml(&Self::path(), &toml::to_string(self).map_err(io::Error::other)?)
    }
}

fn write_toml(path: &Path, body: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, format!("# written by qtach\n{body}"))?;
    fs::rename(tmp, path)
}

// ---- saved EQ curves ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Curve {
    pub name: String,
    /// 31 Hz .. 16 kHz, whole dB
    pub gains: Vec<i32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Curves {
    #[serde(default, rename = "curve")]
    pub curves: Vec<Curve>,
}

impl Curves {
    pub fn path() -> PathBuf {
        config_dir().join("qtach").join("eq.toml")
    }

    pub fn load() -> Curves {
        let path = Self::path();
        let mut c: Curves = fs::read_to_string(&path)
            .ok()
            .and_then(|s| toml::from_str(&s).map_err(|e| warn!("ignoring {}: {e}", path.display())).ok())
            .unwrap_or_default();
        // keep only curves qtach would actually write
        c.curves.retain(|cv| eq::custom(&cv.gains, &cv.name).is_ok());
        c
    }

    pub fn save(&self) -> io::Result<()> {
        write_toml(&Self::path(), &toml::to_string(self).map_err(io::Error::other)?)
    }

    pub fn get(&self, name: &str) -> Option<&Curve> {
        self.curves.iter().find(|c| c.name.eq_ignore_ascii_case(name))
    }

    /// Insert or replace by name. The name must pass eq::validate_name.
    pub fn put(&mut self, name: &str, gains: &[i32]) -> Result<String, eq::EqError> {
        let name = eq::validate_name(name)?;
        if eq::preset(&name).is_some() {
            return Err(eq::EqError(format!("{name} is a built-in preset")));
        }
        eq::Eq::from_gains(gains, &name, eq::PRESET_CUSTOM)?;
        match self.curves.iter_mut().find(|c| c.name == name) {
            Some(c) => c.gains = gains.to_vec(),
            None => self.curves.push(Curve { name: name.clone(), gains: gains.to_vec() }),
        }
        Ok(name)
    }

    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.curves.len();
        self.curves.retain(|c| !c.name.eq_ignore_ascii_case(name));
        self.curves.len() != before
    }
}

// ---- autostart ---------------------------------------------------------------------------------

pub fn autostart_path() -> PathBuf {
    config_dir().join("autostart").join("qtach-tray.desktop")
}

pub fn autostart_enabled() -> bool {
    autostart_path().exists()
}

pub fn set_autostart(on: bool, exec: &Path) -> io::Result<()> {
    let path = autostart_path();
    if !on {
        return match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(
        &path,
        format!(
            "[Desktop Entry]\nType=Application\nName=qtach\nComment=JBL Quantum 650 battery and settings\n\
             Exec={}\nIcon=audio-headset\nX-GNOME-Autostart-enabled=true\n",
            exec.display()
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_python_config_keys() {
        let c: Config = toml::from_str(
            "[alerts]\nthresholds = [30, 15]\n[device]\nkeepalive_interval = 0\npoll_interval = 30\n[mic]\nsync_mute = false\n",
        )
        .unwrap();
        assert_eq!(c.alerts.thresholds, vec![30, 15]);
        assert_eq!((c.device.keepalive_interval, c.device.poll_interval), (0.0, 30.0));
        assert!(!c.mic.sync_mute && c.display.scanlines && c.startup.start_hidden);
    }

    #[test]
    fn curves_roundtrip_and_rules() {
        let mut c = Curves::default();
        assert_eq!(c.put("gaming", &[4, 3, 1, 0, 0, 0, 0, 2, 2, 0]).unwrap(), "GAMING");
        assert!(c.put("flat", &[1; 10]).is_err());
        assert!(c.put("WAY TOO LONG", &[1; 10]).is_err());
        let s = toml::to_string(&c).unwrap();
        let back: Curves = toml::from_str(&s).unwrap();
        assert_eq!(back.get("gaming").unwrap().gains[0], 4);
        assert!(c.remove("Gaming") && c.curves.is_empty());
    }
}
