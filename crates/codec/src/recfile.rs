//! One recorded day: a market's book, footprint or big orders for one UTC day,
//! as the server writes it and the browser reads it back. The kind's own bytes
//! follow the header unchanged, and the whole thing is gzipped on disk (the
//! browser inflates it with `DecompressionStream`, the server with `flate2`).
//!
//! ```text
//! magic       4 bytes: "MREC"
//! version     u8: 1
//! kind        u8: 1 book, 2 trades, 3 orders
//! decimals    u8: price decimals the market quotes in (trades level step, orders step)
//! base_time   i64 little-endian: the day's first millisecond, `orders` measures from it
//! step        f64 little-endian: a book column's row width in price, 0 for the other kinds
//! payload     the kind's bytes: `heat::encode`, `minutes::encode_rows` or `orders::encode`
//! ```

use crate::partition::CodecError;

pub const MAGIC: [u8; 4] = *b"MREC";
pub const VERSION: u8 = 1;
/// Header bytes before the payload.
pub const HEADER: usize = 4 + 1 + 1 + 1 + 8 + 8;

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
    pub kind: Kind,
    pub decimals: u8,
    /// Midnight UTC of the file's day, in milliseconds.
    pub base_time: i64,
    /// A book column's row width in price; 0 for the other kinds.
    pub step: f64,
}

/// The header, then `payload`.
pub fn pack(header: Header, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + payload.len());
    out.extend_from_slice(&MAGIC);
    out.push(VERSION);
    out.push(header.kind.code());
    out.push(header.decimals);
    out.extend_from_slice(&header.base_time.to_le_bytes());
    out.extend_from_slice(&header.step.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// `pack`'s header and payload back. Another magic, another version, an unknown
/// kind or a body shorter than its header is an error.
pub fn unpack(bytes: &[u8]) -> Result<(Header, &[u8]), CodecError> {
    if bytes.len() < HEADER {
        return Err(CodecError::Short(bytes.len()));
    }
    if bytes[..4] != MAGIC {
        return Err(CodecError::BadMagic);
    }
    if bytes[4] != VERSION {
        return Err(CodecError::BadVersion(bytes[4]));
    }
    let kind = Kind::from_code(bytes[5]).ok_or(CodecError::BadKind(bytes[5]))?;
    let decimals = bytes[6];
    let mut base = [0u8; 8];
    base.copy_from_slice(&bytes[7..15]);
    let base_time = i64::from_le_bytes(base);
    let mut step = [0u8; 8];
    step.copy_from_slice(&bytes[15..HEADER]);
    Ok((Header { kind, decimals, base_time, step: f64::from_le_bytes(step) }, &bytes[HEADER..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_round_trips_and_its_payload_comes_back_untouched() {
        let header = Header { kind: Kind::Orders, decimals: 2, base_time: 1_765_000_000_000, step: 0.0 };
        let bytes = pack(header, &[1, 2, 3, 0xff]);
        let (back, payload) = unpack(&bytes).unwrap();
        assert_eq!(back, header);
        assert_eq!(payload, &[1, 2, 3, 0xff]);
    }

    #[test]
    fn a_body_shorter_than_its_header_is_refused() {
        assert_eq!(unpack(&pack(Header { kind: Kind::Book, decimals: 1, base_time: 0, step: 5.0 }, &[])[..HEADER - 1]), Err(CodecError::Short(HEADER - 1)));
    }

    #[test]
    fn another_magic_version_or_kind_is_refused() {
        let good = pack(Header { kind: Kind::Trades, decimals: 3, base_time: 42, step: 0.0 }, &[9]);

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
    fn names_round_trip() {
        for kind in [Kind::Book, Kind::Trades, Kind::Orders] {
            assert_eq!(Kind::parse(kind.name()), Some(kind));
        }
        assert_eq!(Kind::parse("heat"), None);
    }
}


