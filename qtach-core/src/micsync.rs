//! Keep PipeWire's mic mute equal to the headset's own mute (button / mic unplugged).
//!
//! The headset pushes NOTIFY 0C03 (ff muted, 7f live) on every change, ~4 times each, and bounces
//! for ~0.5 s when the mic is plugged in. Wait until it has been quiet for `settle`, then set the
//! PipeWire source mute once, only if it differs. The headset's KEY_MICMUTE is turned off by
//! packaging/72-jbl-quantum.hwdb. Desktop mute -> headset: no command known.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use log::{info, warn};

use crate::audio;
use crate::commands;
use crate::device::{Listener, State};
use crate::protocol::{Frame, Op};

pub fn set_pipewire_mic_mute(muted: bool) {
    match audio::list_nodes().remove("mic") {
        None => info!("mic source not found in PipeWire; not syncing mute"),
        Some(node) if node.mute != muted => {
            info!("headset mic {}: setting PipeWire mute", if muted { "muted" } else { "live" });
            if let Err(e) = audio::set_mute(&node, muted) {
                warn!("mic mute sync: {e}");
            }
        }
        Some(_) => {}
    }
}

struct Pending {
    muted: Option<bool>,
    due: Option<Instant>,
}

struct Shared {
    pending: Mutex<Pending>,
    cv: Condvar,
    apply: Box<dyn Fn(bool) + Send + Sync>,
    settle: Duration,
}

pub struct MicMuteSync {
    shared: Arc<Shared>,
    /// Can be switched off at runtime (settings page).
    pub enabled: AtomicBool,
}

impl MicMuteSync {
    pub fn new(apply: Box<dyn Fn(bool) + Send + Sync>, settle: Duration) -> Arc<MicMuteSync> {
        let shared = Arc::new(Shared { pending: Mutex::new(Pending { muted: None, due: None }), cv: Condvar::new(), apply, settle });
        let worker = Arc::downgrade(&shared);
        std::thread::Builder::new()
            .name("qtach-micsync".into())
            .spawn(move || loop {
                let Some(s) = worker.upgrade() else { return };
                let mut p = s.pending.lock().unwrap();
                let now = Instant::now();
                match p.due {
                    Some(due) if due <= now => {
                        p.due = None;
                        let muted = p.muted;
                        drop(p);
                        if let Some(m) = muted {
                            (s.apply)(m);
                        }
                    }
                    Some(due) => drop(s.cv.wait_timeout(p, due - now).unwrap()),
                    None => drop(s.cv.wait_timeout(p, Duration::from_secs(1)).unwrap()),
                }
            })
            .unwrap();
        Arc::new(MicMuteSync { shared, enabled: AtomicBool::new(true) })
    }

    pub fn pipewire() -> Arc<MicMuteSync> {
        Self::new(Box::new(set_pipewire_mic_mute), Duration::from_millis(600))
    }

    pub fn update(&self, muted: bool) {
        let mut p = self.shared.pending.lock().unwrap();
        p.muted = Some(muted);
        p.due = Some(Instant::now() + self.shared.settle);
        self.shared.cv.notify_all();
    }
}

impl Listener for MicMuteSync {
    fn on_frame(&self, frame: &Frame) {
        let reading = frame.op == Op::Get as u8 || frame.op == Op::Notify as u8;
        if self.enabled.load(Ordering::Relaxed) && reading && frame.ok() && frame.cmd == Some(commands::MIC_MUTED) {
            if let Some(m) = commands::decode_flag(&frame.data) {
                self.update(m);
            }
        }
    }

    fn on_state(&self, state: State) {
        if state != State::Connected {
            let mut p = self.shared.pending.lock().unwrap();
            p.muted = None;
            p.due = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Reassembler;

    fn notify_0c03(v: u8) -> Frame {
        let mut r = vec![0x86, 0, 0xdd, 3, 0, 1, 0, 7, 0, 0, 0, 0x03, 0x0c, 1, 0, v];
        r.resize(64, 0);
        Reassembler::new().feed(&r).unwrap()
    }

    fn sync() -> (Arc<MicMuteSync>, Arc<Mutex<Vec<bool>>>) {
        let applied = Arc::new(Mutex::new(vec![]));
        let a = applied.clone();
        (MicMuteSync::new(Box::new(move |m| a.lock().unwrap().push(m)), Duration::from_millis(50)), applied)
    }

    #[test]
    fn plug_in_bounce_applies_final_state_once() {
        let (s, applied) = sync();
        for v in [0x7f, 0x7f, 0x7f, 0x7f, 0xff, 0x7f, 0x7f, 0x7f, 0x7f, 0x7f] {
            s.on_frame(&notify_0c03(v));
        }
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(*applied.lock().unwrap(), vec![false]);
    }

    #[test]
    fn disconnect_cancels_pending() {
        let (s, applied) = sync();
        s.on_frame(&notify_0c03(0xff));
        s.on_state(State::HeadsetOff);
        std::thread::sleep(Duration::from_millis(200));
        assert!(applied.lock().unwrap().is_empty());
    }

    #[test]
    fn disabled_ignores() {
        let (s, applied) = sync();
        s.enabled.store(false, Ordering::Relaxed);
        s.on_frame(&notify_0c03(0xff));
        std::thread::sleep(Duration::from_millis(200));
        assert!(applied.lock().unwrap().is_empty());
    }
}
