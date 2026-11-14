//! COBS framing, CRC-16 and the 8-byte frame header (spec §2).

use thiserror::Error;

pub const PROTO_VERSION: u8 = 1;
pub const HEADER_LEN: usize = 8;
pub const MAX_PAYLOAD: usize = 244;

#[derive(Debug, Error, PartialEq, Eq, Clone)]
pub enum FrameError {
    #[error("bad COBS encoding")]
    BadCobs,
    #[error("frame too short")]
    TooShort,
    #[error("crc mismatch")]
    BadCrc,
    #[error("length field inconsistent with frame size")]
    BadLength,
    #[error("unsupported protocol version {0}")]
    BadVersion(u8),
    #[error("unknown frame kind {0}")]
    BadKind(u8),
    #[error("payload too large ({0} > {MAX_PAYLOAD})")]
    PayloadTooLarge(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Request = 0,
    Response = 1,
    Event = 2,
}

impl Kind {
    fn from_u8(v: u8) -> Result<Self, FrameError> {
        match v {
            0 => Ok(Kind::Request),
            1 => Ok(Kind::Response),
            2 => Ok(Kind::Event),
            x => Err(FrameError::BadKind(x)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: Kind,
    pub msg: u16,
    pub seq: u16,
    pub payload: Vec<u8>,
}

/// CRC-16/CCITT-FALSE.
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

/// COBS-encode `input` (no trailing delimiter).
pub fn cobs_encode(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() + input.len() / 254 + 2);
    out.push(0); // placeholder for first code
    let mut code_idx = 0usize;
    let mut code: u8 = 1;
    for &b in input {
        if b == 0 {
            out[code_idx] = code;
            code_idx = out.len();
            out.push(0);
            code = 1;
        } else {
            out.push(b);
            code += 1;
            if code == 0xFF {
                out[code_idx] = code;
                code_idx = out.len();
                out.push(0);
                code = 1;
            }
        }
    }
    out[code_idx] = code;
    out
}

/// COBS-decode (input excludes the trailing delimiter).
pub fn cobs_decode(input: &[u8]) -> Result<Vec<u8>, FrameError> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let code = input[i] as usize;
        if code == 0 {
            return Err(FrameError::BadCobs);
        }
        i += 1;
        let end = i + code - 1;
        if end > input.len() {
            return Err(FrameError::BadCobs);
        }
        out.extend_from_slice(&input[i..end]);
        i = end;
        if code != 0xFF && i < input.len() {
            out.push(0);
        }
    }
    Ok(out)
}

/// Encode a frame to wire bytes: COBS(frame) followed by the 0x00 delimiter.
pub fn encode(frame: &Frame) -> Result<Vec<u8>, FrameError> {
    if frame.payload.len() > MAX_PAYLOAD {
        return Err(FrameError::PayloadTooLarge(frame.payload.len()));
    }
    let mut raw = Vec::with_capacity(HEADER_LEN + frame.payload.len() + 2);
    raw.push(PROTO_VERSION);
    raw.push(frame.kind as u8);
    raw.extend_from_slice(&frame.msg.to_le_bytes());
    raw.extend_from_slice(&frame.seq.to_le_bytes());
    raw.extend_from_slice(&(frame.payload.len() as u16).to_le_bytes());
    raw.extend_from_slice(&frame.payload);
    let crc = crc16(&raw);
    raw.extend_from_slice(&crc.to_le_bytes());
    let mut wire = cobs_encode(&raw);
    wire.push(0);
    Ok(wire)
}

/// Decode one wire frame (delimiter already stripped).
pub fn decode(wire: &[u8]) -> Result<Frame, FrameError> {
    let raw = cobs_decode(wire)?;
    if raw.len() < HEADER_LEN + 2 {
        return Err(FrameError::TooShort);
    }
    let (body, crc_bytes) = raw.split_at(raw.len() - 2);
    if crc16(body) != u16::from_le_bytes([crc_bytes[0], crc_bytes[1]]) {
        return Err(FrameError::BadCrc);
    }
    let len = u16::from_le_bytes([body[6], body[7]]) as usize;
    if len != body.len() - HEADER_LEN || len > MAX_PAYLOAD {
        return Err(FrameError::BadLength);
    }
    if body[0] != PROTO_VERSION {
        return Err(FrameError::BadVersion(body[0]));
    }
    Ok(Frame {
        kind: Kind::from_u8(body[1])?,
        msg: u16::from_le_bytes([body[2], body[3]]),
        seq: u16::from_le_bytes([body[4], body[5]]),
        payload: body[HEADER_LEN..].to_vec(),
    })
}

/// Streaming decoder: feed arbitrary byte chunks, get complete frames.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
    pub bad_frames: u32,
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns each completed frame. Corrupt frames are counted and dropped
    /// (resync at the next delimiter); version mismatches are surfaced.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Result<Frame, FrameError>> {
        let mut out = Vec::new();
        for &b in bytes {
            if b == 0 {
                if !self.buf.is_empty() {
                    match decode(&self.buf) {
                        Ok(f) => out.push(Ok(f)),
                        Err(e @ FrameError::BadVersion(_)) => {
                            self.bad_frames += 1;
                            out.push(Err(e));
                        }
                        Err(_) => self.bad_frames += 1,
                    }
                    self.buf.clear();
                }
            } else {
                if self.buf.len() > MAX_PAYLOAD + HEADER_LEN + 8 {
                    // runaway garbage: drop until next delimiter
                    self.buf.clear();
                    self.bad_frames += 1;
                }
                self.buf.push(b);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_check_value() {
        assert_eq!(crc16(b"123456789"), 0x29B1);
    }

    #[test]
    fn cobs_known_vectors() {
        assert_eq!(cobs_encode(&[]), vec![1]);
        assert_eq!(cobs_encode(&[0]), vec![1, 1]);
        assert_eq!(cobs_encode(&[0, 0]), vec![1, 1, 1]);
        assert_eq!(cobs_encode(&[0x11, 0x22, 0, 0x33]), vec![3, 0x11, 0x22, 2, 0x33]);
    }

    #[test]
    fn cobs_roundtrip_edges() {
        for n in [0usize, 1, 2, 253, 254, 255, 256, 508, 509] {
            for fill in [0u8, 1, 0xFF] {
                let v = vec![fill; n];
                let enc = cobs_encode(&v);
                assert!(!enc.contains(&0), "n={n} fill={fill}");
                assert_eq!(cobs_decode(&enc).unwrap(), v, "n={n} fill={fill}");
            }
        }
        let mixed: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
        assert_eq!(cobs_decode(&cobs_encode(&mixed)).unwrap(), mixed);
    }

    #[test]
    fn frame_roundtrip() {
        let f = Frame { kind: Kind::Request, msg: 3, seq: 0x1234, payload: vec![0, 1, 0, 2] };
        let w = encode(&f).unwrap();
        assert_eq!(*w.last().unwrap(), 0);
        assert_eq!(decode(&w[..w.len() - 1]).unwrap(), f);
    }

    #[test]
    fn rejects_corruption() {
        let f = Frame { kind: Kind::Event, msg: 0x101, seq: 1, payload: vec![9; 10] };
        let mut w = encode(&f).unwrap();
        w.pop();
        let mut bad = w.clone();
        let mid = bad.len() / 2;
        bad[mid] ^= 0x40;
        assert!(decode(&bad).is_err());
        assert!(decode(&w[..5]).is_err()); // truncated
        let mut crc_bad = cobs_decode(&w).unwrap();
        let last = crc_bad.len() - 1;
        crc_bad[last] ^= 1;
        assert_eq!(decode(&cobs_encode(&crc_bad)).unwrap_err(), FrameError::BadCrc);
        assert!(decode(&[]).is_err());
        assert!(encode(&Frame { kind: Kind::Request, msg: 1, seq: 0, payload: vec![0; 245] }).is_err());
    }

    #[test]
    fn rejects_wrong_version_and_surfaces_it() {
        let f = Frame { kind: Kind::Request, msg: 1, seq: 1, payload: vec![] };
        let w = encode(&f).unwrap();
        let mut raw = cobs_decode(&w[..w.len() - 1]).unwrap();
        raw[0] = 9;
        let n = raw.len();
        let crc = crc16(&raw[..n - 2]).to_le_bytes();
        raw[n - 2..].copy_from_slice(&crc);
        let mut wire = cobs_encode(&raw);
        wire.push(0);
        let mut d = Decoder::new();
        let r = d.push(&wire);
        assert_eq!(r, vec![Err(FrameError::BadVersion(9))]);
    }

    #[test]
    fn decoder_resyncs_after_garbage_and_handles_chunks() {
        let a = Frame { kind: Kind::Request, msg: 2, seq: 1, payload: vec![1, 2, 3, 4] };
        let b = Frame { kind: Kind::Response, msg: 2, seq: 1, payload: vec![0, 1, 2, 3, 4, 5, 6, 7, 8] };
        let mut stream = vec![0xAA, 0xBB, 0x00, 0x05, 0x00];
        stream.extend(encode(&a).unwrap());
        stream.extend(encode(&b).unwrap());
        let mut d = Decoder::new();
        let mut got = Vec::new();
        for chunk in stream.chunks(3) {
            got.extend(d.push(chunk));
        }
        let frames: Vec<_> = got.into_iter().map(Result::unwrap).collect();
        assert_eq!(frames, vec![a, b]);
        assert_eq!(d.bad_frames, 2);
    }
}
