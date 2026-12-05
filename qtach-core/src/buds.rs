//! Bluetooth earbuds on their vendor RFCOMM channel (JBL Wave Beam 2): per-bud battery and ANC.
//!
//! **Writes only frames copied byte for byte from the JBL Headphones app**: the `Anc` commands,
//! the `EqPreset` sequences (data/wave_beam_2/eq_*.bin, cut from the snoop log) and three reads.
//! The channel probably speaks Airoha's RACE protocol, which also carries firmware/flash commands,
//! so never send guessed IDs. Frames and messages: docs/WAVE-BEAM-2.md.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use log::{debug, info};

/// What the buds reported. Battery in percent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Buds {
    /// The control channel is open, so `BudsControl::set_anc` can work.
    pub online: bool,
    /// Another device (the phone's JBL app) holds the control channel: the buds play audio to
    /// several devices at once but let only one control them. qtach retries every 5 s.
    pub taken: bool,
    pub left: Option<u8>,
    pub right: Option<u8>,
    /// Unknown until the buds report it: they do after a change, or when a bud joins.
    pub anc: Option<Anc>,
    /// The stored EQ, when it matches one of the presets.
    pub eq: Option<EqPreset>,
    /// The stored EQ's 10 band gains in hundredths of a dB (32 Hz … 16 kHz), whatever it is.
    pub eq_gains: Option<[i16; 10]>,
    // The buds report "main bud" (the one holding the link) and "other bud"; `main_side` maps
    // them to left/right. The main role moves to the other bud when the main one goes in the case.
    main_side: Option<Side>,
    main: Option<u8>,
    other: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Buds {
    fn sync(&mut self) {
        (self.left, self.right) = match self.main_side {
            Some(Side::Left) => (self.main, self.other),
            Some(Side::Right) => (self.other, self.main),
            None => (None, None),
        };
    }
}

/// EQ presets of the JBL Headphones app. Names are matched to the snoop log by time
/// (docs/WAVE-BEAM-2.md); each one replays the app's exact 21-frame sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqPreset {
    Off,
    Jazz,
    Vocal,
    Bass,
    Club,
    Studio,
    ExtremeBass,
}

impl EqPreset {
    pub const ALL: [EqPreset; 7] =
        [EqPreset::Off, EqPreset::Jazz, EqPreset::Vocal, EqPreset::Bass, EqPreset::Club, EqPreset::Studio, EqPreset::ExtremeBass];

    pub fn label(self) -> &'static str {
        match self {
            EqPreset::Off => "OFF",
            EqPreset::Jazz => "JAZZ",
            EqPreset::Vocal => "VOCAL",
            EqPreset::Bass => "BASS",
            EqPreset::Club => "CLUB",
            EqPreset::Studio => "STUDIO",
            EqPreset::ExtremeBass => "EXTREME BASS",
        }
    }

    /// The app's frames for this preset, back to back.
    fn frames(self) -> &'static [u8] {
        match self {
            EqPreset::Off => include_bytes!("../data/wave_beam_2/eq_off.bin"),
            EqPreset::Jazz => include_bytes!("../data/wave_beam_2/eq_jazz.bin"),
            EqPreset::Vocal => include_bytes!("../data/wave_beam_2/eq_vocal.bin"),
            EqPreset::Bass => include_bytes!("../data/wave_beam_2/eq_bass.bin"),
            EqPreset::Club => include_bytes!("../data/wave_beam_2/eq_club.bin"),
            EqPreset::Studio => include_bytes!("../data/wave_beam_2/eq_studio.bin"),
            EqPreset::ExtremeBass => include_bytes!("../data/wave_beam_2/eq_extreme_bass.bin"),
        }
    }

    /// The value this preset stores under key `0xEF00` (from its own `0x0A01` write).
    fn stored_curve(self) -> Vec<u8> {
        let mut buf = self.frames().to_vec();
        take_frames(&mut buf)
            .into_iter()
            .find(|f| f.id == ID_WRITE_KEY && f.payload.starts_with(&[0x00, 0xef]))
            .map(|f| f.payload[2..].to_vec())
            .unwrap_or_default()
    }

    fn from_curve(value: &[u8]) -> Option<EqPreset> {
        EqPreset::ALL.into_iter().find(|p| p.stored_curve() == value)
    }
}

/// The buds' EQ for the universal model: the JBL Headphones app's 10 bands, presets only for now
/// (custom bands are decoded but qtach doesn't write them yet: docs/WAVE-BEAM-2.md).
pub const EQ_SPEC: crate::eq::EqSpec = crate::eq::EqSpec {
    bands_hz: &[32.0, 64.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0],
    gain_min: -6.0,
    gain_max: 6.0,
    step: 0.5,
    presets: &["OFF", "JAZZ", "VOCAL", "BASS", "CLUB", "STUDIO", "EXTREME BASS"], // EqPreset::ALL order
    custom: false,
};

impl Buds {
    /// The stored EQ in the universal shape; None until the buds have been read.
    pub fn eq_state(&self) -> Option<crate::eq::EqState> {
        if self.eq.is_none() && self.eq_gains.is_none() {
            return None;
        }
        let preset = self.eq.and_then(|e| EqPreset::ALL.iter().position(|p| *p == e));
        Some(crate::eq::EqState {
            preset,
            name: preset.map_or("CUSTOM", |i| EQ_SPEC.presets[i]).to_string(),
            gains: self.eq_gains.map(|g| g.iter().map(|&v| v as f64 / 100.0).collect()).unwrap_or_default(),
        })
    }
}

/// Band gains of a stored EQ curve (key `0xEF00`): a 5-byte header, then 10 bands of
/// `flags u16 | freq i32 | gain i32 | freq i32 | q i32`, all in hundredths (docs/WAVE-BEAM-2.md).
pub fn decode_gains(curve: &[u8]) -> Option<[i16; 10]> {
    const HEADER: usize = 5;
    const BAND: usize = 18;
    if curve.len() != HEADER + 10 * BAND {
        return None;
    }
    let mut gains = [0i16; 10];
    for (i, g) in gains.iter_mut().enumerate() {
        let at = HEADER + i * BAND + 6;
        let v = i32::from_le_bytes(curve[at..at + 4].try_into().ok()?);
        *g = v.clamp(-2400, 2400) as i16;
    }
    Some(gains)
}

/// ANC modes, as the JBL app names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anc {
    Off,
    NoiseCancelling,
    TalkThru,
    Ambient,
}

impl Anc {
    pub const ALL: [Anc; 4] = [Anc::Off, Anc::NoiseCancelling, Anc::TalkThru, Anc::Ambient];

    /// The app's exact `0x0E06` frame for this mode (snoop log 2026-12-03 17:35–17:37).
    fn command(self) -> &'static [u8] {
        match self {
            Anc::NoiseCancelling => &[0x05, 0x5a, 0x07, 0x00, 0x06, 0x0e, 0x00, 0x0a, 0x01, 0x01, 0x01],
            Anc::TalkThru => &[0x05, 0x5a, 0x07, 0x00, 0x06, 0x0e, 0x00, 0x0a, 0x09, 0x04, 0x01],
            Anc::Ambient => &[0x05, 0x5a, 0x07, 0x00, 0x06, 0x0e, 0x00, 0x0a, 0x0a, 0x04, 0x01],
            Anc::Off => &[0x05, 0x5a, 0x05, 0x00, 0x06, 0x0e, 0x00, 0x0b, 0x01],
        }
    }

    /// From a `0x0E06` payload (the buds' response or report).
    fn decode(p: &[u8]) -> Option<Anc> {
        match p {
            [0x00, 0x0b, ..] => Some(Anc::Off),
            [0x00, 0x0a, 0x01, 0x01, ..] => Some(Anc::NoiseCancelling),
            [0x00, 0x0a, 0x09, 0x04, ..] => Some(Anc::TalkThru),
            [0x00, 0x0a, 0x0a, 0x04, ..] => Some(Anc::Ambient),
            _ => None,
        }
    }
}

const FRAME_START: u8 = 0x05;
const ID_STATUS: u16 = 0x0901;
const ID_ANC: u16 = 0x0E06;
/// The connected buds, pushed when one joins or leaves: `00 00 05 xx 03 05` with both,
/// `00 00 03 05` with one (the other is in the case). It doesn't say which side is which.
const ID_BUDS: u16 = 0x0D00;
/// The app's battery query (`0x0CD6 00`), byte for byte. The buds answer with their battery
/// reports, which refills the level of the bud that's still out.
const BATTERY_QUERY: &[u8] = &[0x05, 0x5a, 0x03, 0x00, 0xd6, 0x0c, 0x00];
/// The same query relayed to the other bud (`0x0D01 05 0c` + the frame above), as the app sends it
/// right after. Answer: `5d 0D01 05 0c 05 5d 05 00 d6 0c 00 00 PCT` = the other bud's battery.
const BATTERY_QUERY_OTHER: &[u8] = &[0x05, 0x5a, 0x0b, 0x00, 0x01, 0x0d, 0x05, 0x0c, 0x05, 0x5a, 0x03, 0x00, 0xd6, 0x0c, 0x00];
const ID_BATTERY: u16 = 0x0CD6;
const ID_RELAY: u16 = 0x0D01;
/// The main bud pushes its level every 20 s; the other bud's only comes when a bud joins, so ask
/// for both this often (two small frames).
const BATTERY_POLL: Duration = Duration::from_secs(60);
const SUB_BATTERY_MAIN: u8 = 0x65; // in every 20 s report
const SUB_BATTERY_OTHER: u8 = 0x66; // only when a bud joins
const ID_READ_KEY: u16 = 0x0A00;
const ID_WRITE_KEY: u16 = 0x0A01;
/// The app's read of key `0xEF00` (the stored EQ curve), byte for byte. Reply: `len u16` + value.
const EQ_QUERY: &[u8] = &[0x05, 0x5a, 0x06, 0x00, 0x00, 0x0a, 0x00, 0xef, 0xe8, 0x03];
/// The app's read of key `0xF2B5` (`0x0A00 b5 f2 e8 03`), byte for byte. Reply `05 00 00 SS 01 02 14`:
/// SS = side of the main bud, 1 left, 2 right (checked 2026-12-03 with each bud as main).
const SIDE_QUERY: &[u8] = &[0x05, 0x5a, 0x06, 0x00, 0x00, 0x0a, 0xb5, 0xf2, 0xe8, 0x03];

/// One frame: `05 | type | len u16 LE | id u16 LE | payload (len - 2)`.
#[derive(Debug, PartialEq, Eq)]
pub struct Frame {
    pub kind: u8,
    pub id: u16,
    pub payload: Vec<u8>,
}

/// Take every complete frame off the front of `buf`; a partial one stays for the next read.
/// Bytes that can't start a frame are dropped, so a bad byte can't stall the stream.
pub fn take_frames(buf: &mut Vec<u8>) -> Vec<Frame> {
    let mut out = vec![];
    loop {
        match buf.iter().position(|&b| b == FRAME_START) {
            Some(0) => {}
            Some(i) => {
                buf.drain(..i);
            }
            None => {
                buf.clear();
                return out;
            }
        }
        if buf.len() < 6 {
            return out;
        }
        let len = u16::from_le_bytes([buf[2], buf[3]]) as usize;
        if len < 2 {
            buf.drain(..1); // not a frame: resync on the next 05
            continue;
        }
        if buf.len() < 4 + len {
            return out;
        }
        let f: Vec<u8> = buf.drain(..4 + len).collect();
        out.push(Frame { kind: f[1], id: u16::from_le_bytes([f[4], f[5]]), payload: f[6..].to_vec() });
    }
}

/// The buds say only one of them is connected now.
fn one_bud_left(f: &Frame) -> bool {
    f.id == ID_BUDS && f.kind == 0x5d && f.payload.len() == 4
}

/// Fold a frame into `buds`. True when something changed.
pub fn apply(buds: &mut Buds, f: &Frame) -> bool {
    let before = *buds;
    if f.kind == 0x5a {
        return false; // our own command echoed back
    }
    let p = &f.payload;
    match f.id {
        ID_ANC => {
            if let Some(anc) = Anc::decode(p) {
                buds.anc = Some(anc);
            }
        }
        // A bud went into the case. Which one, and whether the main role moved, comes with the
        // side and battery queries the listener sends next.
        ID_BUDS if one_bud_left(f) => (buds.main, buds.other) = (None, None),
        // The EQ curve: length-prefixed, much longer than the side reply.
        ID_READ_KEY if p.len() > 7 && u16::from_le_bytes([p[0], p[1]]) as usize == p.len() - 2 => {
            if let Some(g) = decode_gains(&p[2..]) {
                buds.eq_gains = Some(g);
            }
            if let Some(eq) = EqPreset::from_curve(&p[2..]) {
                buds.eq = Some(eq);
            } else if p.len() > 100 {
                buds.eq = None; // a curve, but not one of the presets (custom)
            }
        }
        ID_READ_KEY if p.len() == 7 && p[..3] == [0x05, 0x00, 0x00] => {
            buds.main_side = match p[3] {
                1 => Some(Side::Left),
                2 => Some(Side::Right),
                _ => buds.main_side,
            }
        }
        // Battery answer: `00 00 PCT`, from the main bud.
        ID_BATTERY if f.kind == 0x5d && p.len() == 3 && p[..2] == [0, 0] => buds.main = Some(p[2].min(100)),
        // The other bud's answer, relayed: `05 0c` (or `05 0d`) + its frame.
        ID_RELAY if f.kind == 0x5d && p.len() > 2 => {
            let mut inner = p[2..].to_vec();
            if let Some(i) = take_frames(&mut inner).into_iter().next() {
                if i.kind == 0x5d && i.id == ID_BATTERY && i.payload.len() == 3 && i.payload[..2] == [0, 0] {
                    buds.other = Some(i.payload[2].min(100));
                }
            }
        }
        ID_STATUS if p.len() >= 4 => match p[0] {
            SUB_BATTERY_MAIN => buds.main = Some(p[3].min(100)),
            SUB_BATTERY_OTHER => buds.other = Some(p[3].min(100)),
            _ => {}
        },
        _ => {}
    }
    buds.sync();
    *buds != before
}

/// Listens on the buds' channel in a thread and reconnects when the buds drop it (they do when a
/// bud joins). Stops when dropped.
pub struct BudsWatcher {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    control: BudsControl,
}

/// Sends commands on the watcher's current connection. Cheap to clone.
#[derive(Clone, Default)]
pub struct BudsControl {
    fd: Arc<Mutex<Option<Arc<OwnedFd>>>>,
    /// IDs of `5b` responses seen by the listener, for `send_and_wait`.
    acks: Arc<(Mutex<VecDeque<u16>>, Condvar)>,
    /// One command sequence at a time.
    busy: Arc<Mutex<()>>,
}

const ACK_TIMEOUT: Duration = Duration::from_secs(3);

impl BudsControl {
    fn fd(&self) -> io::Result<Arc<OwnedFd>> {
        let fd = self.fd.lock().unwrap().clone();
        fd.ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "buds not connected"))
    }

    pub fn set_anc(&self, anc: Anc) -> io::Result<()> {
        let _busy = self.busy.lock().unwrap();
        info!("buds: set ANC {anc:?}");
        write_frame(&*self.fd()?, anc.command())
    }

    /// Replays the preset's frames like the app: each one waits for the buds' `5b` response
    /// with the same ID before the next goes out. Takes about 2 s.
    pub fn set_eq(&self, preset: EqPreset) -> io::Result<()> {
        let _busy = self.busy.lock().unwrap();
        info!("buds: set EQ {preset:?}");
        let mut buf = preset.frames().to_vec();
        let mut frames = vec![];
        while !buf.is_empty() {
            // take_frames parses; re-cut the raw bytes so they go out exactly as captured
            let len = 4 + u16::from_le_bytes([buf[2], buf[3]]) as usize;
            frames.push(buf.drain(..len).collect::<Vec<u8>>());
        }
        for f in &frames {
            let id = u16::from_le_bytes([f[4], f[5]]);
            self.send_and_wait(f, id)?;
        }
        write_frame(&*self.fd()?, EQ_QUERY) // the reply updates `Buds::eq`
    }

    fn send_and_wait(&self, frame: &[u8], id: u16) -> io::Result<()> {
        let (lock, cv) = &*self.acks;
        lock.lock().unwrap().clear();
        write_frame(&*self.fd()?, frame)?;
        let acks = lock.lock().unwrap();
        let (acks, t) = cv.wait_timeout_while(acks, ACK_TIMEOUT, |a| !a.contains(&id)).unwrap();
        if t.timed_out() && !acks.contains(&id) {
            return Err(io::Error::new(io::ErrorKind::TimedOut, format!("no response to {id:#06x}")));
        }
        Ok(())
    }
}

fn write_frame(fd: &OwnedFd, frame: &[u8]) -> io::Result<()> {
    // SAFETY: valid fd and buffer. The longest frame is 432 bytes, well under the RFCOMM MTU.
    let n = unsafe { libc::write(fd.as_raw_fd(), frame.as_ptr().cast(), frame.len()) };
    match n {
        n if n < 0 => Err(io::Error::last_os_error()),
        n if n as usize != frame.len() => Err(io::Error::new(io::ErrorKind::WriteZero, "short write")),
        _ => Ok(()),
    }
}

impl BudsWatcher {
    /// `address`: "00:11:22:33:44:55". `on_change` gets the levels whenever one changes. They are
    /// kept across reconnects: the buds drop the channel right after reporting the other bud,
    /// and only report it again when a bud joins.
    pub fn start(address: &str, channel: u8, on_change: impl Fn(Buds) + Send + 'static) -> io::Result<BudsWatcher> {
        let addr = parse_address(address).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "bad address"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let control = BudsControl::default();
        let (s, c) = (stop.clone(), control.clone());
        let thread = std::thread::Builder::new()
            .name("qtach-buds".into())
            .spawn(move || run(addr, channel, &s, &c, &on_change))?;
        Ok(BudsWatcher { stop, thread: Some(thread), control })
    }

    pub fn control(&self) -> BudsControl {
        self.control.clone()
    }
}

impl Drop for BudsWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join(); // reads poll with a 500 ms timeout, so this is quick
        }
    }
}

fn run(addr: [u8; 6], channel: u8, stop: &AtomicBool, control: &BudsControl, on_change: &dyn Fn(Buds)) {
    let mut buds = Buds::default();
    while !stop.load(Ordering::SeqCst) {
        match connect(addr, channel) {
            Ok(fd) => {
                info!("buds: listening on RFCOMM {channel}");
                let fd = Arc::new(fd);
                *control.fd.lock().unwrap() = Some(fd.clone());
                buds.online = true;
                buds.taken = false;
                on_change(buds);
                if let Err(e) = listen(&fd, stop, &mut buds, control, on_change) {
                    info!("buds: channel closed: {e}");
                }
                *control.fd.lock().unwrap() = None;
                buds.online = false;
                on_change(buds);
                sleep_unless_stopped(stop, Duration::from_secs(1));
            }
            Err(e) => {
                debug!("buds: connect RFCOMM {channel}: {e}");
                let taken = e.kind() == io::ErrorKind::ConnectionRefused;
                if taken != buds.taken {
                    if taken {
                        info!("buds: control channel in use by another device");
                    }
                    buds.taken = taken;
                    on_change(buds);
                }
                sleep_unless_stopped(stop, Duration::from_secs(if taken { 5 } else { 10 }));
            }
        }
    }
}

fn listen(
    fd: &OwnedFd,
    stop: &AtomicBool,
    buds: &mut Buds,
    control: &BudsControl,
    on_change: &dyn Fn(Buds),
) -> io::Result<()> {
    let mut buf = Vec::new();
    write_frame(fd, SIDE_QUERY)?;
    write_frame(fd, EQ_QUERY)?;
    // Battery queries wait while a preset is being sent: their responses would be taken as its acks.
    let mut battery_due = Some(Instant::now());
    let mut chunk = [0u8; 512];
    while !stop.load(Ordering::SeqCst) {
        let mut pfd = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd.
        let r = unsafe { libc::poll(&mut pfd, 1, 500) };
        if r < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if battery_due.is_some_and(|t| Instant::now() >= t) {
            if let Ok(_idle) = control.busy.try_lock() {
                debug!("buds: asking both buds for their battery");
                write_frame(fd, BATTERY_QUERY)?;
                write_frame(fd, BATTERY_QUERY_OTHER)?;
                battery_due = Some(Instant::now() + BATTERY_POLL);
            }
        }
        if r == 0 {
            continue;
        }
        // SAFETY: valid fd and buffer.
        let n = unsafe { libc::read(fd.as_raw_fd(), chunk.as_mut_ptr().cast(), chunk.len()) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "closed by the buds"));
        }
        buf.extend_from_slice(&chunk[..n as usize]);
        let (mut changed, mut side) = (false, false);
        for f in take_frames(&mut buf) {
            debug!("buds: {:02x} {:04x} {:02x?}", f.kind, f.id, f.payload);
            changed |= apply(buds, &f);
            if f.kind == 0x5b {
                let (lock, cv) = &*control.acks;
                lock.lock().unwrap().push_back(f.id);
                cv.notify_all();
            }
            // a bud joined or left: the main may have moved, and the levels need refilling
            side |= f.id == ID_BUDS && f.kind == 0x5d;
        }
        if changed {
            on_change(*buds);
        }
        if side {
            write_frame(fd, SIDE_QUERY)?;
            battery_due = Some(Instant::now() + Duration::from_millis(300)); // after the side answer
        }
    }
    Ok(())
}

fn sleep_unless_stopped(stop: &AtomicBool, d: Duration) {
    let step = Duration::from_millis(250);
    let mut left = d;
    while !left.is_zero() && !stop.load(Ordering::SeqCst) {
        let s = left.min(step);
        std::thread::sleep(s);
        left -= s;
    }
}

/// "00:11:22:33:44:55" -> bytes in display order.
fn parse_address(s: &str) -> Option<[u8; 6]> {
    let parts: Vec<u8> = s.split(':').map(|p| u8::from_str_radix(p, 16)).collect::<Result<_, _>>().ok()?;
    parts.try_into().ok()
}

const AF_BLUETOOTH: libc::c_int = 31;
const BTPROTO_RFCOMM: libc::c_int = 3;

/// struct sockaddr_rc from <bluetooth/rfcomm.h>; bdaddr is stored least significant byte first.
#[repr(C)]
struct SockaddrRc {
    family: libc::sa_family_t,
    bdaddr: [u8; 6],
    channel: u8,
}

fn connect(addr: [u8; 6], channel: u8) -> io::Result<OwnedFd> {
    // SAFETY: plain socket(2) call.
    let raw = unsafe { libc::socket(AF_BLUETOOTH, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, BTPROTO_RFCOMM) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: raw is a fresh, owned fd.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let mut bdaddr = addr;
    bdaddr.reverse();
    let sa = SockaddrRc { family: AF_BLUETOOTH as libc::sa_family_t, bdaddr, channel };
    // SAFETY: sa is a valid sockaddr_rc and the length matches it.
    let r = unsafe {
        libc::connect(
            fd.as_raw_fd(),
            (&sa as *const SockaddrRc).cast(),
            std::mem::size_of::<SockaddrRc>() as libc::socklen_t,
        )
    };
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

#[cfg(test)]
mod tests {
    #[test]
    fn eq_spec_matches_the_presets() {
        let labels: Vec<&str> = EqPreset::ALL.iter().map(|p| p.label()).collect();
        assert_eq!(labels, EQ_SPEC.presets);
        let mut b = Buds::default();
        assert_eq!(b.eq_state(), None);
        b.eq = Some(EqPreset::Club);
        b.eq_gains = Some([150, 0, 0, 0, 0, 0, 0, 0, 0, -50]);
        let s = b.eq_state().unwrap();
        assert_eq!((s.preset, s.name.as_str(), s.gains[0], s.gains[9]), (Some(4), "CLUB", 1.5, -0.5));
        assert_eq!(EQ_SPEC.snap(7.0), 6.0);
        assert_eq!(EQ_SPEC.snap(1.3), 1.5);
    }

    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }

    #[test]
    fn frames_from_capture() {
        // Two frames in one read, as captured 2026-12-03 17:10:19.
        let mut buf = hex("05 5d 05 00 d6 0c 00 00 64 05 5c 06 00 01 09 65 00 00 64");
        let f = take_frames(&mut buf);
        assert_eq!(f.len(), 2);
        assert_eq!((f[0].kind, f[0].id, f[0].payload.clone()), (0x5d, 0x0cd6, vec![0, 0, 0x64]));
        assert_eq!((f[1].kind, f[1].id, f[1].payload.clone()), (0x5c, 0x0901, vec![0x65, 0, 0, 0x64]));
        assert!(buf.is_empty());
    }

    #[test]
    fn partial_frame_waits_and_junk_is_skipped() {
        let mut buf = hex("ff 05 5c 06 00 01 09 66");
        assert!(take_frames(&mut buf).is_empty());
        assert_eq!(buf[0], 0x05); // junk dropped, partial frame kept
        buf.extend(hex("00 00 50"));
        let f = take_frames(&mut buf);
        assert_eq!(f[0].payload, vec![0x66, 0, 0, 0x50]);
    }

    fn feed(b: &mut Buds, frames: &str) {
        let mut buf = hex(frames);
        for f in take_frames(&mut buf) {
            apply(b, &f);
        }
    }

    #[test]
    fn levels_follow_the_main_side() {
        // Right is main (app capture 17:43), left joins with 80 %.
        let mut b = Buds::default();
        feed(&mut b, "05 5b 09 00 00 0a 05 00 00 02 01 02 14 05 5c 06 00 01 09 65 00 00 64 05 5c 06 00 01 09 66 00 00 50");
        assert_eq!((b.left, b.right), (Some(80), Some(100)));
        // Right goes in the case: both forgotten until the queries answer.
        feed(&mut b, "05 5d 06 00 00 0d 00 00 03 05");
        assert_eq!((b.left, b.right), (None, None));
        // Left is main now (checked 18:08) and reports as 0x65.
        feed(&mut b, "05 5b 09 00 00 0a 05 00 00 01 01 02 14 05 5c 06 00 01 09 65 00 00 50");
        assert_eq!((b.left, b.right), (Some(80), None));
    }

    #[test]
    fn battery_answers_from_both_buds() {
        let mut b = Buds::default();
        // side: left is main; direct answer = main, relayed answer = other (app capture 17:34:33)
        feed(&mut b, "05 5b 09 00 00 0a 05 00 00 01 01 02 14 05 5d 05 00 d6 0c 00 00 5a \
                      05 5d 0d 00 01 0d 05 0c 05 5d 05 00 d6 0c 00 00 64");
        assert_eq!((b.left, b.right), (Some(90), Some(100)));
        let mut buf = BATTERY_QUERY_OTHER.to_vec();
        let f = take_frames(&mut buf);
        assert_eq!((f[0].id, f[0].payload.clone()), (0x0d01, vec![0x05, 0x0c, 0x05, 0x5a, 0x03, 0x00, 0xd6, 0x0c, 0x00]));
    }

    #[test]
    fn levels_wait_for_the_side() {
        let mut b = Buds::default();
        feed(&mut b, "05 5c 06 00 01 09 65 00 00 64");
        assert_eq!((b.left, b.right), (None, None));
        feed(&mut b, "05 5b 09 00 00 0a 05 00 00 02 01 02 14");
        assert_eq!(b.right, Some(100));
    }

    #[test]
    fn queries_are_the_apps_frames() {
        let mut buf = SIDE_QUERY.to_vec();
        let f = take_frames(&mut buf);
        assert_eq!((f[0].kind, f[0].id, f[0].payload.clone()), (0x5a, 0x0a00, vec![0xb5, 0xf2, 0xe8, 0x03]));
        let mut buf = BATTERY_QUERY.to_vec();
        let f = take_frames(&mut buf);
        assert_eq!((f[0].kind, f[0].id, f[0].payload.clone()), (0x5a, 0x0cd6, vec![0x00]));
    }

    #[test]
    fn eq_presets_are_whole_app_sequences() {
        for p in EqPreset::ALL {
            let mut buf = p.frames().to_vec();
            let f = take_frames(&mut buf);
            assert!(buf.is_empty(), "{p:?}: trailing bytes");
            assert_eq!(f.len(), 21, "{p:?}");
            assert!(f.iter().all(|f| f.kind == 0x5a), "{p:?}: only commands");
            assert_eq!(f[0].id, 0x0e2b);
            assert!(!p.stored_curve().is_empty(), "{p:?}: no EF00 write");
        }
        // Each preset stores a different curve, so the read-back identifies it.
        let curves: std::collections::HashSet<_> = EqPreset::ALL.iter().map(|p| p.stored_curve()).collect();
        assert_eq!(curves.len(), EqPreset::ALL.len());
    }

    #[test]
    fn eq_read_back_identifies_the_preset() {
        let curve = EqPreset::Club.stored_curve();
        let mut payload = (curve.len() as u16).to_le_bytes().to_vec();
        payload.extend(&curve);
        let mut frame = vec![0x05, 0x5b];
        frame.extend(((payload.len() + 2) as u16).to_le_bytes());
        frame.extend([0x00, 0x0a]);
        frame.extend(&payload);
        let mut b = Buds::default();
        assert!(apply(&mut b, &take_frames(&mut frame)[0]));
        assert_eq!(b.eq, Some(EqPreset::Club));
        assert_eq!(b.eq_gains, Some([200, 150, 100, 0, 0, 0, 0, 100, 100, 200]));
    }

    #[test]
    fn gains_of_every_preset() {
        assert_eq!(decode_gains(&EqPreset::Studio.stored_curve()), Some([-200, -100, -100, -50, 0, 0, 0, 0, 0, 0]));
        assert_eq!(decode_gains(&EqPreset::Off.stored_curve()), Some([0; 10]));
        assert_eq!(decode_gains(&[0; 20]), None);
    }

    #[test]
    fn anc_commands_match_the_app() {
        // Each command parses as a valid frame whose payload decodes back to the same mode.
        for anc in Anc::ALL {
            let mut buf = anc.command().to_vec();
            let f = take_frames(&mut buf);
            assert_eq!((f.len(), f[0].kind, f[0].id), (1, 0x5a, 0x0e06));
            assert_eq!(Anc::decode(&f[0].payload), Some(anc));
        }
    }

    #[test]
    fn anc_state_from_responses() {
        let mut b = Buds::default();
        // As captured: the buds' 5b responses for ambient, then off.
        let mut buf = hex("05 5b 08 00 06 0e 00 0a 0a 04 01 00 05 5b 09 00 06 0e 00 0b 01 00 00 00 00");
        let f = take_frames(&mut buf);
        assert!(apply(&mut b, &f[0]));
        assert_eq!(b.anc, Some(Anc::Ambient));
        assert!(apply(&mut b, &f[1]));
        assert_eq!(b.anc, Some(Anc::Off));
        // Our own command echoed back (5a) is not a state report.
        let mut buf = Anc::NoiseCancelling.command().to_vec();
        assert!(!apply(&mut b, &take_frames(&mut buf)[0]));
    }



    #[test]
    fn address() {
        assert_eq!(parse_address("00:11:22:33:44:55"), Some([0x00, 0x11, 0x22, 0x33, 0x44, 0x55]));
        assert_eq!(parse_address("C4:A9"), None);
    }

    #[test]
    fn sockaddr_rc_size_matches_c() {
        assert_eq!(std::mem::size_of::<SockaddrRc>(), 10);
    }
}
