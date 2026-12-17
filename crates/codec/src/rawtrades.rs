//! Raw trade prints as the recorder stores them: every print with its time,
//! price, size, taker side, and exchange trade id, packed into compact
//! self-contained blocks so a day file can be appended to continuously and
//! footprint bars or order bubbles can be derived on read.
//!
//! ```text
//! format        u8: 1 = scaled integer ticks, 2 = exact f64
//! count         varint
//! (if format == 1):
//!   price_scale u8 (0..=10)
//!   qty_scale   u8 (0..=10)
//! per trade:
//!   dt          signed varint: ms change from previous trade (first: from `base_time`)
//!   price       format 1: signed varint ticks delta (first: from 0); format 2: f64 LE
//!   qty         format 1: unsigned varint ticks; format 2: f64 LE
//!   flags       u8: bit 0 = taker bought, bit 1 = id is canonical numeric u64, bit 2 = aggregated exchange trade (e.g. Binance USD-M aggTrade)
//!   id          numeric: signed varint delta from previous numeric id (first: from 0)
//!               non-numeric: varint byte length + UTF-8 bytes
//! ```

use std::collections::BTreeMap;

use muara_core::time::DAY;

use crate::minutes::{Bar, MinuteRow};
use crate::partition::CodecError;
use crate::varint::{self, Reader};

const FMT_SCALED: u8 = 1;
const FMT_FLOAT: u8 = 2;
const MAX_SCALE: u8 = 10;
const MAX_SCALED_MAG: f64 = 1e15;

const FLAG_BUY: u8 = 1 << 0;
const FLAG_NUMERIC_ID: u8 = 1 << 1;
const FLAG_AGGREGATED: u8 = 1 << 2;

/// One raw print as the exchange sent it.
#[derive(Clone, Debug, PartialEq)]
pub struct RawTrade {
    /// Epoch milliseconds.
    pub time: i64,
    /// Trade price.
    pub price: f64,
    /// Trade size in coins.
    pub qty: f64,
    /// True when the taker bought, false when the taker sold.
    pub buy: bool,
    /// Exchange trade id (or aggregate trade id when `aggregated` is true).
    pub id: String,
    /// True when the exchange only publishes aggregated trades (e.g. Binance USD-M `aggTrade`)
    /// rather than individual fills (`@trade` / `publicTrade`).
    pub aggregated: bool,
}

fn pow10(scale: u8) -> f64 {
    10f64.powi(i32::from(scale))
}

/// Smallest decimal scale in `0..=MAX_SCALE` where every value in `vals`
/// round-trips bit-identically as an integer tick, or `None` if any value needs
/// exact f64 storage.
fn find_exact_scale(vals: impl Iterator<Item = f64> + Clone, allow_negative: bool) -> Option<u8> {
    for scale in 0..=MAX_SCALE {
        let factor = pow10(scale);
        let fits = vals.clone().all(|v| {
            if !v.is_finite() || (!allow_negative && v < 0.0) {
                return false;
            }
            // Reject negative zero in scaled mode so -0.0 preserves its bit pattern via float mode.
            if v == 0.0 && v.is_sign_negative() {
                return false;
            }
            let scaled = v * factor;
            if scaled.abs() > MAX_SCALED_MAG {
                return false;
            }
            let ticks = scaled.round() as i64;
            (ticks as f64 / factor) == v
        });
        if fits {
            return Some(scale);
        }
    }
    None
}

fn parse_canonical_u64(s: &str) -> Option<u64> {
    if s.is_empty() || (s.len() > 1 && s.starts_with('0')) {
        return None;
    }
    let n = s.parse::<u64>().ok()?;
    (n <= i64::MAX as u64).then_some(n)
}

/// Encode a block of raw trades relative to `base_time` (typically midnight UTC
/// of the file's day). Every field round-trips bit-identically.
pub fn encode(trades: &[RawTrade], base_time: i64) -> Result<Vec<u8>, CodecError> {
    let price_scale = find_exact_scale(trades.iter().map(|t| t.price), false);
    let qty_scale = find_exact_scale(trades.iter().map(|t| t.qty), false);
    let scaled = price_scale.zip(qty_scale);

    let mut out = Vec::with_capacity(trades.len() * 12 + 8);
    match scaled {
        Some((ps, qs)) => {
            out.push(FMT_SCALED);
            varint::put_u(&mut out, trades.len() as u64);
            out.push(ps);
            out.push(qs);
        }
        None => {
            out.push(FMT_FLOAT);
            varint::put_u(&mut out, trades.len() as u64);
        }
    }

    let mut prev_time = base_time;
    let mut prev_price_ticks = 0i64;
    let mut prev_num_id = 0i64;

    for t in trades {
        let dt = t.time.wrapping_sub(prev_time);
        varint::put_i(&mut out, dt);
        prev_time = t.time;

        match scaled {
            Some((ps, qs)) => {
                let p_ticks = (t.price * pow10(ps)).round() as i64;
                let q_ticks = (t.qty * pow10(qs)).round() as u64;
                varint::put_i(&mut out, p_ticks.wrapping_sub(prev_price_ticks));
                varint::put_u(&mut out, q_ticks);
                prev_price_ticks = p_ticks;
            }
            None => {
                out.extend_from_slice(&t.price.to_le_bytes());
                out.extend_from_slice(&t.qty.to_le_bytes());
            }
        }

        let num_id = parse_canonical_u64(&t.id);
        let mut flags = 0u8;
        if t.buy {
            flags |= FLAG_BUY;
        }
        if num_id.is_some() {
            flags |= FLAG_NUMERIC_ID;
        }
        if t.aggregated {
            flags |= FLAG_AGGREGATED;
        }
        out.push(flags);

        if let Some(n) = num_id {
            let cur = n as i64;
            varint::put_i(&mut out, cur.wrapping_sub(prev_num_id));
            prev_num_id = cur;
        } else {
            let bytes = t.id.as_bytes();
            varint::put_u(&mut out, bytes.len() as u64);
            out.extend_from_slice(bytes);
        }
    }

    Ok(out)
}

/// Visit every print in a block written by `encode` without allocating a `Vec`
/// or `String` trade ids. Calls `f(time, price, qty, buy, numeric_id)`.
pub fn visit(bytes: &[u8], base_time: i64, mut f: impl FnMut(i64, f64, f64, bool, Option<u64>)) -> Result<(), CodecError> {
    let mut r = Reader::new(bytes);
    let fmt = r.u8().ok_or(CodecError::Truncated)?;
    let count = r.u().ok_or(CodecError::Truncated)?;
    let scales = match fmt {
        FMT_SCALED => {
            let ps = r.u8().ok_or(CodecError::Truncated)?;
            let qs = r.u8().ok_or(CodecError::Truncated)?;
            if ps > MAX_SCALE || qs > MAX_SCALE {
                return Err(CodecError::BadVersion(fmt));
            }
            Some((pow10(ps), pow10(qs)))
        }
        FMT_FLOAT => None,
        other => return Err(CodecError::BadVersion(other)),
    };

    let mut prev_time = base_time;
    let mut prev_price_ticks = 0i64;
    let mut prev_num_id = 0i64;

    for _ in 0..count {
        let dt = r.i().ok_or(CodecError::Truncated)?;
        let time = prev_time.wrapping_add(dt);
        prev_time = time;

        let (price, qty) = match scales {
            Some((pf, qf)) => {
                let dp = r.i().ok_or(CodecError::Truncated)?;
                let q_ticks = r.u().ok_or(CodecError::Truncated)?;
                let p_ticks = prev_price_ticks.wrapping_add(dp);
                prev_price_ticks = p_ticks;
                (p_ticks as f64 / pf, q_ticks as f64 / qf)
            }
            None => {
                let pb: [u8; 8] = r.take(8).ok_or(CodecError::Truncated)?.try_into().map_err(|_| CodecError::Truncated)?;
                let qb: [u8; 8] = r.take(8).ok_or(CodecError::Truncated)?.try_into().map_err(|_| CodecError::Truncated)?;
                (f64::from_le_bytes(pb), f64::from_le_bytes(qb))
            }
        };

        let flags = r.u8().ok_or(CodecError::Truncated)?;
        let buy = (flags & FLAG_BUY) != 0;
        let num_id = if (flags & FLAG_NUMERIC_ID) != 0 {
            let did = r.i().ok_or(CodecError::Truncated)?;
            let cur = prev_num_id.wrapping_add(did);
            if cur < 0 {
                return Err(CodecError::BadNumber(cur.to_string()));
            }
            prev_num_id = cur;
            Some(cur as u64)
        } else {
            let len = r.u().ok_or(CodecError::Truncated)? as usize;
            let raw = r.take(len).ok_or(CodecError::Truncated)?;
            if std::str::from_utf8(raw).is_err() {
                return Err(CodecError::BadNumber("invalid utf-8 trade id".into()));
            }
            None
        };

        f(time, price, qty, buy, num_id);
    }

    if r.is_empty() {
        Ok(())
    } else {
        Err(CodecError::TrailingBytes)
    }
}

/// Decode a block written by `encode`.
pub fn decode(bytes: &[u8], base_time: i64) -> Result<Vec<RawTrade>, CodecError> {
    let mut r = Reader::new(bytes);
    let fmt = r.u8().ok_or(CodecError::Truncated)?;
    let count = r.u().ok_or(CodecError::Truncated)?;
    let scales = match fmt {
        FMT_SCALED => {
            let ps = r.u8().ok_or(CodecError::Truncated)?;
            let qs = r.u8().ok_or(CodecError::Truncated)?;
            if ps > MAX_SCALE || qs > MAX_SCALE {
                return Err(CodecError::BadVersion(fmt));
            }
            Some((pow10(ps), pow10(qs)))
        }
        FMT_FLOAT => None,
        other => return Err(CodecError::BadVersion(other)),
    };

    // Every trade is at least 4 bytes; cap initial allocation against hostile counts.
    let mut out = Vec::with_capacity((count as usize).min(bytes.len() / 4 + 1));
    let mut prev_time = base_time;
    let mut prev_price_ticks = 0i64;
    let mut prev_num_id = 0i64;

    for _ in 0..count {
        let dt = r.i().ok_or(CodecError::Truncated)?;
        let time = prev_time.wrapping_add(dt);
        prev_time = time;

        let (price, qty) = match scales {
            Some((pf, qf)) => {
                let dp = r.i().ok_or(CodecError::Truncated)?;
                let q_ticks = r.u().ok_or(CodecError::Truncated)?;
                let p_ticks = prev_price_ticks.wrapping_add(dp);
                prev_price_ticks = p_ticks;
                (p_ticks as f64 / pf, q_ticks as f64 / qf)
            }
            None => {
                let pb: [u8; 8] = r.take(8).ok_or(CodecError::Truncated)?.try_into().map_err(|_| CodecError::Truncated)?;
                let qb: [u8; 8] = r.take(8).ok_or(CodecError::Truncated)?.try_into().map_err(|_| CodecError::Truncated)?;
                (f64::from_le_bytes(pb), f64::from_le_bytes(qb))
            }
        };

        let flags = r.u8().ok_or(CodecError::Truncated)?;
        let buy = (flags & FLAG_BUY) != 0;
        let aggregated = (flags & FLAG_AGGREGATED) != 0;
        let id = if (flags & FLAG_NUMERIC_ID) != 0 {
            let did = r.i().ok_or(CodecError::Truncated)?;
            let cur = prev_num_id.wrapping_add(did);
            if cur < 0 {
                return Err(CodecError::BadNumber(cur.to_string()));
            }
            prev_num_id = cur;
            (cur as u64).to_string()
        } else {
            let len = r.u().ok_or(CodecError::Truncated)? as usize;
            let raw = r.take(len).ok_or(CodecError::Truncated)?;
            String::from_utf8(raw.to_vec()).map_err(|_| CodecError::BadNumber("invalid utf-8 trade id".into()))?
        };

        out.push(RawTrade { time, price, qty, buy, id, aggregated });
    }

    if r.is_empty() {
        Ok(out)
    } else {
        Err(CodecError::TrailingBytes)
    }
}

/// Derive per-minute footprint rows from raw prints for a single UTC day.
pub fn to_minute_rows(trades: &[RawTrade], day_start: i64, step: f64) -> Vec<MinuteRow> {
    if !(step > 0.0) {
        return Vec::new();
    }
    let mut rows: BTreeMap<u32, Bar> = BTreeMap::new();
    for t in trades {
        let offset = t.time - day_start;
        if !(0..DAY).contains(&offset) {
            continue;
        }
        let minute = (offset / 60_000) as u32;
        let level = (t.price / step).floor() as i64;
        rows.entry(minute).or_default().add(level, t.qty, t.buy);
    }
    rows.into_iter().map(|(minute, bar)| MinuteRow { minute, bar }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trade(time: i64, price: f64, qty: f64, buy: bool, id: &str) -> RawTrade {
        RawTrade { time, price, qty, buy, id: id.into(), aggregated: false }
    }

    #[test]
    fn aggregated_flag_round_trips_for_scaled_and_float_blocks() {
        let base = 1_765_000_000_000;
        let scaled = vec![
            RawTrade { time: base + 1, price: 100_000.5, qty: 0.25, buy: true, id: "42".into(), aggregated: false },
            RawTrade { time: base + 2, price: 100_000.5, qty: 1.5, buy: false, id: "9001".into(), aggregated: true },
        ];
        let enc_s = encode(&scaled, base).unwrap();
        assert_eq!(enc_s[0], FMT_SCALED);
        assert_eq!(decode(&enc_s, base).unwrap(), scaled);

        let floats = vec![
            RawTrade { time: base + 1, price: 1.0 / 3.0, qty: 0.5, buy: true, id: "10".into(), aggregated: true },
            RawTrade { time: base + 2, price: 1.0 / 7.0, qty: 0.25, buy: false, id: "11".into(), aggregated: false },
        ];
        let enc_f = encode(&floats, base).unwrap();
        assert_eq!(enc_f[0], FMT_FLOAT);
        assert_eq!(decode(&enc_f, base).unwrap(), floats);
    }

    #[test]
    fn raw_trades_round_trip_exactly_with_numeric_and_string_ids() {
        let base = 1_765_000_000_000;
        let sample = vec![
            trade(base + 12, 100_000.5, 0.25, true, "1234567890"),
            trade(base + 12, 100_000.5, 0.000_125, false, "1234567891"),
            trade(base + 9, 99_999.95, 12.345_678, true, "50026323-9e93-52a0-8f0b-e1f8c4a0d55e"),
            trade(base + 500, 0.000_012_34, 1_500_000.0, false, "000123"),
            trade(base + 501, 42.0, 1.0, true, ""),
        ];
        let encoded = encode(&sample, base).unwrap();
        assert_eq!(encoded[0], FMT_SCALED, "exchange decimal prices and quantities use compact scaled mode");
        let decoded = decode(&encoded, base).unwrap();
        assert_eq!(decoded, sample);
        let mut visited = Vec::new();
        visit(&encoded, base, |time, price, qty, buy, num_id| visited.push((time, price, qty, buy, num_id))).unwrap();
        assert_eq!(
            visited,
            vec![
                (base + 12, 100_000.5, 0.25, true, Some(1_234_567_890)),
                (base + 12, 100_000.5, 0.000_125, false, Some(1_234_567_891)),
                (base + 9, 99_999.95, 12.345_678, true, None),
                (base + 500, 0.000_012_34, 1_500_000.0, false, None),
                (base + 501, 42.0, 1.0, true, None),
            ]
        );
    }

    #[test]
    fn raw_trades_with_non_decimal_floats_fall_back_and_round_trip_bit_exact() {
        let base = 1_700_000_000_000;
        let sample = vec![
            trade(base + 1, 1.0 / 3.0, 1.0 / 7.0, true, "1"),
            trade(base + 2, 1e-12, 9_876_543_210_123.5, false, "2"),
        ];
        let encoded = encode(&sample, base).unwrap();
        assert_eq!(encoded[0], FMT_FLOAT);
        let decoded = decode(&encoded, base).unwrap();
        assert_eq!(decoded, sample);
        assert_eq!(decoded[0].price.to_bits(), sample[0].price.to_bits());
        assert_eq!(decoded[0].qty.to_bits(), sample[0].qty.to_bits());
    }

    #[test]
    fn empty_truncated_and_trailing_blocks_behave_cleanly() {
        let empty = encode(&[], 0).unwrap();
        assert_eq!(decode(&empty, 0).unwrap(), vec![]);

        let sample = vec![
            trade(100, 50_000.5, 0.5, true, "99"),
            trade(150, 50_001.0, 1.25, false, "abc-1"),
        ];
        let bytes = encode(&sample, 0).unwrap();
        for cut in 0..bytes.len() {
            assert!(decode(&bytes[..cut], 0).is_err(), "cut {cut} must fail");
        }
        let mut extra = bytes.clone();
        extra.push(0);
        assert_eq!(decode(&extra, 0), Err(CodecError::TrailingBytes));
    }

    #[test]
    fn derives_minute_footprint_rows_from_raw_trades() {
        let day_start = DAY;
        let trades = vec![
            trade(day_start + 60_000, 50_000.0, 0.1, true, "1"),
            trade(day_start + 60_500, 50_000.0, 0.2, false, "2"),
            trade(day_start + 120_000, 50_010.0, 0.5, true, "3"),
        ];
        let rows = to_minute_rows(&trades, day_start, 1.0);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].minute, 1);
        assert_eq!(rows[0].bar.trades, 2);
        assert_eq!(rows[0].bar.levels.get(&50_000), Some(&(0.1, 0.2)));
        assert_eq!(rows[1].minute, 2);
        assert_eq!(rows[1].bar.trades, 1);
    }
}
