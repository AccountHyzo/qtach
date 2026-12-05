//! Linux hidraw transport for the dongle (0ecb:2125) or the headset over its USB-C cable (0ecb:2126).

use std::fs;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::protocol::{Report, REPORT_LEN};

pub const VID: u16 = 0x0ECB;
/// Dongle first, then the headset over its cable: when both are connected the dongle is used.
pub const PIDS: [u16; 2] = [0x2125, 0x2126];
/// The vendor HID interface number changes between plugs (3 or 5), so the node is identified by
/// its report descriptor: "Usage Page (0xFF12)" holds reports 0x86/0x87/0x88.
const VENDOR_PAGE: &[u8] = &[0x06, 0x12, 0xff];

pub fn find_device() -> Option<PathBuf> {
    let mut nodes: Vec<PathBuf> = fs::read_dir("/sys/class/hidraw").ok()?.flatten().map(|e| e.path()).collect();
    nodes.sort();
    for pid in PIDS {
        let id = format!("HID_ID=0003:{:08X}:{:08X}", VID as u32, pid as u32);
        for node in &nodes {
            let dev = node.join("device");
            let Ok(uevent) = fs::read_to_string(dev.join("uevent")) else { continue };
            if !uevent.to_uppercase().contains(&id) {
                continue;
            }
            let Ok(desc) = fs::read(dev.join("report_descriptor")) else { continue };
            if desc.windows(VENDOR_PAGE.len()).any(|w| w == VENDOR_PAGE) {
                return Some(Path::new("/dev").join(node.file_name()?));
            }
        }
    }
    None
}

pub struct Hidraw {
    pub path: PathBuf,
    fd: OwnedFd,
}

/// _IOWR('H', 0x06, len): HIDIOCSFEATURE
const fn hidiocsfeature(len: usize) -> libc::c_ulong {
    ((3u32 << 30) | ((len as u32) << 16) | ((b'H' as u32) << 8) | 0x06) as libc::c_ulong
}

impl Hidraw {
    pub fn open(path: &Path) -> io::Result<Hidraw> {
        let f = fs::OpenOptions::new().read(true).write(true).open(path)?; // O_CLOEXEC by default
        Ok(Hidraw { path: path.to_path_buf(), fd: f.into() })
    }

    pub fn send_feature(&self, report: &Report) -> io::Result<()> {
        let mut buf = *report;
        // SAFETY: valid fd, buffer of exactly REPORT_LEN bytes as encoded in the request number.
        let r = unsafe { libc::ioctl(self.fd.as_raw_fd(), hidiocsfeature(REPORT_LEN), buf.as_mut_ptr()) };
        if r < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Wait up to `timeout` for an input report. Ok(None) on timeout; Err when the dongle is gone.
    pub fn read_timeout(&self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        let mut pfd = libc::pollfd { fd: self.fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd.
        let r = unsafe { libc::poll(&mut pfd, 1, timeout.as_millis().min(i32::MAX as u128) as i32) };
        if r < 0 {
            let e = io::Error::last_os_error();
            return if e.kind() == io::ErrorKind::Interrupted { Ok(None) } else { Err(e) };
        }
        if r == 0 {
            return Ok(None);
        }
        if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 && pfd.revents & libc::POLLIN == 0 {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "dongle gone"));
        }
        let mut buf = [0u8; REPORT_LEN];
        // SAFETY: valid fd and buffer.
        let n = unsafe { libc::read(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
        match n {
            n if n < 0 => Err(io::Error::last_os_error()),
            0 => Err(io::Error::new(io::ErrorKind::UnexpectedEof, "end of file")),
            n => Ok(Some(buf[..n as usize].to_vec())),
        }
    }
}
