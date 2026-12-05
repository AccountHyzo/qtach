//! Wire format of the JBL Quantum vendor protocol (HID reports 0x86 / 0x88).
//!
//! ```text
//! report  00  DD  op  00  nparts  part  len_lo len_hi  payload[len]
//! ```
//! 0x88 = feature report host -> headset, 0x86 = input report headset -> host. Messages longer than
//! one report are split into 55-byte chunks. Payloads: GET `cmd(2)`, SET `cmd(2) dlen(2) data`,
//! KEEPALIVE `cmd(2)`; replies `status(2) cmd(2) dlen(2) data`, SET ack `status(2)`. Little-endian.

use std::fmt;

pub const REPORT_LEN: usize = 64;
pub const REQUEST_REPORT: u8 = 0x88;
pub const REPLY_REPORT: u8 = 0x86;
pub const MAGIC: u8 = 0xDD;
const HEADER_LEN: usize = 9;
const MAX_PART_PAYLOAD: usize = REPORT_LEN - HEADER_LEN;

pub type Report = [u8; REPORT_LEN];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Op {
    Get = 0x01,
    Set = 0x02,
    /// Pushed by the headset without a request.
    Notify = 0x03,
    Keepalive = 0x04,
}

impl Op {
    pub fn from_u8(v: u8) -> Option<Op> {
        match v {
            1 => Some(Op::Get),
            2 => Some(Op::Set),
            3 => Some(Op::Notify),
            4 => Some(Op::Keepalive),
            _ => None,
        }
    }
}

/// One complete message from the headset (multi-part messages already joined).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub op: u8,
    pub status: u16,
    /// None for replies that carry only a status (SET acks).
    pub cmd: Option<u16>,
    pub data: Vec<u8>,
    /// Joined payload, for debugging.
    pub raw: Vec<u8>,
}

impl Frame {
    pub fn ok(&self) -> bool {
        self.status == 0
    }
    pub fn is(&self, op: Op, cmd: u16) -> bool {
        self.op == op as u8 && self.cmd == Some(cmd)
    }
}

pub fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
}

impl fmt::Display for Frame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let op = match Op::from_u8(self.op) {
            Some(Op::Get) => "GET".to_string(),
            Some(Op::Set) => "SET".to_string(),
            Some(Op::Notify) => "NOTIFY".to_string(),
            Some(Op::Keepalive) => "KEEPALIVE".to_string(),
            None => format!("op{:02x}", self.op),
        };
        let cmd = self.cmd.map_or("----".to_string(), |c| format!("{c:04x}"));
        let data = if self.data.is_empty() { "-".to_string() } else { hex(&self.data) };
        write!(f, "{op:<9} cmd={cmd} status={:04x} data={data}", self.status)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct TooLong(pub usize);

impl fmt::Display for TooLong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "request too long: {} bytes", self.0)
    }
}

/// The 64-byte feature reports for one request, split like QuantumENGINE does: full 55-byte
/// chunks, the last one shorter (EQ coefficients: 862 bytes in 16 parts).
pub fn encode_parts(op: Op, cmd: u16, data: Option<&[u8]>) -> Result<Vec<Report>, TooLong> {
    let mut payload = cmd.to_le_bytes().to_vec();
    if let Some(d) = data {
        payload.extend_from_slice(&(d.len() as u16).to_le_bytes());
        payload.extend_from_slice(d);
    }
    let chunks: Vec<&[u8]> = payload.chunks(MAX_PART_PAYLOAD).collect();
    if chunks.len() > 0xFF {
        return Err(TooLong(payload.len()));
    }
    Ok(chunks
        .iter()
        .enumerate()
        .map(|(i, chunk)| {
            let mut r = [0u8; REPORT_LEN];
            r[..7].copy_from_slice(&[REQUEST_REPORT, 0, MAGIC, op as u8, 0, chunks.len() as u8, i as u8]);
            r[7..9].copy_from_slice(&(chunk.len() as u16).to_le_bytes());
            r[HEADER_LEN..HEADER_LEN + chunk.len()].copy_from_slice(chunk);
            r
        })
        .collect())
}

/// The report for a request that fits in one report (GET, KEEPALIVE, short SETs).
pub fn encode(op: Op, cmd: u16, data: Option<&[u8]>) -> Report {
    let parts = encode_parts(op, cmd, data).expect("short request");
    assert_eq!(parts.len(), 1, "request needs several reports: use encode_parts()");
    parts[0]
}

pub fn decode_payload(op: u8, payload: &[u8]) -> Option<Frame> {
    if payload.len() < 2 {
        return None;
    }
    let status = u16::from_le_bytes([payload[0], payload[1]]);
    if payload.len() < 6 {
        return Some(Frame { op, status, cmd: None, data: vec![], raw: payload.to_vec() });
    }
    let cmd = u16::from_le_bytes([payload[2], payload[3]]);
    let dlen = u16::from_le_bytes([payload[4], payload[5]]) as usize;
    let data = payload[6..payload.len().min(6 + dlen)].to_vec();
    Some(Frame { op, status, cmd: Some(cmd), data, raw: payload.to_vec() })
}

/// Feed raw input reports; returns a Frame when a message is complete.
#[derive(Default)]
pub struct Reassembler {
    op: Option<u8>,
    parts: Vec<Vec<u8>>,
}

impl Reassembler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, report: &[u8]) -> Option<Frame> {
        if report.len() < HEADER_LEN || report[0] != REPLY_REPORT || report[2] != MAGIC {
            return None;
        }
        let (op, nparts, part) = (report[3], report[5], report[6] as usize);
        let len = u16::from_le_bytes([report[7], report[8]]) as usize;
        let chunk = &report[HEADER_LEN..report.len().min(HEADER_LEN + len)];
        if nparts <= 1 {
            return decode_payload(op, chunk);
        }
        if part == 0 {
            self.op = Some(op);
            self.parts.clear();
        }
        if self.op != Some(op) || part != self.parts.len() {
            self.op = None; // lost a part: drop the message
            self.parts.clear();
            return None;
        }
        self.parts.push(chunk.to_vec());
        if self.parts.len() < nparts as usize {
            return None;
        }
        let payload = self.parts.concat();
        self.op = None;
        self.parts.clear();
        decode_payload(op, &payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(h: &str) -> Vec<u8> {
        let mut r: Vec<u8> = h.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect();
        r.resize(REPORT_LEN, 0);
        r
    }
    fn bytes(h: &str) -> Vec<u8> {
        h.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }

    #[test]
    fn get_battery_matches_capture() {
        assert_eq!(encode(Op::Get, 0x000D, None)[..11], bytes("88 00 dd 01 00 01 00 02 00 0d 00")[..]);
    }
    #[test]
    fn keepalive_matches_capture() {
        assert_eq!(encode(Op::Keepalive, 0x0043, None)[..11], bytes("88 00 dd 04 00 01 00 02 00 43 00")[..]);
    }
    #[test]
    fn set_matches_capture() {
        assert_eq!(encode(Op::Set, 0x0E01, Some(&[0xff]))[..14], bytes("88 00 dd 02 00 01 00 05 00 01 0e 01 00 ff")[..]);
    }
    #[test]
    fn sidetone_set_matches_capture() {
        assert_eq!(encode(Op::Set, 0x0023, Some(&[0x81]))[..14], bytes("88 00 dd 02 00 01 00 05 00 23 00 01 00 81")[..]);
    }
    #[test]
    fn battery_reply_and_notify() {
        let f = Reassembler::new().feed(&report("86 00 dd 01 00 01 00 07 00 00 00 0d 00 01 00 5a")).unwrap();
        assert_eq!((f.op, f.status, f.cmd, f.data.clone()), (1, 0, Some(0x000D), vec![0x5a]));
        let f = Reassembler::new().feed(&report("86 00 dd 03 00 01 00 07 00 00 00 0d 00 01 00 5b")).unwrap();
        assert!(f.is(Op::Notify, 0x000D));
    }
    #[test]
    fn battery_charging_bit() {
        use crate::commands::decode_battery;
        assert_eq!(decode_battery(&[0x5a]), Some((90, false)));
        assert_eq!(decode_battery(&[0xc3]), Some((67, true))); // read as "195%" over USB-C
        assert_eq!(decode_battery(&[]), None);
    }
    #[test]
    fn set_ack_has_no_cmd() {
        let f = Reassembler::new().feed(&report("86 00 dd 02 00 01 00 02 00 00 00")).unwrap();
        assert_eq!((f.op, f.cmd, f.ok()), (2, None, true));
    }
    #[test]
    fn multipart_roundtrip_and_interleave() {
        // A 3-part NOTIFY with a single-part report in between still reassembles.
        let data: Vec<u8> = (0..130u8).collect();
        let mut payload = vec![0, 0, 0x02, 0x0e];
        payload.extend_from_slice(&(data.len() as u16).to_le_bytes());
        payload.extend_from_slice(&data);
        let chunks: Vec<&[u8]> = payload.chunks(55).collect();
        let mut r = Reassembler::new();
        let mut out = None;
        for (i, c) in chunks.iter().enumerate() {
            let mut rep = vec![0x86, 0, 0xdd, 3, 0, chunks.len() as u8, i as u8, c.len() as u8, 0];
            rep.extend_from_slice(c);
            rep.resize(64, 0);
            if i == 1 {
                assert!(r.feed(&report("86 00 dd 01 00 01 00 07 00 00 00 0d 00 01 00 5a")).is_some());
            }
            out = r.feed(&rep);
        }
        let f = out.unwrap();
        assert_eq!((f.cmd, f.data), (Some(0x0E02), data));
    }
    #[test]
    fn long_set_is_split_in_55_byte_chunks() {
        let parts = encode_parts(Op::Set, 0x0E7F, Some(&[0u8; 858])).unwrap();
        assert_eq!(parts.len(), 16);
        assert_eq!(parts[0][7], 55);
        assert_eq!(parts[15][5..7], [16, 15]);
    }
}
