//! Headset session: owns the hidraw node, reconnects, keeps alive, matches replies.
//!
//! Front ends only talk to `Headset` and receive events through a `Listener`. Callbacks run on
//! the background threads, so GUI code must hand them over to its own thread.
//!
//! Behaviour learned on hardware (docs/PORTING.md, "Behaviour to keep"): one request in flight;
//! SET acks carry no cmd; every process sees every reply; 0E7F is acked twice; the EQ dump
//! sometimes doesn't come.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use log::{debug, error, info};

use crate::commands;
use crate::eq;
use crate::hidraw::{find_device, Hidraw};
use crate::protocol::{encode, encode_parts, Frame, Op, Reassembler};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    NoDongle,
    /// Dongle present, headset not answering.
    HeadsetOff,
    Connected,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::NoDongle => "no-dongle",
            State::HeadsetOff => "headset-off",
            State::Connected => "connected",
        }
    }
}

#[derive(Debug, Clone)]
pub enum Error {
    NotConnected(String),
    Timeout(String),
    Command(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotConnected(m) | Error::Timeout(m) | Error::Command(m) => f.write_str(m),
        }
    }
}
impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[allow(unused_variables)]
pub trait Listener: Send + Sync {
    fn on_state(&self, state: State) {}
    fn on_battery(&self, percent: u8, charging: bool) {}
    /// 0 Game .. 50 centre .. 100 Chat
    fn on_game_chat(&self, position: u8) {}
    /// Every message, for features and debugging.
    fn on_frame(&self, frame: &Frame) {}
}

/// A set/clear flag that can be waited on (like Python's threading.Event).
#[derive(Default)]
struct Event {
    flag: Mutex<bool>,
    cv: Condvar,
}

impl Event {
    fn set(&self) {
        *self.flag.lock().unwrap() = true;
        self.cv.notify_all();
    }
    fn clear(&self) {
        *self.flag.lock().unwrap() = false;
    }
    /// True if set before the timeout.
    fn wait(&self, timeout: Duration) -> bool {
        let g = self.flag.lock().unwrap();
        let (g, _) = self.cv.wait_timeout_while(g, timeout, |f| !*f).unwrap();
        *g
    }
}

type Reply = Result<Vec<u8>>;

#[derive(Default)]
struct Slot {
    dev: Option<Arc<Hidraw>>,
    current: Option<(Op, u16, SyncSender<Reply>)>,
    /// cmd -> (id, sender) for its next NOTIFY
    notify_waiters: HashMap<u16, Vec<(u64, SyncSender<Vec<u8>>)>>,
    next_waiter: u64,
}

pub struct Config {
    /// 0 disables the keepalive.
    pub keepalive_interval: Duration,
    pub poll_interval: Duration,
    /// Poll the battery in the background (tray). The CLI doesn't.
    pub supervise: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config { keepalive_interval: Duration::from_secs(1), poll_interval: Duration::from_secs(60), supervise: true }
    }
}

struct Inner {
    cfg: Config,
    state: Mutex<State>,
    battery: Mutex<Option<(u8, bool)>>,
    game_chat: Mutex<Option<u8>>,
    listeners: RwLock<Vec<Arc<dyn Listener>>>,
    slot: Mutex<Slot>,
    /// One request in flight, like QuantumService.
    req: Mutex<()>,
    stop: AtomicBool,
    kick: Event,
    opened: Event,
}

pub struct Headset {
    inner: Arc<Inner>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

const RECONNECT_INTERVAL: Duration = Duration::from_secs(2);
const HEADSET_OFF_RETRY: Duration = Duration::from_secs(3);
/// The dongle stays on the bus when the headset is switched off, so the only sign is that the
/// headset stops answering. Check that this often (a battery GET), whatever the poll interval.
const PRESENCE_INTERVAL: Duration = Duration::from_secs(3);
const EQ_SECOND_ACK_WAIT: Duration = Duration::from_millis(1500);
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);

impl Headset {
    pub fn new(cfg: Config) -> Headset {
        Headset {
            inner: Arc::new(Inner {
                cfg,
                state: Mutex::new(State::NoDongle),
                battery: Mutex::new(None),
                game_chat: Mutex::new(None),
                listeners: RwLock::new(vec![]),
                slot: Mutex::new(Slot::default()),
                req: Mutex::new(()),
                stop: AtomicBool::new(false),
                kick: Event::default(),
                opened: Event::default(),
            }),
            threads: Mutex::new(vec![]),
        }
    }

    pub fn add_listener(&self, l: Arc<dyn Listener>) {
        self.inner.listeners.write().unwrap().push(l);
    }

    pub fn start(&self) -> &Self {
        let mut threads = self.threads.lock().unwrap();
        let inner = self.inner.clone();
        threads.push(std::thread::Builder::new().name("qtach-io".into()).spawn(move || inner.io_loop()).unwrap());
        if self.inner.cfg.supervise {
            let inner = self.inner.clone();
            threads.push(
                std::thread::Builder::new().name("qtach-poll".into()).spawn(move || inner.supervisor_loop()).unwrap(),
            );
        }
        self
    }

    pub fn stop(&self) {
        self.inner.stop.store(true, Ordering::SeqCst);
        self.inner.kick.set();
        for t in self.threads.lock().unwrap().drain(..) {
            let _ = t.join();
        }
        self.inner.close();
    }

    pub fn state(&self) -> State {
        *self.inner.state.lock().unwrap()
    }
    /// (percent, charging)
    pub fn battery(&self) -> Option<(u8, bool)> {
        *self.inner.battery.lock().unwrap()
    }
    pub fn game_chat(&self) -> Option<u8> {
        *self.inner.game_chat.lock().unwrap()
    }

    /// Poll the battery now instead of waiting for the next interval.
    pub fn refresh(&self) {
        self.inner.kick.set();
    }

    pub fn wait_for_dongle(&self, timeout: Duration) -> bool {
        self.inner.opened.wait(timeout)
    }

    pub fn get(&self, cmd: u16) -> Result<Vec<u8>> {
        let _g = self.inner.req.lock().unwrap();
        self.inner.request(Op::Get, cmd, None, DEFAULT_TIMEOUT)
    }

    /// Write a setting. Only send values seen in captures.
    pub fn set(&self, cmd: u16, data: &[u8]) -> Result<()> {
        let _g = self.inner.req.lock().unwrap();
        self.inner.request(Op::Set, cmd, Some(data), DEFAULT_TIMEOUT).map(|_| ())
    }

    pub fn set_sidetone(&self, s: commands::Sidetone) -> Result<()> {
        self.set(commands::SIDETONE, &[s.set_value()])
    }

    /// Current EQ: SET 0x0E01 ff makes the headset dump it as NOTIFY 0x0E02. The dump normally
    /// follows the ack within ~20 ms, but now and then (always straight after a write) the headset
    /// acks and sends nothing. The request only reads, so ask again.
    pub fn read_eq(&self) -> Result<eq::Eq> {
        const ATTEMPTS: usize = 3;
        for i in 0..ATTEMPTS {
            let timeout = if i == ATTEMPTS - 1 { DEFAULT_TIMEOUT } else { Duration::from_secs(1) };
            match self.read_eq_once(timeout) {
                Err(Error::Timeout(_)) => info!("no EQ dump, asking again ({}/{ATTEMPTS})", i + 1),
                other => return other,
            }
        }
        Err(Error::Timeout("no EQ dump (NOTIFY 0x0e02)".into()))
    }

    fn read_eq_once(&self, timeout: Duration) -> Result<eq::Eq> {
        let (tx, rx) = sync_channel(1);
        let id = {
            let mut slot = self.inner.slot.lock().unwrap();
            slot.next_waiter += 1;
            let id = slot.next_waiter;
            slot.notify_waiters.entry(eq::PARAMS).or_default().push((id, tx));
            id
        };
        let result = self.set(eq::DUMP_REQUEST, &[0xff]).and_then(|_| match rx.recv_timeout(timeout) {
            Ok(data) => eq::parse_params(&data).map_err(|e| Error::Command(e.0)),
            Err(_) => Err(Error::Timeout("no EQ dump".into())),
        });
        if let Some(w) = self.inner.slot.lock().unwrap().notify_waiters.get_mut(&eq::PARAMS) {
            w.retain(|(i, _)| *i != id); // still registered if the dump never came
        }
        result
    }

    /// Write an EQ the way QuantumENGINE does: parameters, then the DSP coefficients. The
    /// coefficient SET is acked twice, ~0.42 s apart: wait for the second ack while still holding
    /// the request lock, so it can't be taken as the reply to the next request.
    pub fn set_eq(&self, e: &eq::Eq) -> Result<()> {
        let e = e.for_write();
        let (params, coefs) = (eq::encode_params(&e), eq::encode_coefficients(&e.bands));
        let _g = self.inner.req.lock().unwrap();
        self.inner.request(Op::Set, eq::PARAMS, Some(&params), DEFAULT_TIMEOUT)?;
        self.inner.request(Op::Set, eq::COEFFICIENTS, Some(&coefs), DEFAULT_TIMEOUT)?;
        let (tx, rx) = sync_channel(1);
        self.inner.slot.lock().unwrap().current = Some((Op::Set, eq::COEFFICIENTS, tx));
        if rx.recv_timeout(EQ_SECOND_ACK_WAIT).is_err() {
            debug!("no second ack for 0x0e7f");
        }
        self.inner.slot.lock().unwrap().current = None;
        Ok(())
    }
}

impl Drop for Headset {
    fn drop(&mut self) {
        if !self.threads.lock().unwrap().is_empty() {
            self.stop();
        }
    }
}

impl Inner {
    fn listeners(&self) -> Vec<Arc<dyn Listener>> {
        self.listeners.read().unwrap().clone()
    }

    /// Caller holds `req`.
    fn request(&self, op: Op, cmd: u16, data: Option<&[u8]>, timeout: Duration) -> Result<Vec<u8>> {
        let rx: Receiver<Reply>;
        {
            let mut slot = self.slot.lock().unwrap();
            let Some(dev) = slot.dev.clone() else { return Err(Error::NotConnected("headset not connected".into())) };
            let (tx, r) = sync_channel(1);
            rx = r;
            slot.current = Some((op, cmd, tx));
            let parts = encode_parts(op, cmd, data).map_err(|e| Error::Command(e.to_string()))?;
            for report in &parts {
                if dev.send_feature(report).is_err() {
                    slot.current = None;
                    drop(slot);
                    self.close();
                    return Err(Error::NotConnected("headset disconnected".into()));
                }
            }
        }
        let name = if op == Op::Get { "GET" } else { "SET" };
        let r = match rx.recv_timeout(timeout) {
            Ok(r) => r,
            Err(RecvTimeoutError::Timeout) => Err(Error::Timeout(format!("no reply to {name} {cmd:#06x}"))),
            Err(RecvTimeoutError::Disconnected) => Err(Error::NotConnected("headset disconnected".into())),
        };
        self.slot.lock().unwrap().current = None;
        r
    }

    fn io_loop(&self) {
        let mut reasm = Reassembler::new();
        let mut next_keepalive = Instant::now();
        while !self.stop.load(Ordering::SeqCst) {
            let current = self.slot.lock().unwrap().dev.clone(); // lock released here
            let dev = match current {
                Some(d) => d,
                None => match self.open() {
                    Some(d) => d,
                    None => {
                        self.kick.wait(RECONNECT_INTERVAL); // also wakes on stop
                        continue;
                    }
                },
            };
            let ka = self.cfg.keepalive_interval;
            if !ka.is_zero() && Instant::now() >= next_keepalive {
                next_keepalive = Instant::now() + ka;
                let _slot = self.slot.lock().unwrap();
                if dev.send_feature(&encode(Op::Keepalive, commands::KEEPALIVE, None)).is_err() {
                    drop(_slot);
                    self.close();
                    continue;
                }
            }
            let wait = if ka.is_zero() {
                Duration::from_millis(500)
            } else {
                next_keepalive.saturating_duration_since(Instant::now()).min(Duration::from_millis(500))
            };
            match dev.read_timeout(wait) {
                Ok(Some(report)) => {
                    if let Some(frame) = reasm.feed(&report) {
                        self.handle(frame);
                    }
                }
                Ok(None) => {}
                Err(_) => {
                    info!("dongle disconnected");
                    self.close();
                }
            }
        }
    }

    /// Poll the battery: detects the headset coming and going, and covers missed pushes.
    fn supervisor_loop(&self) {
        while !self.stop.load(Ordering::SeqCst) {
            if self.slot.lock().unwrap().dev.is_none() {
                self.kick.wait(RECONNECT_INTERVAL);
                self.kick.clear();
                continue;
            }
            let delay = {
                let _g = self.req.lock().unwrap();
                // Two misses in a row before calling it off, so one slow reply doesn't flicker.
                let r = match self.request(Op::Get, commands::BATTERY, None, DEFAULT_TIMEOUT) {
                    Err(Error::Timeout(_)) if *self.state.lock().unwrap() == State::Connected => {
                        self.request(Op::Get, commands::BATTERY, None, Duration::from_secs(1))
                    }
                    r => r,
                };
                match r {
                    Ok(_) => {
                        if self.game_chat.lock().unwrap().is_none() {
                            if let Err(e) = self.request(Op::Get, commands::GAME_CHAT, None, DEFAULT_TIMEOUT) {
                                debug!("wheel position: {e}");
                            }
                        }
                        self.cfg.poll_interval.min(PRESENCE_INTERVAL)
                    }
                    Err(Error::NotConnected(_)) => Duration::ZERO,
                    Err(_) => {
                        *self.game_chat.lock().unwrap() = None;
                        self.set_state(State::HeadsetOff);
                        HEADSET_OFF_RETRY
                    }
                }
            };
            self.kick.wait(delay);
            self.kick.clear();
        }
    }

    fn handle(&self, frame: Frame) {
        debug!("rx {frame}");
        {
            let mut slot = self.slot.lock().unwrap();
            if let Some((op, cmd, tx)) = &slot.current {
                if *op as u8 == frame.op {
                    let reply = if *op == Op::Set || frame.cmd == Some(*cmd) {
                        Some(if frame.ok() {
                            Ok(frame.data.clone())
                        } else {
                            Err(Error::Command(format!("command {cmd:#06x} failed with status {:#06x}", frame.status)))
                        })
                    } else if frame.cmd == Some(0) {
                        // seen for unsupported commands
                        Some(Err(Error::Command(format!(
                            "command {cmd:#06x} not supported: {}",
                            crate::protocol::hex(&frame.raw)
                        ))))
                    } else {
                        None
                    };
                    if let Some(r) = reply {
                        let _ = tx.try_send(r); // full = already answered
                    }
                }
            }
            if frame.op == Op::Notify as u8 && frame.ok() {
                if let Some(cmd) = frame.cmd {
                    if let Some(waiters) = slot.notify_waiters.remove(&cmd) {
                        for (_, w) in waiters {
                            let _ = w.try_send(frame.data.clone());
                        }
                    }
                }
            }
        }
        let listeners = self.listeners();
        for l in &listeners {
            l.on_frame(&frame);
        }
        let reading = frame.ok() && !frame.data.is_empty() && (frame.op == Op::Get as u8 || frame.op == Op::Notify as u8);
        if reading && frame.cmd == Some(commands::BATTERY) {
            if let Some((percent, charging)) = commands::decode_battery(&frame.data) {
                self.set_state(State::Connected);
                *self.battery.lock().unwrap() = Some((percent, charging));
                for l in &listeners {
                    l.on_battery(percent, charging);
                }
            }
        }
        if reading && frame.cmd == Some(commands::GAME_CHAT) {
            if let Some(pos) = commands::decode_game_chat(&frame.data) {
                *self.game_chat.lock().unwrap() = Some(pos);
                for l in &listeners {
                    l.on_game_chat(pos);
                }
            }
        }
        if frame.op == Op::Notify as u8 && *self.state.lock().unwrap() != State::Connected {
            self.kick.set(); // the headset is talking: re-poll now
        }
    }

    fn open(&self) -> Option<Arc<Hidraw>> {
        let Some(path) = find_device() else {
            self.set_state(State::NoDongle);
            return None;
        };
        let dev = match Hidraw::open(&path) {
            Ok(d) => Arc::new(d),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                error!("no permission for {}: install packaging/70-jbl-quantum.rules", path.display());
                self.set_state(State::NoDongle);
                return None;
            }
            Err(_) => return None,
        };
        info!("opened {}", path.display());
        self.slot.lock().unwrap().dev = Some(dev.clone());
        // State stays NoDongle until the first battery poll says Connected or HeadsetOff.
        self.opened.set();
        self.kick.set();
        Some(dev)
    }

    fn close(&self) {
        {
            let mut slot = self.slot.lock().unwrap();
            if slot.dev.take().is_some() {
                self.opened.clear();
                if let Some((_, _, tx)) = slot.current.take() {
                    let _ = tx.try_send(Err(Error::NotConnected("headset disconnected".into())));
                }
            }
        }
        *self.battery.lock().unwrap() = None;
        *self.game_chat.lock().unwrap() = None;
        self.set_state(State::NoDongle);
    }

    fn set_state(&self, state: State) {
        {
            let mut s = self.state.lock().unwrap();
            if *s == state {
                return;
            }
            *s = state;
        }
        info!("state: {}", state.label());
        for l in self.listeners() {
            l.on_state(state);
        }
    }
}
