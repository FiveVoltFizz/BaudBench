//! Session recordings. `.bbench` is the compact form, `.jsonl` the greppable one;
//! both hold the same [`Record`]s and convert without loss.
//!
//! `.bbench`: 8-byte magic, then `[kind u8][len u32 LE][crc16 LE][body]`. It is
//! append-only, so a crash costs at most the record being written.

use crate::Ns;
use bbench_protocol::{Frame, FrameHeaderV1, HEADER_LEN, Payload, crc16};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::Path,
};

const MAGIC: &[u8; 8] = b"BBENCH\x01\n";
const MAX_RECORD: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    Connecting,
    Up,
    Down,
    Closed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "rec", rename_all = "snake_case")]
pub enum Record {
    /// Declares a source. Must come before anything that refers to `src`.
    Source {
        src: u8,
        uri: String,
    },
    Link {
        src: u8,
        rx_ns: Ns,
        state: LinkState,
        detail: String,
    },
    /// A valid frame exactly as received, minus the COBS and CRC wrapping.
    Frame {
        src: u8,
        rx_ns: Ns,
        #[serde(with = "hex")]
        raw: Vec<u8>,
        /// Reading aid in `.jsonl`; ignored when loading.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// Undecodable input, as a count.
    BadFrames {
        src: u8,
        rx_ns: Ns,
        count: u32,
    },
    Marker {
        t_ns: Ns,
        text: String,
    },
    /// The user aligned this source on an edge both probes saw.
    Align {
        src: u8,
        by_ns: Ns,
    },
    /// The user moved this source to a place in the list, or took it off the list.
    Arrange {
        src: u8,
        at: Option<u8>,
    },
}

mod hex {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    pub fn serialize<S: Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> {
        const D: &[u8; 16] = b"0123456789abcdef";
        let t: String = b.iter().flat_map(|x| [D[(x >> 4) as usize] as char, D[(x & 15) as usize] as char]).collect();
        s.serialize_str(&t)
    }
    pub fn deserialize<'d, D: Deserializer<'d>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        let nib = |c: u8| (c as char).to_digit(16).map(|v| v as u8).ok_or_else(|| D::Error::custom("bad hex"));
        if s.len() % 2 != 0 {
            return Err(D::Error::custom("odd hex length"));
        }
        s.as_bytes().chunks(2).map(|p| Ok(nib(p[0])? << 4 | nib(p[1])?)).collect()
    }
}

/// View a stored frame. `None` if it is damaged.
pub fn parse_frame(raw: &[u8]) -> Option<Frame<'_>> {
    let header = FrameHeaderV1::from_bytes(raw).ok()?;
    let payload = &raw[HEADER_LEN..];
    (payload.len() == header.len as usize).then_some(Frame { header, payload })
}

fn describe(raw: &[u8]) -> Option<String> {
    let f = parse_frame(raw)?;
    let h = &f.header;
    let what = match f.decode()? {
        Payload::Uart(u) => format!("{:?}", String::from_utf8_lossy(u.data)),
        Payload::Edges(e) => format!("{} edges from {:#b}", e.count, e.initial),
        Payload::Adc(a) => format!("{} samples", a.len()),
        Payload::Can(c) => {
            let mut s = crate::can::CanStore::new(1, 0);
            c.iter().for_each(|(_, m)| _ = s.push(0, &m));
            (0..s.messages.len()).map(|i| s.describe(i)).collect::<Vec<_>>().join(", ")
        }
        Payload::Gap(g) => format!("lost {} reason {}", g.lost, g.reason),
        Payload::Hello(d) => format!("{} fw {}", d.device.name, d.device.firmware),
        Payload::Log { text, .. } => format!("{text:?}"),
        Payload::NetStatus(n) => format!("state {} {}:{}", n.state, std::net::Ipv4Addr::from(n.ip), n.port),
        _ => String::new(),
    };
    Some(format!("{} ch{} seq{} t{} {what}", h.frame_type()?.name(), h.channel, h.seq, h.ticks))
}

pub enum Writer<W: Write> {
    Binary(BufWriter<W>),
    Jsonl(BufWriter<W>),
}

pub fn is_jsonl(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("jsonl"))
}

impl Writer<File> {
    /// The extension picks the format.
    pub fn create(path: &Path) -> io::Result<Self> {
        Self::new(File::create(path)?, is_jsonl(path))
    }
}

impl<W: Write> Writer<W> {
    pub fn new(w: W, jsonl: bool) -> io::Result<Self> {
        let mut w = BufWriter::new(w);
        if jsonl {
            return Ok(Self::Jsonl(w));
        }
        w.write_all(MAGIC)?;
        Ok(Self::Binary(w))
    }

    pub fn write(&mut self, r: &Record) -> io::Result<()> {
        match self {
            Self::Jsonl(w) => {
                let mut r = r.clone();
                if let Record::Frame { raw, note, .. } = &mut r {
                    *note = describe(raw);
                }
                serde_json::to_writer(&mut *w, &r)?;
                w.write_all(b"\n")
            }
            Self::Binary(w) => {
                let (kind, body) = match r {
                    // Frames are the bulk of a recording and get a binary body.
                    Record::Frame { src, rx_ns, raw, .. } => {
                        let mut b = Vec::with_capacity(9 + raw.len());
                        b.push(*src);
                        b.extend_from_slice(&rx_ns.to_le_bytes());
                        b.extend_from_slice(raw);
                        (1, b)
                    }
                    other => (0, serde_json::to_vec(other)?),
                };
                w.write_all(&[kind])?;
                w.write_all(&(body.len() as u32).to_le_bytes())?;
                w.write_all(&crc16(&body).to_le_bytes())?;
                w.write_all(&body)
            }
        }
    }

    pub fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Binary(w) | Self::Jsonl(w) => w.flush(),
        }
    }
}

/// What a recording held, plus why reading stopped early, if it did.
pub struct Loaded {
    pub records: Vec<Record>,
    pub damage: Option<String>,
}

pub fn read(path: &Path) -> io::Result<Loaded> {
    read_from(File::open(path)?)
}

/// The format is detected from the content, not the name.
pub fn read_from(r: impl Read) -> io::Result<Loaded> {
    let mut r = BufReader::new(r);
    let mut records = Vec::new();
    if r.fill_buf()?.first() != Some(&MAGIC[0]) {
        for (i, line) in r.lines().enumerate() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str(&line) {
                Ok(rec) => records.push(rec),
                Err(e) if records.is_empty() => {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, format!("not a BaudBench recording (line {}: {e})", i + 1)));
                }
                Err(e) => return Ok(Loaded { records, damage: Some(format!("line {}: {e}", i + 1)) }),
            }
        }
        return Ok(Loaded { records, damage: None });
    }
    let mut magic = [0; 8];
    r.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "unsupported recording version"));
    }
    let damage = loop {
        let mut head = [0; 7];
        match r.read(&mut head[..1])? {
            0 => break None,
            _ if r.read_exact(&mut head[1..]).is_err() => break Some("truncated at the end".into()),
            _ => {}
        }
        let len = u32::from_le_bytes(head[1..5].try_into().unwrap()) as usize;
        let mut body = vec![0; len.min(MAX_RECORD)];
        if len > MAX_RECORD || r.read_exact(&mut body).is_err() {
            break Some("truncated at the end".into());
        }
        if crc16(&body) != u16::from_le_bytes([head[5], head[6]]) {
            break Some(format!("checksum mismatch after {} records", records.len()));
        }
        match head[0] {
            1 if len >= 9 + HEADER_LEN => records.push(Record::Frame {
                src: body[0],
                rx_ns: Ns::from_le_bytes(body[1..9].try_into().unwrap()),
                raw: body.split_off(9),
                note: None,
            }),
            // Unknown JSON records from a newer version are skipped.
            0 => records.extend(serde_json::from_slice::<Record>(&body).ok()),
            _ => {}
        }
    };
    Ok(Loaded { records, damage })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Record> {
        let mut raw = FrameHeaderV1 { len: 6, ..FrameHeaderV1::new(bbench_protocol::FrameType::Uart, 1, 0, 9, 77) }.to_bytes().to_vec();
        raw.extend(b"\0\0\0\0hi");
        vec![
            Record::Source { src: 0, uri: "sim://x".into() },
            Record::Link { src: 0, rx_ns: 1, state: LinkState::Up, detail: String::new() },
            Record::Frame { src: 0, rx_ns: 2, raw, note: None },
            Record::Marker { t_ns: 3, text: "probe moved".into() },
        ]
    }
    fn bytes(jsonl: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let mut w = Writer::new(&mut out, jsonl).unwrap();
        sample().iter().for_each(|r| w.write(r).unwrap());
        w.flush().unwrap();
        drop(w);
        out
    }

    #[test]
    fn both_formats_round_trip() {
        for jsonl in [false, true] {
            let mut got = read_from(&bytes(jsonl)[..]).unwrap();
            assert!(got.damage.is_none());
            for r in &mut got.records {
                if let Record::Frame { note, .. } = r {
                    *note = None;
                }
            }
            assert_eq!(got.records, sample());
        }
    }

    #[test]
    fn truncated_file_keeps_everything_before_the_damage() {
        let b = bytes(false);
        let got = read_from(&b[..b.len() - 3]).unwrap();
        assert_eq!(got.records.len(), 3);
        assert!(got.damage.is_some());
        assert!(read_from(&b"hello world"[..]).is_err());
    }
}
