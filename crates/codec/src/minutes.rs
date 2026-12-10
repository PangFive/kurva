//! The footprint as the server keeps it: a minute of one market is the levels it
//! traded at (price in steps of the market's level, rounded down) and the coins
//! taken at each, bought and sold apart, plus how many prints made it up.
//!
//! A minute's levels are packed as `varint` triples, the lowest level first:
//!
//! ```text
//! gap          varint: levels from the one before (the first: from `base`, so 0)
//! buy × 1000   varint: coins bought at the level, in thousandths
//! sell × 1000  varint: coins sold at the level, in thousandths
//! ```
//!
//! A block of rows is what a segment file deflates and checksums; this module
//! writes the rows and nothing around them. A row is:
//!
//! ```text
//! minute       varint: minute of the day, change from the row before's (the first: absolute)
//! trades       varint: prints in the minute
//! base         signed varint: the lowest level
//! levels       varint: how many triples follow
//! triples      as above
//! ```
//!
//! Rows run until the block's bytes do; the block's own header says how many
//! there are, if it needs to.

use std::collections::BTreeMap;

use crate::partition::CodecError;
use crate::varint::{self, Reader};

/// Coins are kept in thousandths.
const SCALE: f64 = 1_000.0;

/// One minute of one market: the levels it traded at and how many prints.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bar {
    /// Level (price in steps, rounded down) to the coins taken at it: bought, sold.
    pub levels: BTreeMap<i64, (f64, f64)>,
    pub trades: i64,
}

impl Bar {
    /// One print: its coins, at its level, on the side the taker took.
    pub fn add(&mut self, level: i64, qty: f64, buy: bool) {
        let at = self.levels.entry(level).or_insert((0.0, 0.0));
        if buy {
            at.0 += qty;
        } else {
            at.1 += qty;
        }
        self.trades += 1;
    }

    /// The lowest level, and the packed levels: each as the gap from the one
    /// before it and the two volumes.
    pub fn pack(&self) -> (i64, Vec<u8>) {
        let mut bytes = Vec::with_capacity(self.levels.len() * 4);
        let base = self.levels.keys().next().copied().unwrap_or(0);
        let mut last = base;
        for (level, (buy, sell)) in &self.levels {
            varint::put_u(&mut bytes, (level - last) as u64);
            varint::put_u(&mut bytes, thousandths(*buy));
            varint::put_u(&mut bytes, thousandths(*sell));
            last = *level;
        }
        (base, bytes)
    }
}

fn thousandths(coins: f64) -> u64 {
    (coins * SCALE).round().max(0.0) as u64
}

/// A packed minute read back: level, coins bought, coins sold. A blob that does
/// not end on a whole triple is an error.
pub fn unpack(base: i64, bytes: &[u8]) -> Result<Vec<(i64, f64, f64)>, CodecError> {
    let mut reader = Reader::new(bytes);
    let mut out = Vec::new();
    let mut level = base;
    while !reader.is_empty() {
        out.push(read_level(&mut reader, &mut level)?);
    }
    Ok(out)
}

fn read_level(reader: &mut Reader, level: &mut i64) -> Result<(i64, f64, f64), CodecError> {
    let (Some(gap), Some(buy), Some(sell)) = (reader.u(), reader.u(), reader.u()) else {
        return Err(CodecError::Truncated);
    };
    let gap = i64::try_from(gap).map_err(|_| CodecError::BadNumber(gap.to_string()))?;
    *level = level.checked_add(gap).ok_or_else(|| CodecError::BadNumber(gap.to_string()))?;
    Ok((*level, buy as f64 / SCALE, sell as f64 / SCALE))
}

/// One row of a block: a minute of the day and what traded in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MinuteRow {
    pub minute: u32,
    pub bar: Bar,
}

/// The rows of a block as bytes. Minutes must ascend.
pub fn encode_rows(rows: &[MinuteRow]) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::with_capacity(rows.len() * 64);
    let mut before: Option<u32> = None;
    for row in rows {
        let delta = match before {
            Some(b) if row.minute < b => return Err(CodecError::NotAscending(i64::from(row.minute))),
            Some(b) => row.minute - b,
            None => row.minute,
        };
        before = Some(row.minute);
        let (base, packed) = row.bar.pack();
        varint::put_u(&mut out, u64::from(delta));
        varint::put_u(&mut out, row.bar.trades.max(0) as u64);
        varint::put_i(&mut out, base);
        varint::put_u(&mut out, row.bar.levels.len() as u64);
        out.extend_from_slice(&packed);
    }
    Ok(out)
}

/// What `encode_rows` wrote. Bytes that stop short, or run past the rows, are an error.
pub fn decode_rows(bytes: &[u8]) -> Result<Vec<MinuteRow>, CodecError> {
    let mut reader = Reader::new(bytes);
    let mut rows: Vec<MinuteRow> = Vec::new();
    let mut minute = 0u32;
    while !reader.is_empty() {
        let (Some(delta), Some(trades), Some(base), Some(count)) = (reader.u(), reader.u(), reader.i(), reader.u()) else {
            return Err(CodecError::Truncated);
        };
        let delta = u32::try_from(delta).map_err(|_| CodecError::BadNumber(delta.to_string()))?;
        minute = minute.checked_add(delta).ok_or_else(|| CodecError::BadNumber(delta.to_string()))?;
        let trades = i64::try_from(trades).map_err(|_| CodecError::BadNumber(trades.to_string()))?;
        let mut bar = Bar { levels: BTreeMap::new(), trades };
        let mut level = base;
        for _ in 0..count {
            let (at, buy, sell) = read_level(&mut reader, &mut level)?;
            bar.levels.insert(at, (buy, sell));
        }
        rows.push(MinuteRow { minute, bar });
    }
    Ok(rows)
}

/// The level a market is recorded at: a round step about a hundred-thousandth
/// of its price (a dollar on BTC), and never finer than the price's own
/// `decimals`. The same as `levelFor` in web/src/lib/fp-minutes.ts, so the
/// browser's recording and the server's land on the same levels.
pub fn level_for(price: f64, decimals: i32) -> f64 {
    let tick = 10f64.powf(-f64::from(decimals.clamp(0, 12)));
    let raw = price * 1e-5;
    if !(raw > tick) {
        return tick;
    }
    let power = 10f64.powf(raw.log10().floor());
    let head = raw / power;
    (if head >= 5.0 { 5.0 } else if head >= 2.0 { 2.0 } else { 1.0 }) * power
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(levels: &[(i64, f64, f64)], trades: i64) -> Bar {
        Bar { levels: levels.iter().map(|&(l, b, s)| (l, (b, s))).collect(), trades }
    }

    /// Run through node on the same inputs: `levelFor` from web/src/lib/fp-minutes.ts,
    /// as `(price, decimals, level)`.
    const LEVEL_FOR_JS: &[(f64, i32, f64)] = &[
        (67123.45, 2, 0.5),
        (100000.0, 2, 1.0),
        (500000.0, 2, 5.0),
        (200000.0, 2, 2.0),
        (1000000.0, 2, 10.0),
        (3500.5, 2, 0.02),
        (2.4567, 4, 0.0001),
        (0.00001234, 8, 1e-8),
        (0.5, 6, 0.0000049999999999999996),
        (0.5, 1, 0.1),
        (1.0, 0, 1.0),
        (12.5, 3, 0.001),
        (99999.99, 2, 0.5),
        (100000.0, 0, 1.0),
        (250000.0, 1, 2.0),
        (0.0001, 12, 1e-9),
        (0.001, 15, 1e-8),
        (45000.0, -3, 1.0),
        (15000000.0, 2, 100.0),
        (123456789.0, 2, 1000.0),
        (0.35, 2, 0.01),
        (18.32, 3, 0.001),
        (4999999.0, 2, 20.0),
        (199999.0, 2, 1.0),
        (999999.0, 2, 5.0),
        (100000000.0, 0, 1000.0),
        (1000000000.0, 0, 10000.0),
        (3e-7, 10, 1e-10),
        (0.9999, 4, 0.0001),
        (77000.0, 0, 1.0),
        (1e-9, 12, 1e-12),
        (5000.0, 2, 0.05),
        (1000.0, 2, 0.01),
        (0.1, 3, 0.001),
    ];

    #[test]
    fn level_for_matches_the_browsers() {
        for &(price, decimals, want) in LEVEL_FOR_JS {
            let got = level_for(price, decimals);
            assert_eq!(got.to_bits(), want.to_bits(), "level_for({price}, {decimals}) = {got}, the browser's {want}");
        }
    }

    #[test]
    fn a_minute_packs_and_unpacks() {
        let b = bar(&[(67_000, 1.5, 0.25), (67_001, 0.0, 3.125), (67_010, 12.0, 0.001)], 9);
        let (base, bytes) = b.pack();
        assert_eq!(base, 67_000);
        let back = unpack(base, &bytes).unwrap();
        assert_eq!(back, vec![(67_000, 1.5, 0.25), (67_001, 0.0, 3.125), (67_010, 12.0, 0.001)]);
        assert_eq!(Bar::default().pack(), (0, vec![]));
        // Cut inside a triple: an error, never a short minute.
        assert_eq!(unpack(base, &bytes[..bytes.len() - 1]), Err(CodecError::Truncated));
    }

    #[test]
    fn adding_prints_sums_them_by_side() {
        let mut b = Bar::default();
        b.add(10, 0.5, true);
        b.add(10, 0.25, true);
        b.add(10, 1.0, false);
        b.add(12, 2.0, false);
        assert_eq!(b, bar(&[(10, 0.75, 1.0), (12, 0.0, 2.0)], 4));
    }

    #[test]
    fn rows_come_back_as_they_went() {
        let rows = vec![
            MinuteRow { minute: 3, bar: bar(&[(-5, 1.0, 2.0), (0, 0.5, 0.5)], 4) },
            MinuteRow { minute: 4, bar: Bar::default() },
            MinuteRow { minute: 4, bar: bar(&[(120_000, 7.125, 0.0)], 1) },
            MinuteRow { minute: 1_439, bar: bar(&[(1, 0.001, 0.002)], 2) },
        ];
        let bytes = encode_rows(&rows).unwrap();
        assert_eq!(decode_rows(&bytes).unwrap(), rows);
        assert_eq!(decode_rows(&[]).unwrap(), vec![]);
        assert_eq!(encode_rows(&[]).unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn rows_cut_short_are_an_error_not_a_panic() {
        let rows = vec![
            MinuteRow { minute: 10, bar: bar(&[(100, 1.0, 1.0), (105, 2.0, 0.0), (130, 0.0, 4.0)], 6) },
            MinuteRow { minute: 11, bar: bar(&[(101, 3.0, 3.0)], 2) },
        ];
        let bytes = encode_rows(&rows).unwrap();
        let mut whole = 0;
        for cut in 0..bytes.len() {
            // Every prefix either is a clean run of rows or an error.
            match decode_rows(&bytes[..cut]) {
                Ok(got) => {
                    assert!(got.len() < rows.len() && got == rows[..got.len()], "cut {cut}");
                    whole += 1;
                }
                Err(e) => assert_eq!(e, CodecError::Truncated, "cut {cut}"),
            }
        }
        // Only the empty prefix and the one after the first row are whole.
        assert_eq!(whole, 2);
        // A row claiming levels that are not there.
        assert_eq!(decode_rows(&[1, 1, 0, 5, 0, 0, 0]), Err(CodecError::Truncated));
    }

    #[test]
    fn minutes_must_ascend_and_fit() {
        let rows = [MinuteRow { minute: 5, bar: Bar::default() }, MinuteRow { minute: 4, bar: Bar::default() }];
        assert_eq!(encode_rows(&rows), Err(CodecError::NotAscending(4)));
        // A minute delta past u32.
        let mut bytes = Vec::new();
        varint::put_u(&mut bytes, u64::MAX);
        for rest in [0, 0, 0] {
            varint::put_u(&mut bytes, rest);
        }
        assert!(matches!(decode_rows(&bytes), Err(CodecError::BadNumber(_))));
    }
}
