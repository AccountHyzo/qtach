//! qtach-tray: tray icon (ksni, KDE StatusNotifierItem) + cyberpunk settings window (Slint).
//!
//! Threads: Slint owns the main thread. The headset session and pactl run on their own threads;
//! their events reach the window through `upgrade_in_event_loop` and the tray through its handle.
//! Anything that blocks (headset requests, pactl) is sent to a worker thread, never run on the UI.

mod icon;

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use log::{info, warn};
use qtach_core::alerts::DeviceAlerts;
use qtach_core::audio;
use qtach_core::battery::{self, Battery, Source};
use qtach_core::commands::{self, Sidetone};
use qtach_core::config::{self, Config, Curves};
use qtach_core::device::{self, Headset, Listener, State};
use qtach_core::eq;
use qtach_core::buds::{Anc, Buds, BudsControl, BudsWatcher, EqPreset};
use qtach_core::link::{self, Link, LinkInfo};
use qtach_core::model;
use qtach_core::micsync::MicMuteSync;
use qtach_core::protocol::{Frame, Op};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

slint::include_modules!();

const APP_NAME: &str = "qtach";

// ---- tray ------------------------------------------------------------------------------------

/// Tray state. Its menu is drawn by Plasma; only the icon is ours.
struct Tray {
    state: State,
    /// Whatever reports it: HID, earbuds or BlueZ (`battery::Sources::current`).
    battery: Option<Battery>,
    link: Option<LinkInfo>,
    /// Reported by the headset (HID) or BlueZ; None while nothing is connected.
    name: Option<String>,
    wheel: Option<u8>,
    warn: u8,
    crit: u8,
    /// Settings > Display: battery as a number instead of the battery picture.
    text: bool,
    ui: mpsc::Sender<UiCmd>,
}

enum UiCmd {
    Toggle,
    Show,
    Quit,
}

impl Tray {
    /// A headset without the HID session (Bluetooth, or a USB model qtach can't control yet).
    fn passive(&self) -> Option<LinkInfo> {
        self.link.clone().filter(|_| self.state != State::Connected)
    }

    fn name(&self) -> &str {
        self.name.as_deref().unwrap_or(APP_NAME)
    }

    fn status(&self) -> String {
        if let Some(p) = self.passive() {
            let via = match p.link {
                Link::Bluetooth => "Bluetooth",
                Link::Usb => "USB",
                Link::Dongle => "dongle",
            };
            return match self.battery {
                Some(b) if b.per_bud().is_some() => format!("{via}, {}", b.describe()),
                Some(b) => format!("{via}, battery {}", b.describe()),
                None => format!("{via}, no controls"),
            };
        }
        match (self.state, self.battery) {
            (State::NoDongle, _) => "no connection".into(),
            (State::HeadsetOff, _) => "no connection (headset off)".into(),
            (State::Connected, Some(b)) => format!("battery {}", b.describe()),
            (State::Connected, None) => "connected".into(),
        }
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "qtach-tray".into()
    }
    fn title(&self) -> String {
        format!("{}: {}", self.name(), self.status())
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let p = self.battery.and_then(|b| b.lowest());
        // No headset (no dongle, or the headset is off), or a wired one that reports no
        // battery: the app icon. A connected headset whose level isn't known yet keeps the X.
        let no_headset = self.passive().is_none() && self.state != State::Connected;
        let wired = self.passive().is_some_and(|l| l.link == Link::Usb);
        if p.is_none() && (no_headset || wired) {
            return vec![icon::app()];
        }
        if self.text && p.is_some() {
            let per_bud = self.battery.and_then(|b| b.per_bud());
            return vec![icon::battery_text(p, per_bud, self.warn, self.crit)];
        }
        vec![icon::battery(p, self.warn, self.crit)]
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: self.name().into(), description: self.status(), ..Default::default() }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.ui.send(UiCmd::Toggle);
        slint::invoke_from_event_loop(drain_ui_commands).ok();
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let mut items: Vec<ksni::MenuItem<Self>> = vec![
            StandardItem {
                label: "Open…".into(),
                icon_name: "qtach".into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.ui.send(UiCmd::Show);
                    slint::invoke_from_event_loop(drain_ui_commands).ok();
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem { label: format!("{}: {}", self.name(), self.status()), enabled: false, ..Default::default() }.into(),
        ];
        if let (State::Connected, Some(w)) = (self.state, self.wheel) {
            items.push(
                StandardItem {
                    label: format!("{}   {}", wheel_slider(w), commands::describe_game_chat(w)),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );
        }
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Quit".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.ui.send(UiCmd::Quit);
                    slint::invoke_from_event_loop(drain_ui_commands).ok();
                }),
                ..Default::default()
            }
            .into(),
        );
        items
    }
}

fn wheel_slider(pos: u8) -> String {
    let width = 11usize;
    let i = (pos as f32 / 100.0 * (width - 1) as f32).round() as usize;
    format!("Game {}●{} Chat", "━".repeat(i), "━".repeat(width - 1 - i))
}

// The window lives on the UI thread; the tray thread asks for changes through this queue.
thread_local! {
    static UI: std::cell::RefCell<Option<(slint::Weak<AppWindow>, mpsc::Receiver<UiCmd>)>> =
        const { std::cell::RefCell::new(None) };
}

fn set_visible(w: &AppWindow, visible: bool) {
    w.set_animate(visible);
    if visible {
        w.show().ok();
    } else {
        w.hide().ok();
    }
}

fn drain_ui_commands() {
    UI.with(|ui| {
        let ui = ui.borrow();
        let Some((weak, rx)) = ui.as_ref() else { return };
        while let Ok(cmd) = rx.try_recv() {
            let Some(w) = weak.upgrade() else { return };
            match cmd {
                UiCmd::Show => set_visible(&w, true),
                UiCmd::Toggle => set_visible(&w, !w.window().is_visible()),
                UiCmd::Quit => {
                    w.hide().ok();
                    slint::quit_event_loop().ok();
                }
            }
        }
    });
}

// ---- headset -> window ------------------------------------------------------------------------

struct Bridge {
    win: slint::Weak<AppWindow>,
    tray: Mutex<Option<ksni::blocking::Handle<Tray>>>,
    alerts: Mutex<DeviceAlerts>,
    /// Battery levels as last reported by each source; `battery_changed` shows the best one.
    batteries: Mutex<battery::Sources>,
    /// The model the link watcher sees (for alerts from BlueZ and the buds).
    model: Mutex<Option<&'static model::Model>>,
    /// Which model the EQ page's curve came from (`Model::id`), so a link change to another
    /// model clears it instead of showing the last one's curve under the new labels.
    eq_from: Mutex<Option<&'static str>>,
    on_connect: Box<dyn Fn() + Send + Sync>,
    /// Wakes the link thread so the LINK row follows a state change right away.
    link_kick: Mutex<mpsc::Sender<()>>,
    /// Headset name as last reported (HID while the session is up, else BlueZ).
    name: Mutex<Option<String>>,
    /// Earbuds' control channel (ANC), while a BudsWatcher runs.
    buds: Mutex<Option<BudsControl>>,
}

impl Bridge {
    fn tray(&self, f: impl FnOnce(&mut Tray) + Send) {
        if let Some(h) = self.tray.lock().unwrap().as_ref() {
            h.update(f);
        }
    }
    fn ui(&self, f: impl FnOnce(AppWindow) + Send + 'static) {
        let _ = self.win.upgrade_in_event_loop(f);
    }
}

fn notify(summary: &str, body: &str, critical: bool) {
    let urgency = if critical { "critical" } else { "normal" };
    let r = std::process::Command::new("notify-send")
        .args(["-a", "qtach", "-i", "battery-low", "-u", urgency, summary, body])
        .spawn();
    if let Err(e) = r {
        warn!("notify-send: {e}");
    }
}

impl Listener for Bridge {
    fn on_state(&self, state: State) {
        self.tray(move |t| {
            t.state = state;
            if state != State::Connected {
                t.wheel = None;
            }
        });
        if state != State::Connected {
            self.batteries.lock().unwrap().hid = None;
            self.battery_changed(None);
        }
        let link = match state {
            State::Connected => "LINK",
            State::HeadsetOff => "HEADSET OFF",
            State::NoDongle => "NO CONNECTION",
        };
        self.ui(move |w| w.set_link(link.into()));
        let _ = self.link_kick.lock().unwrap().send(());
        if state == State::Connected {
            (self.on_connect)();
        }
    }

    fn on_battery(&self, percent: u8, charging: bool) {
        self.tray(move |t| t.state = State::Connected);
        let b = Battery::hid(percent, charging);
        self.batteries.lock().unwrap().hid = Some(b);
        self.battery_changed(Some(b));
        let _ = self.link_kick.lock().unwrap().send(()); // the cable going in or out flips the charging bit
    }

    fn on_game_chat(&self, position: u8) {
        self.tray(move |t| t.wheel = Some(position));
        self.ui(move |w| w.set_wheel(position as i32));
    }

    fn on_frame(&self, f: &Frame) {
        if !(f.ok() && (f.op == Op::Get as u8 || f.op == Op::Notify as u8)) {
            return;
        }
        let data = f.data.clone();
        match f.cmd {
            Some(commands::MIC_MUTED) => {
                if let Some(m) = commands::decode_flag(&data) {
                    self.ui(move |w| w.set_mic_muted(m));
                }
            }
            Some(commands::MIC_PRESENT) => {
                if let Some(p) = commands::decode_flag(&data) {
                    self.ui(move |w| w.set_mic_present(p));
                }
            }
            Some(commands::SIDETONE) => {
                if let Some((on, _)) = commands::decode_sidetone(&data) {
                    self.ui(move |w| w.set_sidetone(on.index()));
                }
            }
            Some(eq::PARAMS) if f.op == Op::Notify as u8 => {
                if let Ok(e) = eq::parse_params(&data) {
                    *self.eq_from.lock().unwrap() = Some(model::QUANTUM_650.id);
                    self.ui(move |w| show_eq(&w, &e));
                }
            }
            _ => {}
        }
    }
}

/// A Quantum 650 curve on the EQ page.
fn show_eq(w: &AppWindow, e: &eq::Eq) {
    show_eq_state(w, Some(&eq::EqState::from_650(e)));
}

/// The current curve, any model; None = not read (clears the page).
fn show_eq_state(w: &AppWindow, s: Option<&eq::EqState>) {
    w.set_eq_name(s.map_or(String::new(), |s| s.name.clone()).into());
    w.set_eq_preset(s.and_then(|s| s.preset).map_or(-1, |i| i as i32));
    let gains: Vec<f32> = s.map(|s| s.gains.iter().map(|g| *g as f32).collect()).unwrap_or_default();
    w.set_eq_gains(ModelRc::new(VecModel::from(gains)));
}

/// The EQ page's shape for the connected model: band labels, scale, step, presets.
fn show_eq_spec(w: &AppWindow, spec: Option<&eq::EqSpec>) {
    let Some(spec) = spec else { return }; // the page isn't shown (cap-eq false)
    let bands: Vec<SharedString> = (0..spec.bands_hz.len()).map(|i| spec.band_label(i).into()).collect();
    w.set_eq_bands(ModelRc::new(VecModel::from(bands)));
    w.set_eq_span(spec.span() as f32);
    w.set_eq_step(spec.step as f32);
    w.set_eq_custom(spec.custom);
    let presets: Vec<SharedString> = spec.presets.iter().map(|p| SharedString::from(*p)).collect();
    w.set_eq_presets(ModelRc::new(VecModel::from(presets)));
}

fn eq_list(curves: &Curves) -> ModelRc<SharedString> {
    let mut names: Vec<SharedString> = eq::presets().iter().map(|(_, e)| e.name.clone().into()).collect();
    names.extend(curves.curves.iter().map(|c| c.name.clone().into()));
    ModelRc::new(VecModel::from(names))
}

// ---- worker: everything that blocks -----------------------------------------------------------

enum Job {
    Connected,
    Eq(eq::Eq),
    Sidetone(Sidetone),
    Anc(Anc),
    BudsEq(EqPreset),
    Volume(String, u32),
}

fn worker(hs: Arc<Headset>, win: slint::Weak<AppWindow>, bridge: Arc<Bridge>, rx: mpsc::Receiver<Job>) {
    let message = |m: String| {
        let _ = win.upgrade_in_event_loop(move |w| w.set_message(m.into()));
    };
    // No HID session (nothing connected, or Bluetooth only): log it, don't nag in the title bar.
    let failed = |what: &str, err: device::Error| match err {
        device::Error::NotConnected(m) => info!("{what}: {m}"),
        err => message(format!("{what}: {err}")),
    };
    while let Ok(mut job) = rx.recv() {
        // coalesce: only the latest EQ and the latest volume per role matter
        let mut later = vec![];
        while let Ok(next) = rx.try_recv() {
            match (&job, &next) {
                (Job::Eq(_), Job::Eq(_)) => job = next,
                (Job::Volume(a, _), Job::Volume(b, _)) if a == b => job = next,
                _ => later.push(next),
            }
        }
        for job in std::iter::once(job).chain(later) {
            match job {
                Job::Connected => {
                    let text = |c| hs.get(c).map(|d| commands::decode_ascii(&d)).unwrap_or_default();
                    let (name, serial) = (text(commands::DEVICE_NAME), text(commands::SERIAL));
                    bridge.set_name(Some(name));
                    let _ = win.upgrade_in_event_loop(move |w| w.set_serial(serial.into()));
                    // replies arrive through Bridge::on_frame
                    for c in [commands::MIC_PRESENT, commands::MIC_MUTED, commands::SIDETONE] {
                        if let Err(e) = hs.get(c) {
                            warn!("read {c:#06x}: {e}");
                        }
                    }
                    match hs.read_eq() {
                        Ok(e) => {
                            *bridge.eq_from.lock().unwrap() = Some(model::QUANTUM_650.id);
                            let _ = win.upgrade_in_event_loop(move |w| show_eq(&w, &e));
                        }
                        Err(e) => warn!("read EQ: {e}"),
                    }
                }
                Job::Eq(e) => match hs.set_eq(&e) {
                    Ok(()) => {
                        info!("EQ written: {}", e.name);
                        message(String::new());
                    }
                    Err(err) => failed("EQ", err),
                },
                Job::Sidetone(s) => {
                    if let Err(err) = hs.set_sidetone(s) {
                        failed("SIDETONE", err);
                    }
                    let _ = hs.get(commands::SIDETONE); // the reply updates the chips
                }
                Job::Anc(a) => {
                    let ctl = bridge.buds.lock().unwrap().clone();
                    match ctl.map(|c| c.set_anc(a)) {
                        Some(Ok(())) => {} // the buds' response updates the chips
                        Some(Err(e)) => message(format!("ANC: {e}")),
                        None => info!("ANC: buds not connected"),
                    }
                }
                Job::BudsEq(p) => {
                    let ctl = bridge.buds.lock().unwrap().clone();
                    match ctl.map(|c| c.set_eq(p)) {
                        Some(Ok(())) => message(String::new()), // the read-back updates the chips
                        Some(Err(e)) => message(format!("EQ: {e}")),
                        None => info!("EQ: buds not connected"),
                    }
                }
                Job::Volume(role, v) => {
                    let nodes = audio::list_nodes();
                    // "buds": the Bluetooth output (earbuds have a single volume).
                    let node = if role == "buds" {
                        let mut bt: Vec<_> = nodes.values().filter(|n| n.role.starts_with("bt-")).collect();
                        bt.sort_by(|a, b| a.role.cmp(&b.role));
                        bt.first().copied()
                    } else {
                        nodes.get(&role)
                    };
                    if let Some(node) = node {
                        if let Err(err) = audio::set_volume(node, v) {
                            message(err);
                        }
                    }
                }
            }
        }
    }
}

impl Bridge {
    /// Show the best battery reading everywhere, and run the low-battery alerts on `reading`
    /// (the one that just arrived) when it is the one shown.
    fn battery_changed(&self, reading: Option<Battery>) {
        let current = self.batteries.lock().unwrap().current();
        self.tray(move |t| t.battery = current);
        self.ui(move |w| {
            let level = current.and_then(|b| b.lowest());
            let (left, right) = current.and_then(|b| b.per_bud()).unwrap_or((None, None));
            let text = match current {
                Some(b) if b.per_bud().is_some() => b.describe(),
                Some(_) => level.map_or(String::new(), |p| format!("{p}%")),
                None => String::new(),
            };
            w.set_battery_text(text.into());
            w.set_battery_stale(current.is_some_and(|b| b.stale));
            w.set_battery(level.map_or(0, i32::from));
            w.set_battery_known(level.is_some() && current.is_some_and(|b| b.per_bud().is_none()));
            w.set_charging(current.is_some_and(|b| b.is_charging()));
            w.set_bud_left(left.map_or(-1, i32::from));
            w.set_bud_right(right.map_or(-1, i32::from));
        });
        let Some(b) = reading.filter(|r| Some(*r) == current) else { return };
        let id = match b.source {
            Source::Hid => model::QUANTUM_650.id,
            _ => self.model.lock().unwrap().map_or("bluetooth", |m| m.id),
        };
        let alerts = self.alerts.lock().unwrap().update(id, &b);
        let name = self.name.lock().unwrap().clone().unwrap_or_else(|| APP_NAME.into());
        for a in alerts {
            let (summary, body) = a.text(&name);
            notify(&summary, &body, a.critical);
        }
    }

    fn on_link(&self, info: Option<LinkInfo>, hid_connected: bool) {
        // The HID session names the headset itself (Job::Connected); otherwise use BlueZ's name,
        // and forget the name once nothing is connected.
        if !hid_connected {
            self.set_name(info.as_ref().and_then(|i| i.name.clone()));
        }
        *self.model.lock().unwrap() = info.as_ref().map(|i| i.model);
        // Another model's curve doesn't belong under this one's bands.
        let new_eq = info.as_ref().filter(|i| i.caps().eq()).map(|i| i.model.id);
        let clear_eq = {
            let mut from = self.eq_from.lock().unwrap();
            let clear = from.is_some() && *from != new_eq;
            if clear {
                *from = None;
            }
            clear
        };
        let ui_info = info.clone();
        self.tray(move |t| t.link = info);
        self.ui(move |w| {
            w.set_link_via(ui_info.as_ref().map_or("", |i| i.link.label()).into());
            w.set_no_controls_note(ui_info.as_ref().map_or("", |i| i.note()).into());
            let caps = ui_info.as_ref().map(|i| i.caps()).unwrap_or_default();
            w.set_cap_battery_lr(caps.battery_lr);
            w.set_cap_anc(caps.anc);
            w.set_cap_sidetone(caps.sidetone);
            w.set_cap_mic(caps.mic);
            w.set_cap_game_chat(caps.game_chat);
            w.set_cap_eq(caps.eq());
            show_eq_spec(&w, ui_info.as_ref().and_then(|i| i.model.eq_spec(i.link)));
            if clear_eq {
                show_eq_state(&w, None);
            }
        });
    }

    /// BlueZ's level, checked with every link poll (it changes without a link change).
    fn on_bluez_battery(&self, percent: Option<u8>) {
        let b = percent.map(Battery::bluez);
        {
            let mut s = self.batteries.lock().unwrap();
            if s.bluez == b {
                return;
            }
            s.bluez = b;
        }
        self.battery_changed(b);
    }

    fn on_buds(&self, buds: Buds) {
        let b = Battery::buds(&buds);
        let changed = {
            let mut s = self.batteries.lock().unwrap();
            std::mem::replace(&mut s.buds, b) != b
        };
        if changed {
            self.battery_changed(b);
        }
        // The EQ page shows the buds' curve only while they're the connected model.
        let ours = self.model.lock().unwrap().is_some_and(|m| matches!(m.bt_control, model::Control::BudsRfcomm(_)));
        let eq_state = buds.eq_state();
        if ours && eq_state.is_some() {
            *self.eq_from.lock().unwrap() = self.model.lock().unwrap().map(|m| m.id);
            let s = eq_state.clone();
            self.ui(move |w| show_eq_state(&w, s.as_ref()));
        }
        self.ui(move |w| {
            w.set_anc_available(buds.online);
            w.set_buds_taken(buds.taken);
            w.set_anc(buds.anc.and_then(|a| Anc::ALL.iter().position(|x| *x == a)).map_or(-1, |i| i as i32));
        });
    }

    fn set_name(&self, name: Option<String>) {
        let name = name.filter(|n| !n.is_empty());
        {
            let mut cur = self.name.lock().unwrap();
            if *cur == name {
                return;
            }
            *cur = name.clone();
        }
        let ui_name = name.clone();
        self.tray(move |t| t.name = name);
        self.ui(move |w| {
            if ui_name.is_none() {
                w.set_serial("".into()); // nothing connected: don't show the last headset's serial
            }
            w.set_headset_name(ui_name.unwrap_or_default().to_uppercase().into());
        });
    }
}

/// STATUS > LINK: dongle, USB-C cable or Bluetooth. Bluetooth and the cable come and go without a
/// headset event, so this re-checks every few seconds, and at once when the session state changes.
/// PipeWire volumes into the LEVELS panel.
fn show_nodes(w: &AppWindow, nodes: &std::collections::HashMap<String, audio::Node>) {
    w.set_has_game_chat(nodes.contains_key("game") || nodes.contains_key("chat"));
    let mut bt: Vec<_> = nodes.values().filter(|n| n.role.starts_with("bt-")).collect();
    bt.sort_by(|a, b| a.role.cmp(&b.role));
    if let Some(n) = bt.first() {
        w.set_vol_buds(n.volume as i32);
    }
    for (role, n) in nodes {
        let v = n.volume as i32;
        match role.as_str() {
            "game" => w.set_vol_game(v),
            "chat" => w.set_vol_chat(v),
            "mic" => w.set_vol_mic(v),
            _ => {}
        }
    }
}

const DONGLE_PID: &str = "2125";

fn link_watcher(hs: Arc<Headset>, bridge: Arc<Bridge>, kick: mpsc::Receiver<()>) {
    let mut last: Option<Option<LinkInfo>> = None;
    let mut dongle_audio: Option<bool> = None;
    // Earbuds that push per-bud battery: listen while they're connected (read-only, see buds.rs).
    let mut buds: Option<(String, BudsWatcher)> = None;
    loop {
        let hid = hs.state() == State::Connected;
        let info = link::detect(hid);
        // The dongle keeps its Game/Chat/Mic nodes while the headset is off: switch its card off then.
        let want = hid && info.as_ref().is_some_and(|i| i.link == Link::Dongle);
        if dongle_audio != Some(want) {
            match audio::set_card_enabled(DONGLE_PID, want) {
                Ok(()) => {
                    info!("audio: dongle card {}", if want { "on" } else { "off" });
                    dongle_audio = Some(want);
                }
                Err(e) => warn!("audio: dongle card: {e}"),
            }
        }
        if let Some(prefix) = info.as_ref().and_then(|i| i.audio()) {
            if audio::set_active(prefix) {
                info!("audio: sliders follow {prefix}");
                let nodes = audio::list_nodes();
                bridge.ui(move |w| show_nodes(&w, &nodes));
            }
        }
        if last.as_ref() != Some(&info) {
            info!("link: {}", info.as_ref().map_or("none", |i| i.link.label()));
            bridge.on_link(info.clone(), hid);
            last = Some(info.clone());
        }
        bridge.on_bluez_battery(info.as_ref().and_then(|i| i.bt_battery).filter(|_| !hid));
        let want = info.and_then(|i| i.buds);
        if buds.as_ref().map(|(a, _)| a) != want.as_ref().map(|(a, _)| a) {
            if buds.take().is_some() {
                *bridge.buds.lock().unwrap() = None;
                bridge.on_buds(Buds::default());
            }
            if let Some((addr, ch)) = want {
                let b = bridge.clone();
                match BudsWatcher::start(&addr, ch, move |v| b.on_buds(v)) {
                    Ok(w) => {
                        *bridge.buds.lock().unwrap() = Some(w.control());
                        buds = Some((addr, w));
                    }
                    Err(e) => warn!("buds: {e}"),
                }
            }
        }
        match kick.recv_timeout(Duration::from_secs(3)) {
            Ok(()) => while kick.try_recv().is_ok() {},
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

// ---- main ------------------------------------------------------------------------------------

fn main() -> Result<(), slint::PlatformError> {
    let ours = if std::env::args().any(|a| a == "-v") { log::LevelFilter::Debug } else { log::LevelFilter::Info };
    env_logger::Builder::new()
        .filter_level(log::LevelFilter::Warn) // zbus/winit are chatty at info
        .filter_module("qtach_core", ours)
        .filter_module("qtach_tray", ours)
        .format_timestamp(None)
        .init();

    let cfg = Rc::new(std::cell::RefCell::new(Config::load()));
    let curves = Rc::new(std::cell::RefCell::new(Curves::load()));
    let (warn_t, crit_t) = thresholds(&cfg.borrow().alerts.thresholds);

    let w = AppWindow::new()?;
    // Wayland app_id = the .desktop file's name, so Plasma shows its icon for our window.
    // Must be set before the window is first shown (the winit window is created then).
    slint::set_xdg_app_id("qtach-tray")?;
    {
        let c = cfg.borrow();
        w.global::<Theme>().set_scanlines(c.display.scanlines);
        w.set_mute_sync(c.mic.sync_mute);
        w.set_tray_text(c.display.tray_battery_text);
        w.set_keepalive(c.device.keepalive_interval > 0.0);
        w.set_start_hidden(c.startup.start_hidden);
        w.set_start_at_login(config::autostart_enabled());
        w.set_alert_warn(warn_t as i32);
        w.set_alert_crit(crit_t as i32);
        w.set_link("NO CONNECTION".into());
        w.set_headset_name("".into());
        w.set_link_via("".into());
        w.set_battery(0);
        w.set_battery_known(false);
        w.set_charging(false);
        w.set_wheel(50);
        w.set_serial("".into());
        w.set_message("".into());
        w.set_eq_all(eq_list(&curves.borrow()));
        w.set_eq_builtin_count(eq::presets().len() as i32);
        w.set_eq_name("".into());
        w.set_eq_preset(-1);
        w.set_eq_gains(ModelRc::new(VecModel::from(Vec::<f32>::new())));
        show_eq_spec(&w, Some(&eq::SPEC_650));
    }

    // headset session
    let hs = {
        let c = cfg.borrow();
        Arc::new(Headset::new(device::Config {
            keepalive_interval: Duration::from_secs_f64(c.device.keepalive_interval.max(0.0)),
            poll_interval: Duration::from_secs_f64(c.device.poll_interval.max(5.0)),
            supervise: true,
        }))
    };
    let (job_tx, job_rx) = mpsc::channel::<Job>();
    let micsync = MicMuteSync::pipewire();
    micsync.enabled.store(cfg.borrow().mic.sync_mute, Ordering::Relaxed);
    let (link_tx, link_rx) = mpsc::channel::<()>();
    let bridge = {
        let tx = Mutex::new(job_tx.clone());
        Arc::new(Bridge {
            win: w.as_weak(),
            tray: Mutex::new(None),
            alerts: Mutex::new(DeviceAlerts::new(&cfg.borrow().alerts.thresholds)),
            batteries: Mutex::new(battery::Sources::default()),
            model: Mutex::new(None),
            eq_from: Mutex::new(None),
            on_connect: Box::new(move || {
                let _ = tx.lock().unwrap().send(Job::Connected);
            }),
            link_kick: Mutex::new(link_tx),
            name: Mutex::new(None),
            buds: Mutex::new(None),
        })
    };
    {
        let (hs, weak, bridge) = (hs.clone(), w.as_weak(), bridge.clone());
        std::thread::Builder::new().name("qtach-worker".into()).spawn(move || worker(hs, weak, bridge, job_rx)).unwrap();
    }
    hs.add_listener(bridge.clone());
    hs.add_listener(micsync.clone());

    // tray
    let (ui_tx, ui_rx) = mpsc::channel();
    UI.with(|u| *u.borrow_mut() = Some((w.as_weak(), ui_rx)));
    use ksni::blocking::TrayMethods;
    let tray = Tray { state: State::NoDongle, battery: None, link: None, name: None, wheel: None, warn: warn_t, crit: crit_t, text: cfg.borrow().display.tray_battery_text, ui: ui_tx };
    match tray.spawn() {
        Ok(h) => *bridge.tray.lock().unwrap() = Some(h),
        Err(e) => warn!("no system tray ({e}); showing the window"),
    }
    let has_tray = bridge.tray.lock().unwrap().is_some();

    {
        let (hs, bridge) = (hs.clone(), bridge.clone());
        std::thread::Builder::new().name("qtach-link".into()).spawn(move || link_watcher(hs, bridge, link_rx)).unwrap();
    }

    // PipeWire volumes
    let _audio = {
        let weak = w.as_weak();
        audio::Watcher::start(move |nodes| {
            let _ = weak.upgrade_in_event_loop(move |w| show_nodes(&w, &nodes));
        })
    };

    // ---- window callbacks ----
    {
        use slint::winit_030::WinitWindowAccessor;
        let weak = w.as_weak();
        w.on_start_drag(move |x, y| {
            let Some(w) = weak.upgrade() else { return };
            // Hand the move to the compositor (needs the button still down) ...
            w.window().with_winit_window(|ww| ww.drag_window().ok());
            // ... which then owns the pointer: Slint never sees the release and would keep the
            // title bar grabbed, turning every later click into another move. Release it
            // ourselves, after this event handler has returned.
            let weak = w.as_weak();
            slint::Timer::single_shot(Duration::ZERO, move || {
                if let Some(w) = weak.upgrade() {
                    let position = slint::LogicalPosition::new(x, y);
                    let button = slint::platform::PointerEventButton::Left;
                    w.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button });
                    w.window().dispatch_event(slint::platform::WindowEvent::PointerExited);
                }
            });
        });
        let weak = w.as_weak();
        w.on_minimize(move || {
            if let Some(w) = weak.upgrade() {
                w.window().with_winit_window(|ww| ww.set_minimized(true));
            }
        });
        let weak = w.as_weak();
        w.on_close_window(move || {
            if let Some(w) = weak.upgrade() {
                if has_tray {
                    set_visible(&w, false);
                } else {
                    slint::quit_event_loop().ok();
                }
            }
        });
    }

    // EQ: write 300 ms after the last slider move
    let eq_timer = Rc::new(slint::Timer::default());
    {
        let (weak, tx, timer) = (w.as_weak(), job_tx.clone(), eq_timer.clone());
        w.on_eq_changed(move |i, v| {
            let Some(w) = weak.upgrade() else { return };
            let gains = w.get_eq_gains();
            if (i as usize) >= gains.row_count() {
                return;
            }
            gains.set_row_data(i as usize, v);
            // editing a built-in makes it a custom curve
            if eq::preset(&w.get_eq_name()).is_some() || w.get_eq_name().is_empty() {
                w.set_eq_name(eq::CUSTOM_NAME.into());
            }
            let (weak, tx) = (weak.clone(), tx.clone());
            timer.start(slint::TimerMode::SingleShot, Duration::from_millis(300), move || {
                let Some(w) = weak.upgrade() else { return };
                let gains: Vec<i32> = w.get_eq_gains().iter().map(|g| g.round() as i32).collect();
                match eq::custom(&gains, &w.get_eq_name()) {
                    Ok(e) => {
                        let _ = tx.send(Job::Eq(e));
                    }
                    Err(e) => w.set_message(e.0.into()),
                }
            });
        });
    }
    {
        let (weak, tx, curves) = (w.as_weak(), job_tx.clone(), curves.clone());
        w.on_eq_picked(move |name| {
            let Some(w) = weak.upgrade() else { return };
            let e = eq::preset(&name)
                .or_else(|| curves.borrow().get(&name).and_then(|c| eq::custom(&c.gains, &c.name).ok()));
            if let Some(e) = e {
                show_eq(&w, &e);
                let _ = tx.send(Job::Eq(e));
            }
        });
    }
    {
        let (weak, tx, curves) = (w.as_weak(), job_tx.clone(), curves.clone());
        w.on_eq_save(move |name| {
            let Some(w) = weak.upgrade() else { return };
            let gains: Vec<i32> = w.get_eq_gains().iter().map(|g| g.round() as i32).collect();
            if gains.len() != eq::FREQUENCIES.len() {
                w.set_message("EQ: NOT READ YET".into());
                return;
            }
            let mut c = curves.borrow_mut();
            match c.put(name.trim(), &gains) {
                Ok(saved) => {
                    if let Err(e) = c.save() {
                        w.set_message(format!("save: {e}").into());
                    }
                    w.set_eq_all(eq_list(&c));
                    w.set_eq_name(saved.clone().into());
                    if let Ok(e) = eq::custom(&gains, &saved) {
                        let _ = tx.send(Job::Eq(e)); // the headset shows the new name too
                    }
                    w.set_message("".into());
                }
                Err(e) => w.set_message(e.0.into()),
            }
        });
    }
    {
        let (weak, curves) = (w.as_weak(), curves.clone());
        w.on_eq_delete(move |name| {
            let Some(w) = weak.upgrade() else { return };
            let mut c = curves.borrow_mut();
            if c.remove(&name) {
                if let Err(e) = c.save() {
                    w.set_message(format!("save: {e}").into());
                }
                w.set_eq_all(eq_list(&c));
            }
        });
    }
    {
        let tx = job_tx.clone();
        w.on_sidetone_picked(move |i| {
            if let Some(s) = Sidetone::from_index(i) {
                let _ = tx.send(Job::Sidetone(s));
            }
        });
    }
    {
        let tx = job_tx.clone();
        w.on_eq_preset_picked(move |i| {
            if let Some(p) = usize::try_from(i).ok().and_then(|i| EqPreset::ALL.get(i)) {
                let _ = tx.send(Job::BudsEq(*p));
            }
        });
    }
    {
        let tx = job_tx.clone();
        w.on_anc_picked(move |i| {
            if let Some(a) = usize::try_from(i).ok().and_then(|i| Anc::ALL.get(i)) {
                let _ = tx.send(Job::Anc(*a));
            }
        });
    }
    {
        let tx = job_tx.clone();
        w.on_volume_changed(move |role, v| {
            let _ = tx.send(Job::Volume(role.to_string(), v.max(0) as u32));
        });
    }
    {
        let (cfg, bridge) = (cfg.clone(), bridge.clone());
        w.on_alerts_changed(move |warn_v, crit_v| {
            let t = vec![warn_v.clamp(0, 100) as u8, crit_v.clamp(0, 100) as u8];
            let (wt, ct) = thresholds(&t);
            bridge.alerts.lock().unwrap().set_thresholds(&t);
            bridge.tray(move |tr| {
                tr.warn = wt;
                tr.crit = ct;
            });
            let mut c = cfg.borrow_mut();
            c.alerts.thresholds = t;
            if let Err(e) = c.save() {
                warn!("save config: {e}");
            }
        });
    }
    {
        let (cfg, weak, micsync, bridge) = (cfg.clone(), w.as_weak(), micsync.clone(), bridge.clone());
        w.on_setting_changed(move |key, on| {
            let Some(w) = weak.upgrade() else { return };
            let mut c = cfg.borrow_mut();
            match key.as_str() {
                "keepalive" => {
                    c.device.keepalive_interval = if on { 1.0 } else { 0.0 };
                    w.set_message("KEEPALIVE: APPLIES AFTER RESTART".into());
                }
                "start-hidden" => c.startup.start_hidden = on,
                "mute-sync" => {
                    c.mic.sync_mute = on;
                    micsync.enabled.store(on, Ordering::Relaxed);
                }
                "scanlines" => c.display.scanlines = on,
                "tray-text" => {
                    c.display.tray_battery_text = on;
                    bridge.tray(move |t| t.text = on);
                }
                "start-at-login" => {
                    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("qtach-tray"));
                    if let Err(e) = config::set_autostart(on, &exe) {
                        w.set_message(format!("autostart: {e}").into());
                    }
                    return;
                }
                _ => return,
            }
            if let Err(e) = c.save() {
                w.set_message(format!("save config: {e}").into());
            }
        });
    }

    hs.start();
    if !has_tray || !cfg.borrow().startup.start_hidden {
        set_visible(&w, true);
    } else {
        w.set_animate(false);
    }
    slint::run_event_loop_until_quit()?;
    hs.stop();
    // Don't leave the dongle's audio off without qtach around to turn it back on.
    if let Err(e) = audio::set_card_enabled(DONGLE_PID, true) {
        warn!("audio: dongle card: {e}");
    }
    Ok(())
}

/// (warn, crit) from the configured thresholds: highest and lowest.
fn thresholds(t: &[u8]) -> (u8, u8) {
    let hi = t.iter().copied().max().unwrap_or(20);
    let lo = t.iter().copied().min().unwrap_or(10);
    (hi, lo)
}
