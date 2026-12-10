//! A block of big taker orders (what the bubbles are drawn from), as the server
//! keeps them: a count, then each order as its change from the one before.
//!
//! ```text
//! count                              varint
//! an order each:
//!   dt                               varint: milliseconds after the one before (the first: after `base_time`)
//!   price                            signed varint: change in steps of 10^-decimals (the first: from 0)
//!   qty × 1e6                        varint: millionths of a coin
//!   trades << 1 | buy                varint: prints it joins, low bit set where the taker bought
//! ```
//!
//! The block's `base_time` and the market's price `decimals` live in the
//! segment's header, not here; both sides pass them in.

use muara_core::indicators::big_traders::Trade;

use crate::partition::CodecError;
use crate::varint::{self, Reader};

const QTY_SCALE: f64 = 1_000_000.0;

fn step(decimals: u32) -> f64 {
    10f64.powi(decimals.min(12) as i32)
}

/// The orders as bytes: oldest first, none before `base_time`.
pub fn encode(orders: &[Trade], decimals: u32, base_time: i64) -> Result<Vec<u8>, CodecError> {
    let scale = step(decimals);
    let mut out = Vec::with_capacity(orders.len() * 12 + 4);
    varint::put_u(&mut out, orders.len() as u64);
    let (mut time, mut price) = (base_time, 0i64);
    for o in orders {
        if o.time < time {
            return Err(CodecError::NotAscending(o.time));
        }
        let units = (o.price * scale).round() as i64;
        varint::put_u(&mut out, (o.time - time) as u64);
        varint::put_i(&mut out, units.wrapping_sub(price));
        varint::put_u(&mut out, (o.qty * QTY_SCALE).round().max(0.0) as u64);
        varint::put_u(&mut out, (u64::from(o.trades) << 1) | u64::from(o.buy));
        time = o.time;
        price = units;
    }
    Ok(out)
}

/// What `encode` wrote. Bytes that stop short or run past the orders are an error.
pub fn decode(bytes: &[u8], decimals: u32, base_time: i64) -> Result<Vec<Trade>, CodecError> {
    let scale = step(decimals);
    let mut reader = Reader::new(bytes);
    let count = reader.u().ok_or(CodecError::Truncated)?;
    // An order is at least four bytes: a count claiming more than the bytes can hold is cut short.
    let mut out = Vec::with_capacity((count as usize).min(bytes.len() / 4 + 1));
    let (mut time, mut price) = (base_time, 0i64);
    for _ in 0..count {
        let (Some(dt), Some(change), Some(qty), Some(tag)) = (reader.u(), reader.i(), reader.u(), reader.u()) else {
            return Err(CodecError::Truncated);
        };
        let dt = i64::try_from(dt).map_err(|_| CodecError::BadNumber(dt.to_string()))?;
        time = time.checked_add(dt).ok_or_else(|| CodecError::BadNumber(dt.to_string()))?;
        price = price.wrapping_add(change);
        let trades = u32::try_from(tag >> 1).map_err(|_| CodecError::BadNumber((tag >> 1).to_string()))?;
        out.push(Trade { time, price: price as f64 / scale, qty: qty as f64 / QTY_SCALE, buy: tag & 1 == 1, trades });
    }
    if reader.is_empty() { Ok(out) } else { Err(CodecError::TrailingBytes) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(time: i64, price: f64, qty: f64, buy: bool, trades: u32) -> Trade {
        Trade { time, price, qty, buy, trades }
    }

    fn sample() -> Vec<Trade> {
        vec![
            order(1_700_000_000_005, 67_123.45, 12.5, true, 3),
            order(1_700_000_000_005, 67_123.4, 0.000_001, false, 1),
            order(1_700_000_000_990, 67_200.0, 250.123_456, true, 41),
            order(1_700_000_061_000, 66_999.95, 1.0, false, 7),
        ]
    }

    #[test]
    fn orders_come_back_as_they_went() {
        let orders = sample();
        let bytes = encode(&orders, 2, 1_700_000_000_000).unwrap();
        assert_eq!(decode(&bytes, 2, 1_700_000_000_000).unwrap(), orders);
        let empty = encode(&[], 2, 0).unwrap();
        assert_eq!(empty, vec![0]);
        assert_eq!(decode(&empty, 2, 0).unwrap(), vec![]);
        // A coarser market: prices on whole units.
        let whole = vec![order(10, 2_500.0, 4.0, true, 2), order(12, 2_499.0, 1.5, false, 1)];
        assert_eq!(decode(&encode(&whole, 0, 0).unwrap(), 0, 0).unwrap(), whole);
    }

    #[test]
    fn orders_cut_short_are_an_error_not_a_panic() {
        let bytes = encode(&sample(), 2, 1_700_000_000_000).unwrap();
        for cut in 0..bytes.len() {
            assert_eq!(decode(&bytes[..cut], 2, 1_700_000_000_000), Err(CodecError::Truncated), "cut {cut}");
        }
        let mut more = bytes.clone();
        more.push(0);
        assert_eq!(decode(&more, 2, 1_700_000_000_000), Err(CodecError::TrailingBytes));
        // A count that no bytes could hold.
        let mut huge = Vec::new();
        varint::put_u(&mut huge, u64::MAX);
        assert_eq!(decode(&huge, 2, 0), Err(CodecError::Truncated));
    }

    #[test]
    fn time_must_not_run_backwards() {
        let back = vec![order(100, 1.0, 1.0, true, 1), order(99, 1.0, 1.0, true, 1)];
        assert_eq!(encode(&back, 2, 0), Err(CodecError::NotAscending(99)));
        assert_eq!(encode(&back[..1], 2, 101), Err(CodecError::NotAscending(100)));
    }
}
