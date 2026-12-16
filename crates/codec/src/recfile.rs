//! One recorded day: a market's book, raw trades or big orders for one UTC day,
//! as the server writes it and the browser reads it back.
//!
//! Version 1 holds a single payload after a 23-byte header.
//! Version 2 frames each appended block with its 4-byte little-endian payload
//! length so multiple compressed gzip members can be appended crash-safely to
//! one `.tdc.gz` day file and decoded in one pass after decompression.
//!
//! ```text
//! magic       4 bytes: "MREC"
//! version     u8: 1 (single block) or 2 (length-prefixed block)
//! kind        u8: 1 book, 2 trades, 3 orders
//! decimals    u8: price decimals the market quotes in
//! base_time   i64 little-endian: the day's first millisecond
//! step        f64 little-endian: a book column's row width in price, 0 for the other kinds
//! payload_len u32 little-endian (version 2 only)
//! payload     the kind's bytes: `heat::encode`, `rawtrades::encode` (or v1 `minutes::encode_rows`), or `orders::encode`
//! ```

use crate::partition::CodecError;

pub const MAGIC: [u8; 4] = *b"MREC";
pub const VERSION: u8 = 1;
/// Framed multi-block version: each block carries its own `u32` payload length.
pub const VERSION_FRAMED: u8 = 2;
/// Header bytes before the payload in version 1.
pub const HEADER: usize = 4 + 1 + 1 + 1 + 8 + 8;
/// Header bytes before the payload in version 2 (includes `payload_len: u32`).
pub const HEADER_V2: usize = HEADER + 4;

/// Which of the three recordings a file holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Book,
    Trades,
    Orders,
}

impl Kind {
    /// The name the API and the storage paths use.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Book => "book",
            Kind::Trades => "trades",
            Kind::Orders => "orders",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "book" => Some(Kind::Book),
            "trades" => Some(Kind::Trades),
            "orders" => Some(Kind::Orders),
            _ => None,
        }
    }

    fn code(self) -> u8 {
        match self {
            Kind::Book => 1,
            Kind::Trades => 2,
            Kind::Orders => 3,
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Kind::Book),
            2 => Some(Kind::Trades),
            3 => Some(Kind::Orders),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Header {
    /// Format version (`VERSION` = 1 single-block, `VERSION_FRAMED` = 2 length-prefixed).
    pub version: u8,
    pub kind: Kind,
    pub decimals: u8,
    /// Midnight UTC of the file's day, in milliseconds.
    pub base_time: i64,
    /// A book column's row width in price; 0 for the other kinds.
    pub step: f64,
}

fn write_header(out: &mut Vec<u8>, version: u8, header: Header) {
    out.extend_from_slice(&MAGIC);
    out.push(version);
    out.push(header.kind.code());
    out.push(header.decimals);
    out.extend_from_slice(&header.base_time.to_le_bytes());
    out.extend_from_slice(&header.step.to_le_bytes());
}

/// Read the 23-byte `MREC` header prefix (preserving its `version` byte).
pub fn unpack_header(bytes: &[u8]) -> Result<Header, CodecError> {
    if bytes.len() < HEADER {
        return Err(CodecError::Short(bytes.len()));
    }
    if bytes[..4] != MAGIC {
        return Err(CodecError::BadMagic);
    }
    let version = bytes[4];
    let kind = Kind::from_code(bytes[5]).ok_or(CodecError::BadKind(bytes[5]))?;
    let decimals = bytes[6];
    let mut base = [0u8; 8];
    base.copy_from_slice(&bytes[7..15]);
    let base_time = i64::from_le_bytes(base);
    let mut step = [0u8; 8];
    step.copy_from_slice(&bytes[15..HEADER]);
    Ok(Header { version, kind, decimals, base_time, step: f64::from_le_bytes(step) })
}

/// Version 1: the header, then `payload`.
pub fn pack(header: Header, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + payload.len());
    write_header(&mut out, VERSION, header);
    out.extend_from_slice(payload);
    out
}

/// Version 2: length-prefixed block suitable for append-only day files.
pub fn pack_block(header: Header, payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len()).expect("recfile block exceeds 4 GiB");
    let mut out = Vec::with_capacity(HEADER_V2 + payload.len());
    write_header(&mut out, VERSION_FRAMED, header);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// `pack`'s header and payload back (version 1). Another magic, another version,
/// an unknown kind or a body shorter than its header is an error.
pub fn unpack(bytes: &[u8]) -> Result<(Header, &[u8]), CodecError> {
    let header = unpack_header(bytes)?;
    if header.version != VERSION {
        return Err(CodecError::BadVersion(header.version));
    }
    Ok((header, &bytes[HEADER..]))
}

/// Unpack either a single version-1 recording or one-or-more concatenated
/// version-2 framed blocks.
pub fn unpack_blocks(bytes: &[u8]) -> Result<Vec<(Header, &[u8])>, CodecError> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let first = unpack_header(bytes)?;
    match first.version {
        VERSION => Ok(vec![unpack(bytes)?]),
        VERSION_FRAMED => {
            let mut out = Vec::new();
            let mut pos = 0usize;
            while pos < bytes.len() {
                let slice = &bytes[pos..];
                if slice.len() < HEADER_V2 {
                    return Err(CodecError::Truncated);
                }
                let header = unpack_header(slice)?;
                if header.version != VERSION_FRAMED {
                    return Err(CodecError::BadVersion(header.version));
                }
                let mut len_bytes = [0u8; 4];
                len_bytes.copy_from_slice(&slice[HEADER..HEADER_V2]);
                let len = u32::from_le_bytes(len_bytes) as usize;
                let end = HEADER_V2.checked_add(len).ok_or(CodecError::Truncated)?;
                if slice.len() < end {
                    return Err(CodecError::Truncated);
                }
                out.push((header, &slice[HEADER_V2..end]));
                pos += end;
            }
            Ok(out)
        }
        other => Err(CodecError::BadVersion(other)),
    }
}

/// Decode all complete, valid version-2 blocks (or a single version-1 block)
/// and stop cleanly before any truncated trailing bytes left by a crash.
pub fn unpack_blocks_salvage(bytes: &[u8]) -> Vec<(Header, &[u8])> {
    if bytes.is_empty() {
        return Vec::new();
    }
    let Ok(first) = unpack_header(bytes) else { return Vec::new() };
    if first.version == VERSION {
        return unpack(bytes).into_iter().collect();
    }
    if first.version != VERSION_FRAMED {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + HEADER_V2 <= bytes.len() {
        let slice = &bytes[pos..];
        let Ok(header) = unpack_header(slice) else { break };
        if header.version != VERSION_FRAMED {
            break;
        }
        let mut len_bytes = [0u8; 4];
        len_bytes.copy_from_slice(&slice[HEADER..HEADER_V2]);
        let len = u32::from_le_bytes(len_bytes) as usize;
        let Some(end) = HEADER_V2.checked_add(len) else { break };
        if slice.len() < end {
            break;
        }
        out.push((header, &slice[HEADER_V2..end]));
        pos += end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_round_trips_and_its_payload_comes_back_untouched() {
        let header = Header { version: VERSION, kind: Kind::Orders, decimals: 2, base_time: 1_765_000_000_000, step: 0.0 };
        let bytes = pack(header, &[1, 2, 3, 0xff]);
        let (back, payload) = unpack(&bytes).unwrap();
        assert_eq!(back, header);
        assert_eq!(back.version, VERSION);
        assert_eq!(payload, &[1, 2, 3, 0xff]);
    }

    #[test]
    fn a_body_shorter_than_its_header_is_refused() {
        assert_eq!(unpack(&pack(Header { version: VERSION, kind: Kind::Book, decimals: 1, base_time: 0, step: 5.0 }, &[])[..HEADER - 1]), Err(CodecError::Short(HEADER - 1)));
    }

    #[test]
    fn another_magic_version_or_kind_is_refused() {
        let good = pack(Header { version: VERSION, kind: Kind::Trades, decimals: 3, base_time: 42, step: 0.0 }, &[9]);

        let mut magic = good.clone();
        magic[..4].copy_from_slice(b"TDC1");
        assert_eq!(unpack(&magic), Err(CodecError::BadMagic));

        let mut version = good.clone();
        version[4] = 2;
        assert_eq!(unpack(&version), Err(CodecError::BadVersion(2)));

        let mut kind = good;
        kind[5] = 9;
        assert_eq!(unpack(&kind), Err(CodecError::BadKind(9)));
    }

    #[test]
    fn framed_blocks_concatenate_and_salvage_truncated_tails() {
        let h1 = Header { version: VERSION_FRAMED, kind: Kind::Trades, decimals: 2, base_time: 1000, step: 0.0 };
        let h2 = Header { version: VERSION_FRAMED, kind: Kind::Trades, decimals: 2, base_time: 1000, step: 0.0 };
        let mut combined = pack_block(h1, &[10, 20, 30]);
        combined.extend_from_slice(&pack_block(h2, &[40, 50]));

        let blocks = unpack_blocks(&combined).unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0], (h1, &[10, 20, 30][..]));
        assert_eq!(blocks[0].0.version, VERSION_FRAMED);
        assert_eq!(blocks[1], (h2, &[40, 50][..]));

        // Truncated second block fails strict unpack, but salvage recovers block 1.
        let truncated = &combined[..combined.len() - 1];
        assert_eq!(unpack_blocks(truncated), Err(CodecError::Truncated));
        let salvaged = unpack_blocks_salvage(truncated);
        assert_eq!(salvaged, vec![(h1, &[10, 20, 30][..])]);
    }

    #[test]
    fn header_preserves_version_for_v1_and_v2_blocks() {
        let h_v1 = Header { version: VERSION, kind: Kind::Trades, decimals: 1, base_time: 500, step: 0.0 };
        let h_v2 = Header { version: VERSION_FRAMED, kind: Kind::Trades, decimals: 1, base_time: 500, step: 0.0 };
        let v1_bytes = pack(h_v1, &[1, 2]);
        let v2_bytes = pack_block(h_v2, &[3, 4]);
        let b1 = unpack_blocks(&v1_bytes).unwrap();
        let b2 = unpack_blocks(&v2_bytes).unwrap();
        assert_eq!(b1[0].0.version, VERSION);
        assert_eq!(b2[0].0.version, VERSION_FRAMED);
        assert_eq!(unpack_header(&v1_bytes).unwrap().version, VERSION);
        assert_eq!(unpack_header(&v2_bytes).unwrap().version, VERSION_FRAMED);
    }

    #[test]
    fn names_round_trip() {
        for kind in [Kind::Book, Kind::Trades, Kind::Orders] {
            assert_eq!(Kind::parse(kind.name()), Some(kind));
        }
        assert_eq!(Kind::parse("heat"), None);
    }
}
