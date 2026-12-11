//! Wire format for key-copy.
//!
//! The file is split into `chunk_size` byte blocks (default 1024 = "1K").
//! Every block travels as one *frame* made only of printable ASCII characters,
//! because the transport is a keyboard: the sending side literally types the
//! frame and the receiving side reads the keystrokes.
//!
//! ```text
//! '/'  <body>  <xor32>  <crc32>  ';'
//!  ^                              ^
//!  start marker                   stop marker
//! ```
//!
//! * `/`  (0x2F) - start marker ("开始位").  Never appears inside a frame.
//! * `;`  (0x3B) - stop  marker ("停止位").  Never appears inside a frame.
//! * body - lowercase hex only, fixed width fields, layout depends on frame type.
//! * xor32 - 8 hex chars: byte-wise XOR fold of the payload bytes (independent
//!   integrity check of the block payload).
//! * crc32 - 8 hex chars: CRC-32 (IEEE) over `body` + `xor32`, i.e. everything
//!   between the start marker and this field.
//!
//! Frame bodies:
//!
//! ```text
//! hello : 'h' sid(8) total_bytes(16) chunk_size(4) chunk_count(8) file_crc(8)
//!             name_len(4) name_hex(2*name_len) xor32(8)
//! data  : 'd' sid(8) index(8) chunk_count(8) data_len(4) data_hex(2*len) xor32(8)
//! end   : 'e' sid(8) chunk_count(8) file_crc(8) xor32(8)
//! ```
//!
//! Only `[0-9a-f]` are used for hex so that no Shift key is required on a
//! US-layout keyboard: that keeps the injection fast and layout independent.

use std::fmt;
use std::time::{Duration, Instant};

/// Start marker character.
pub const START: char = '/';
/// Stop marker character.
pub const STOP: char = ';';
/// Default block size in bytes ("1 次发送 1K").
pub const DEFAULT_CHUNK: usize = 1024;
/// Hard upper bound for a block size, used for buffer guards.
pub const MAX_CHUNK: usize = 4096;
/// Maximum length of a single encoded frame.
pub const MAX_FRAME_LEN: usize = MAX_CHUNK * 2 + 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    /// File description, always sent first.
    Hello {
        sid: u32,
        total_bytes: u64,
        chunk_size: u16,
        chunk_count: u32,
        file_crc: u32,
        name: String,
    },
    /// One block of file data.
    Data {
        sid: u32,
        index: u32,
        chunk_count: u32,
        data: Vec<u8>,
    },
    /// Trailer, sent after the last block. Confirms size and file CRC.
    End {
        sid: u32,
        chunk_count: u32,
        file_crc: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    TooShort,
    BadHex,
    BadCrc { want: u32, got: u32 },
    BadXor { want: u32, got: u32 },
    BadKind(u8),
    BadLength,
    BadUtf8,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::TooShort => write!(f, "frame too short"),
            ParseError::BadHex => write!(f, "invalid hex digit"),
            ParseError::BadCrc { want, got } => {
                write!(f, "crc mismatch (want {want:08x}, got {got:08x})")
            }
            ParseError::BadXor { want, got } => {
                write!(f, "xor mismatch (want {want:08x}, got {got:08x})")
            }
            ParseError::BadKind(k) => write!(f, "unknown frame type '{k}'"),
            ParseError::BadLength => write!(f, "length field out of range"),
            ParseError::BadUtf8 => write!(f, "file name is not valid utf-8"),
        }
    }
}

fn put_hex(out: &mut String, value: u64, digits: usize) {
    out.push_str(&format!("{:0width$x}", value, width = digits));
}

fn hex_u64(s: &str) -> Result<u64, ParseError> {
    if s.is_empty() {
        return Err(ParseError::BadHex);
    }
    u64::from_str_radix(s, 16).map_err(|_| ParseError::BadHex)
}

/// Byte-wise XOR fold, always 4 bytes so it is independent of alignment.
pub fn xor_fold(bytes: &[u8]) -> u32 {
    let mut acc = [0u8; 4];
    for (i, b) in bytes.iter().enumerate() {
        acc[i % 4] ^= *b;
    }
    u32::from_le_bytes(acc)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

fn hex_decode(s: &str) -> Result<Vec<u8>, ParseError> {
    if s.len() % 2 != 0 {
        return Err(ParseError::BadHex);
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16).ok_or(ParseError::BadHex)?;
        let lo = (bytes[i + 1] as char)
            .to_digit(16)
            .ok_or(ParseError::BadHex)?;
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    Ok(out)
}

/// Number of blocks needed for `size` bytes.
pub fn chunk_count_for(size: u64, chunk: usize) -> u32 {
    if chunk == 0 {
        return 0;
    }
    let n = (size + chunk as u64 - 1) / chunk as u64;
    n.min(u32::MAX as u64) as u32
}

impl Frame {
    pub fn encode(&self) -> String {
        let mut body = String::new();
        match self {
            Frame::Hello {
                sid,
                total_bytes,
                chunk_size,
                chunk_count,
                file_crc,
                name,
            } => {
                let name_bytes = name.as_bytes();
                body.push('h');
                put_hex(&mut body, *sid as u64, 8);
                put_hex(&mut body, *total_bytes, 16);
                put_hex(&mut body, *chunk_size as u64, 4);
                put_hex(&mut body, *chunk_count as u64, 8);
                put_hex(&mut body, *file_crc as u64, 8);
                put_hex(&mut body, name_bytes.len() as u64, 4);
                body.push_str(&hex_encode(name_bytes));
                put_hex(&mut body, xor_fold(name_bytes) as u64, 8);
            }
            Frame::Data {
                sid,
                index,
                chunk_count,
                data,
            } => {
                body.push('d');
                put_hex(&mut body, *sid as u64, 8);
                put_hex(&mut body, *index as u64, 8);
                put_hex(&mut body, *chunk_count as u64, 8);
                put_hex(&mut body, data.len() as u64, 4);
                body.push_str(&hex_encode(data));
                put_hex(&mut body, xor_fold(data) as u64, 8);
            }
            Frame::End {
                sid,
                chunk_count,
                file_crc,
            } => {
                body.push('e');
                put_hex(&mut body, *sid as u64, 8);
                put_hex(&mut body, *chunk_count as u64, 8);
                put_hex(&mut body, *file_crc as u64, 8);
                put_hex(&mut body, 0, 8);
            }
        }
        let crc = crc32fast::hash(body.as_bytes());
        let mut s = String::with_capacity(body.len() + 11);
        s.push(START);
        s.push_str(&body);
        s.push_str(&format!("{:08x}", crc));
        s.push(STOP);
        s
    }

    /// Parse a frame body (without the start/stop markers).
    pub fn decode(frame: &str) -> Result<Frame, ParseError> {
        let s: String = frame
            .trim()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_lowercase();
        if s.len() < 20 {
            return Err(ParseError::TooShort);
        }
        let split = s.len() - 8;
        let (body, crc_hex) = s.split_at(split);
        let want_crc = hex_u64(crc_hex)? as u32;
        let got_crc = crc32fast::hash(body.as_bytes());
        if want_crc != got_crc {
            return Err(ParseError::BadCrc {
                want: want_crc,
                got: got_crc,
            });
        }
        if body.len() < 9 {
            return Err(ParseError::TooShort);
        }
        let (core, xor_hex) = body.split_at(body.len() - 8);
        let want_xor = hex_u64(xor_hex)? as u32;
        let kind = core.as_bytes()[0];

        let mut cur = 1usize; // skip kind char
        let take = |n: usize, cur: &mut usize| -> Result<&str, ParseError> {
            if *cur + n > core.len() {
                return Err(ParseError::TooShort);
            }
            let out = &core[*cur..*cur + n];
            *cur += n;
            Ok(out)
        };

        match kind {
            b'h' => {
                let sid = hex_u64(take(8, &mut cur)?)? as u32;
                let total_bytes = hex_u64(take(16, &mut cur)?)?;
                let chunk_size = hex_u64(take(4, &mut cur)?)? as u16;
                let chunk_count = hex_u64(take(8, &mut cur)?)? as u32;
                let file_crc = hex_u64(take(8, &mut cur)?)? as u32;
                let name_len = hex_u64(take(4, &mut cur)?)? as usize;
                if name_len > 1024 {
                    return Err(ParseError::BadLength);
                }
                let name_hex = take(name_len * 2, &mut cur)?;
                let name_bytes = hex_decode(name_hex)?;
                let got_xor = xor_fold(&name_bytes);
                if got_xor != want_xor {
                    return Err(ParseError::BadXor {
                        want: want_xor,
                        got: got_xor,
                    });
                }
                let name = String::from_utf8(name_bytes).map_err(|_| ParseError::BadUtf8)?;
                Ok(Frame::Hello {
                    sid,
                    total_bytes,
                    chunk_size,
                    chunk_count,
                    file_crc,
                    name,
                })
            }
            b'd' => {
                let sid = hex_u64(take(8, &mut cur)?)? as u32;
                let index = hex_u64(take(8, &mut cur)?)? as u32;
                let chunk_count = hex_u64(take(8, &mut cur)?)? as u32;
                let data_len = hex_u64(take(4, &mut cur)?)? as usize;
                if data_len == 0 || data_len > MAX_CHUNK {
                    return Err(ParseError::BadLength);
                }
                let data = hex_decode(take(data_len * 2, &mut cur)?)?;
                let got_xor = xor_fold(&data);
                if got_xor != want_xor {
                    return Err(ParseError::BadXor {
                        want: want_xor,
                        got: got_xor,
                    });
                }
                Ok(Frame::Data {
                    sid,
                    index,
                    chunk_count,
                    data,
                })
            }
            b'e' => {
                let sid = hex_u64(take(8, &mut cur)?)? as u32;
                let chunk_count = hex_u64(take(8, &mut cur)?)? as u32;
                let file_crc = hex_u64(take(8, &mut cur)?)? as u32;
                Ok(Frame::End {
                    sid,
                    chunk_count,
                    file_crc,
                })
            }
            other => Err(ParseError::BadKind(other)),
        }
    }

    pub fn sid(&self) -> u32 {
        match self {
            Frame::Hello { sid, .. } | Frame::Data { sid, .. } | Frame::End { sid, .. } => *sid,
        }
    }
}

/// Incremental parser that turns a character stream into frames.
///
/// It is deliberately forgiving: everything before a start marker is thrown
/// away, a frame is only handed out when the stop marker arrived, over-long
/// garbage is discarded, and a half received frame decays after `idle_timeout`.
#[derive(Debug)]
pub struct StreamParser {
    buf: String,
    started: bool,
    last_char: Option<Instant>,
    pub idle_timeout: Duration,
    pub dropped_oversize: u64,
}

impl Default for StreamParser {
    fn default() -> Self {
        Self::new(Duration::from_millis(1500))
    }
}

impl StreamParser {
    pub fn new(idle_timeout: Duration) -> Self {
        Self {
            buf: String::with_capacity(MAX_FRAME_LEN + 32),
            started: false,
            last_char: None,
            idle_timeout,
            dropped_oversize: 0,
        }
    }

    pub fn pending(&self) -> &str {
        &self.buf
    }

    /// Feed one received keystroke. Returns a complete frame body when the stop
    /// marker was reached.
    pub fn feed(&mut self, ch: char) -> Option<String> {
        self.last_char = Some(Instant::now());
        if ch == START {
            // A new start marker always restarts the frame: this is the resync
            // mechanism after a lost or corrupted block.
            self.buf.clear();
            self.started = true;
            return None;
        }
        if !self.started {
            // Ignore anything outside a frame.
            return None;
        }
        if ch == STOP {
            let body = std::mem::take(&mut self.buf);
            self.started = false;
            if body.is_empty() {
                return None;
            }
            return Some(body);
        }
        // keep plausible frame characters: frame types are letters (h/d/e) and
        // the payload is hex, so accept any ASCII alphanumeric and let
        // Frame::decode reject what does not belong.
        if !ch.is_ascii_alphanumeric() {
            return None;
        }
        self.buf.push(ch);
        if self.buf.len() > MAX_FRAME_LEN {
            self.dropped_oversize += 1;
            self.buf.clear();
            self.started = false;
        }
        None
    }

    /// Drop a half-received frame if nothing arrived for a while.
    pub fn tick(&mut self) {
        if let (true, Some(t)) = (self.started, self.last_char) {
            if t.elapsed() > self.idle_timeout {
                self.buf.clear();
                self.started = false;
            }
        }
    }

    /// Number of characters buffered in the current (incomplete) frame.
    pub fn buffered(&self) -> usize {
        if self.started {
            self.buf.len() + 1
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(f: Frame) {
        let encoded = f.encode();
        assert!(encoded.starts_with(START));
        assert!(encoded.ends_with(STOP));
        let body = &encoded[1..encoded.len() - 1];
        let decoded = Frame::decode(body).expect("decode");
        assert_eq!(f, decoded);
    }

    #[test]
    fn hello_roundtrip() {
        roundtrip(Frame::Hello {
            sid: 0xdeadbeef,
            total_bytes: 123_456_789,
            chunk_size: 1024,
            chunk_count: 120_563,
            file_crc: 0x1234_5678,
            name: "测试文件.bin".into(),
        });
    }

    #[test]
    fn data_roundtrip() {
        let data: Vec<u8> = (0..1024u32).map(|i| (i % 251) as u8).collect();
        let f = Frame::Data {
            sid: 7,
            index: 42,
            chunk_count: 100,
            data: data.clone(),
        };
        roundtrip(f.clone());
        // encoded size sanity: 2 hex chars per data byte
        let enc = f.encode();
        assert_eq!(enc.len(), 1 + 1 + 8 + 8 + 8 + 4 + 2048 + 8 + 8 + 1);
    }

    #[test]
    fn corrupted_frame_is_rejected() {
        let f = Frame::Data {
            sid: 1,
            index: 0,
            chunk_count: 1,
            data: vec![1, 2, 3, 4],
        };
        let enc = f.encode();
        let mut body: Vec<char> = enc[1..enc.len() - 1].chars().collect();
        body[10] = if body[10] == 'a' { 'b' } else { 'a' };
        let s: String = body.into_iter().collect();
        assert!(Frame::decode(&s).is_err());
    }

    #[test]
    fn parser_resyncs_after_garbage() {
        let mut p = StreamParser::default();
        for c in "zzz#garbage".chars() {
            assert!(p.feed(c).is_none());
        }
        assert_eq!(p.buffered(), 0);
        assert!(p.feed('/').is_none());
        for c in "d12345678".chars() {
            assert!(p.feed(c).is_none());
        }
        assert_eq!(p.buffered(), 10);
        // interruption: a new start marker discards the half frame
        assert!(p.feed('/').is_none());
        assert_eq!(p.buffered(), 1);
        for c in "dabcd".chars() {
            p.feed(c);
        }
        assert_eq!(p.feed(';').as_deref(), Some("dabcd"));
        // noise characters inside a frame are ignored
        p.feed('/');
        p.feed('d');
        p.feed('#');
        p.feed('1');
        assert_eq!(p.feed(';').as_deref(), Some("d1"));
    }

    #[test]
    fn frame_type_letters_survive_the_parser() {
        // 'h' / 'd' / 'e' are not hex digits but must not be dropped
        let f = Frame::Hello {
            sid: 1,
            total_bytes: 10,
            chunk_size: 1024,
            chunk_count: 1,
            file_crc: 0,
            name: "a.bin".into(),
        };
        let enc = f.encode();
        let mut p = StreamParser::default();
        let mut got = None;
        for c in enc.chars() {
            if let Some(body) = p.feed(c) {
                got = Some(body);
            }
        }
        let body = got.expect("frame body");
        assert_eq!(Frame::decode(&body).unwrap(), f);
    }
}
