"""Wire format of the JBL Quantum vendor protocol (HID reports 0x86 / 0x88).

Every message travels in 64-byte HID reports:

    report  00  DD  op  00  nparts  part  len_lo len_hi  payload[len]

  report: 0x88 = feature report, host -> headset
          0x86 = input report, headset -> host
  nparts/part: messages longer than one report are split into 55-byte chunks (the last one
               shorter); payloads are concatenated. Both directions do this (EQ: 3 and 16 parts).

Payloads:
  request GET        cmd(2)
  request SET        cmd(2) dlen(2) data
  request KEEPALIVE  cmd(2)                      (cmd 0x0043, once a second)
  reply GET / NOTIFY status(2) cmd(2) dlen(2) data
  reply SET          status(2)

All multi-byte integers are little-endian. See docs/PROTOCOL.md for the command table.
"""
from __future__ import annotations

import struct
from dataclasses import dataclass
from enum import IntEnum

REPORT_LEN = 64
REQUEST_REPORT = 0x88
REPLY_REPORT = 0x86
MAGIC = 0xDD
_HEADER_LEN = 9
_MAX_PART_PAYLOAD = REPORT_LEN - _HEADER_LEN


class Op(IntEnum):
    GET = 0x01
    SET = 0x02
    NOTIFY = 0x03  # pushed by the headset without a request
    KEEPALIVE = 0x04


@dataclass(frozen=True)
class Frame:
    """One complete message from the headset (multi-part messages already joined)."""

    op: int
    status: int
    cmd: int | None  # None for replies that carry only a status (SET acks)
    data: bytes
    raw: bytes  # joined payload, for debugging and reverse engineering

    @property
    def ok(self) -> bool:
        return self.status == 0

    def __str__(self) -> str:
        op = Op(self.op).name if self.op in Op._value2member_map_ else f"op{self.op:02x}"
        cmd = "----" if self.cmd is None else f"{self.cmd:04x}"
        return f"{op:<9} cmd={cmd} status={self.status:04x} data={self.data.hex(' ') or '-'}"


def encode_parts(op: Op, cmd: int, data: bytes | None = None) -> list:
    """Build the 64-byte feature reports for one request, split like QuantumENGINE does:
    full 55-byte chunks, the last one shorter (e.g. EQ coefficients: 862 bytes in 16 parts)."""
    payload = struct.pack("<H", cmd)
    if data is not None:
        payload += struct.pack("<H", len(data)) + data
    chunks = [payload[i:i + _MAX_PART_PAYLOAD] for i in range(0, len(payload), _MAX_PART_PAYLOAD)]
    if len(chunks) > 0xFF:
        raise ValueError(f"request too long: {len(payload)} bytes")
    reports = []
    for i, chunk in enumerate(chunks):
        header = bytes([REQUEST_REPORT, 0x00, MAGIC, op, 0x00, len(chunks), i]) + struct.pack("<H", len(chunk))
        reports.append((header + chunk).ljust(REPORT_LEN, b"\0"))
    return reports


def encode(op: Op, cmd: int, data: bytes | None = None) -> bytes:
    """Build the 64-byte feature report for a request that fits in one report."""
    reports = encode_parts(op, cmd, data)
    if len(reports) != 1:
        raise ValueError("request needs several reports: use encode_parts()")
    return reports[0]


def decode_payload(op: int, payload: bytes) -> Frame | None:
    if len(payload) < 2:
        return None
    status = struct.unpack_from("<H", payload)[0]
    if len(payload) < 6:
        return Frame(op, status, None, b"", payload)
    cmd, dlen = struct.unpack_from("<HH", payload, 2)
    return Frame(op, status, cmd, payload[6:6 + dlen], payload)


class Reassembler:
    """Feed raw input reports; returns a Frame when a message is complete."""

    def __init__(self) -> None:
        self._op: int | None = None
        self._parts: list[bytes] = []

    def feed(self, report: bytes) -> Frame | None:
        if len(report) < _HEADER_LEN or report[0] != REPLY_REPORT or report[2] != MAGIC:
            return None
        op, nparts, part = report[3], report[5], report[6]
        length = struct.unpack_from("<H", report, 7)[0]
        chunk = report[_HEADER_LEN:_HEADER_LEN + length]

        if nparts <= 1:
            return decode_payload(op, chunk)
        if part == 0:
            self._op, self._parts = op, []
        if op != self._op or part != len(self._parts):
            self._op, self._parts = None, []  # lost a part: drop the message
            return None
        self._parts.append(chunk)
        if len(self._parts) < nparts:
            return None
        payload = b"".join(self._parts)
        self._op, self._parts = None, []
        return decode_payload(op, payload)
