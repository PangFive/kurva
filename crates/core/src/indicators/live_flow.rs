//! The live trade tape: what was bought and sold at each price of each bar, fed
//! one trade at a time, and the rule that joins it to the history the page
//! loaded so that no trade counts twice.
//!
//! The history's rows cover the trades before the join time, the tape holds
//! those at or after it. A bar that opens at or after the join is the tape's
//! alone; the bar the join falls inside is the history's row and the tape's
//! trades added; a bar that ends before the join is the history's alone.

use std::collections::{BTreeMap, VecDeque};

use crate::ChartTimeframe;

/// Recent trades kept, to make a bar again when the join moves into it.
const LOG_KEEP: usize = 500_000;
/// Maximum live tape bars retained per chart before evicting the oldest.
pub const MAX_BARS: usize = 1_000;
/// Maximum total price levels retained across all live tape bars (~12–16 MB cap).
pub const MAX_LEVELS: usize = 200_000;

/// One trade off the stream: `buy` is the taker buying.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Print {
    pub time: i64,
    pub price: f64,
    pub qty: f64,
    pub buy: bool,
}

/// Unpacks `[time_ms, price, qty, side (1 bought, 0 sold), …]` into `Print`s,
/// skipping entries with non-finite time or a side other than `0` or `1`
/// (so `NaN`, `-1`, etc. are never counted as sells).
pub fn decode_prints(flat: &[f64]) -> Vec<Print> {
    flat.chunks_exact(4)
        .filter_map(|c| {
            let buy = if c[3] == 1.0 {
                true
            } else if c[3] == 0.0 {
                false
            } else {
                return None;
            };
            if !c[0].is_finite() {
                return None;
            }
            Some(Print { time: c[0] as i64, price: c[1], qty: c[2], buy })
        })
        .collect()
}

/// Coins, money and trades taken at one price.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Level {
    pub buy: f64,
    pub sell: f64,
    pub buy_usd: f64,
    pub sell_usd: f64,
    pub buy_trades: f64,
    pub sell_trades: f64,
}

impl Level {
    pub fn add(&mut self, other: &Level) {
        self.buy += other.buy;
        self.sell += other.sell;
        self.buy_usd += other.buy_usd;
        self.sell_usd += other.sell_usd;
        self.buy_trades += other.buy_trades;
        self.sell_trades += other.sell_trades;
    }
}

/// One bar of the tape.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BarFlow {
    /// By the price's bits: positive prices order as their bits do.
    levels: BTreeMap<u64, Level>,
    pub buy: f64,
    pub sell: f64,
    /// The running delta's highest and lowest, in the order the trades came.
    pub max_delta: f64,
    pub min_delta: f64,
    /// True when the tape captured this bar from its open (`join <= open`) without
    /// relying on a history row underneath.
    full: bool,
}

/// The row of width `step` a price falls in, by the number of rows below it.
pub fn row_key(price: f64, step: f64) -> i64 {
    (price / step + 1e-7).floor() as i64
}

impl BarFlow {
    fn add(&mut self, print: &Print) -> bool {
        let bits = print.price.to_bits();
        let inserted = !self.levels.contains_key(&bits);
        let level = self.levels.entry(bits).or_default();
        let usd = print.qty * print.price;
        if print.buy {
            level.buy += print.qty;
            level.buy_usd += usd;
            level.buy_trades += 1.0;
            self.buy += print.qty;
        } else {
            level.sell += print.qty;
            level.sell_usd += usd;
            level.sell_trades += 1.0;
            self.sell += print.qty;
        }
        let delta = self.buy - self.sell;
        self.max_delta = self.max_delta.max(delta);
        self.min_delta = self.min_delta.min(delta);
        inserted
    }

    pub fn total(&self) -> f64 {
        self.buy + self.sell
    }

    /// The bar in rows of width `step`, bottom up, as `(row number, taken)`.
    pub fn rows(&self, step: f64) -> Vec<(i64, Level)> {
        let mut out: Vec<(i64, Level)> = Vec::new();
        for (&bits, level) in &self.levels {
            let key = row_key(f64::from_bits(bits), step);
            match out.last_mut() {
                Some(last) if last.0 == key => last.1.add(level),
                _ => out.push((key, *level)),
            }
        }
        out
    }
}

/// A bar counts toward "Δ X/Y bars" only when real per-price rows hold at least this share of its volume.
pub const COVERED_SHARE: f64 = 0.9;

/// How much of a profile's range has real per-price buy/sell data (footprint rows / live tape /
/// order-flow feed) versus volume completed from OHLCV bars.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Coverage {
    /// Bars in the profile's range that have real per-price buy/sell rows.
    pub bars_covered: usize,
    /// Total bars in the profile's range.
    pub bars_total: usize,
    /// Volume backed by real per-price buy/sell rows.
    pub volume_covered: f64,
    /// Total volume across the profile (real + estimated from bars).
    pub volume_total: f64,
    /// True when the user explicitly selected OHLCV bars as the source.
    pub estimated_source: bool,
}

impl Coverage {
    /// Fraction of bars in the range with real per-price data, in `0.0..=1.0`.
    pub fn bar_ratio(&self) -> f64 {
        if self.bars_total > 0 { (self.bars_covered as f64 / self.bars_total as f64).clamp(0.0, 1.0) } else { 0.0 }
    }

    /// Fraction of total volume backed by real per-price data, in `0.0..=1.0`.
    pub fn volume_share(&self) -> f64 {
        if !self.estimated_source && self.volume_total > 0.0 && self.volume_total.is_finite() {
            (self.volume_covered / self.volume_total).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// Volume completed from OHLCV bars rather than per-price rows.
    pub fn estimated_volume(&self) -> f64 {
        if self.estimated_source {
            self.volume_total.max(0.0)
        } else {
            (self.volume_total - self.volume_covered).max(0.0)
        }
    }

    /// Percentage (`0.0..=100.0`) of total volume that is estimated from bars.
    pub fn estimated_pct(&self) -> f64 {
        if self.estimated_source {
            if self.volume_total > 0.0 && self.volume_total.is_finite() { 100.0 } else { 0.0 }
        } else if self.volume_total > 0.0 && self.volume_total.is_finite() {
            ((self.volume_total - self.volume_covered).max(0.0) / self.volume_total * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        }
    }

    /// True when at least one real per-price trade backs the delta (and source is not Bars).
    pub fn has_real_delta(&self) -> bool {
        !self.estimated_source && self.volume_covered > 0.0
    }
}

/// The part of a bar's volume its recorded per-price rows do not hold (0 where rows hold the whole bar).
/// Used to complete total volume without inventing per-price buy/sell delta.
pub fn uncovered_volume(volume: f64, held_buy: f64, held_sell: f64) -> f64 {
    let rest = volume - held_buy - held_sell;
    if rest > volume * 1e-6 && rest.is_finite() { rest } else { 0.0 }
}

/// A whole bar's volume as `(bought, sold)`, for a bar no per-price rows cover: by the bar's own
/// buyers where the exchange reports them, else `share` of it bought. Nothing for an empty bar.
pub fn uncovered(volume: f64, taker_buy: Option<f64>, share: f64) -> (f64, f64) {
    let rest = uncovered_volume(volume, 0.0, 0.0);
    if !(rest > 0.0) {
        return (0.0, 0.0);
    }
    let buy = match taker_buy {
        Some(taker) if taker.is_finite() && taker >= 0.0 => taker.clamp(0.0, rest),
        _ => rest * share.clamp(0.0, 1.0),
    };
    (buy, rest - buy)
}

/// The tape of one market on one timeframe.
pub struct LiveFlow {
    timeframe: ChartTimeframe,
    join: Option<i64>,
    bars: BTreeMap<i64, BarFlow>,
    level_count: usize,
    log: VecDeque<Print>,
    /// The newest trade let out of the log: a bar can be made again only after it.
    dropped_to: i64,
    /// Open times of bars evicted by the bar/level cap since the last drain.
    evicted: Vec<i64>,
    max_bars: usize,
    max_levels: usize,
}

impl LiveFlow {
    pub fn new(timeframe: ChartTimeframe) -> Self {
        Self::with_limits(timeframe, MAX_BARS, MAX_LEVELS)
    }

    fn with_limits(timeframe: ChartTimeframe, max_bars: usize, max_levels: usize) -> Self {
        Self {
            timeframe,
            join: None,
            bars: BTreeMap::new(),
            level_count: 0,
            log: VecDeque::new(),
            dropped_to: i64::MIN,
            evicted: Vec::new(),
            max_bars: max_bars.max(1),
            max_levels: max_levels.max(1),
        }
    }

    pub fn clear(&mut self) {
        *self = Self::with_limits(self.timeframe, self.max_bars, self.max_levels);
    }

    /// The time the history ends and the tape begins; none before either a trade or `set_join`.
    pub fn join(&self) -> Option<i64> {
        self.join
    }

    /// Open times of old tape bars evicted by the bar/level cap since the last call.
    pub fn take_evicted(&mut self) -> Vec<i64> {
        std::mem::take(&mut self.evicted)
    }

    /// Takes a trade and says which bar it went to. A trade before the join is
    /// the history's and is left out, as is one that is not a trade. With no join
    /// set, the first trade sets it.
    pub fn push(&mut self, print: Print) -> Option<i64> {
        if !(print.price.is_finite() && print.price > 0.0 && print.qty.is_finite() && print.qty > 0.0 && print.time > 0) {
            return None;
        }
        let join = *self.join.get_or_insert(print.time);
        if print.time < join {
            return None;
        }
        let open = self.timeframe.align(print.time);
        let bar = self.bars.entry(open).or_insert_with(|| BarFlow { full: join <= open, ..Default::default() });
        if bar.add(&print) {
            self.level_count += 1;
        }
        self.log.push_back(print);
        if self.log.len() > LOG_KEEP {
            if let Some(old) = self.log.pop_front() {
                self.dropped_to = self.dropped_to.max(old.time);
            }
        }
        while self.bars.len() > self.max_bars || (self.level_count > self.max_levels && self.bars.len() > 1) {
            if let Some((evicted_open, evicted_bar)) = self.bars.pop_first() {
                self.level_count = self.level_count.saturating_sub(evicted_bar.levels.len());
                self.evicted.push(evicted_open);
            } else {
                break;
            }
        }
        Some(open)
    }

    /// The history now covers everything before `at`: the trades the tape held
    /// from before it are let go. The join moves forward only, as what an
    /// earlier one would take in is no longer held.
    pub fn set_join(&mut self, at: i64) {
        self.set_join_replacing(at, |_| true);
    }

    /// Advances the join to `at` (forward only) and drops a tape bar only where
    /// `replaced(bar_open)` confirms a history row read at `at` replaces it:
    /// - A closed bar (`end(bar_open) <= at`) is dropped only when `replaced(bar_open)` is true.
    /// - The bar containing `at` (`open < at`) is rebuilt from prints `>= at` only when
    ///   `replaced(open)` is true (and `at >= current join` so the log still holds them).
    /// Bars not replaced by history are kept on the tape.
    pub fn set_join_replacing(&mut self, at: i64, mut replaced: impl FnMut(i64) -> bool) {
        let open = self.timeframe.align(at);
        let closed: Vec<i64> = self
            .bars
            .range(..open)
            .map(|(&bar_open, _)| bar_open)
            .filter(|&bar_open| self.timeframe.end(bar_open) <= at && replaced(bar_open))
            .collect();
        for bar_open in closed {
            if let Some(removed) = self.bars.remove(&bar_open) {
                self.level_count = self.level_count.saturating_sub(removed.levels.len());
            }
        }
        // The bar the join falls in is made again from the trades at or after `at`,
        // only when a history row read at `at` actually covers `[open, at)`.
        if open < at && at >= self.join.unwrap_or(i64::MIN) && at > self.dropped_to && self.bars.contains_key(&open) && replaced(open) {
            let end = self.timeframe.end(open);
            let old_levels = self.bars.get(&open).map_or(0, |b| b.levels.len());
            let mut bar = BarFlow { full: false, ..Default::default() };
            for print in self.log.iter().filter(|p| p.time >= at && p.time < end) {
                bar.add(print);
            }
            self.level_count = self.level_count.saturating_sub(old_levels);
            if bar.total() > 0.0 {
                self.level_count += bar.levels.len();
                self.bars.insert(open, bar);
            } else {
                self.bars.remove(&open);
            }
        }
        if self.join.is_none_or(|join| at > join) {
            self.join = Some(at);
            self.log.retain(|p| p.time >= at);
        }
    }

    pub fn bar(&self, open: i64) -> Option<&BarFlow> {
        self.bars.get(&open)
    }

    /// Whether the bar opening at `open` is the tape's alone.
    pub fn covers(&self, open: i64) -> bool {
        self.bars.get(&open).map_or_else(|| self.join.is_some_and(|join| join <= open), |b| b.full)
    }

    /// The open times of the bars the tape holds, oldest first.
    pub fn opens(&self) -> impl Iterator<Item = i64> + '_ {
        self.bars.keys().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::{utc, HOUR, MINUTE};

    fn print(time: i64, price: f64, qty: f64, buy: bool) -> Print {
        Print { time, price, qty, buy }
    }

    #[test]
    fn trades_fold_by_bar_and_row() {
        let t = utc(2026, 7, 14);
        let mut tape = LiveFlow::new(ChartTimeframe::M1);
        assert_eq!(tape.push(print(t + 1, 101.0, 2.0, true)), Some(t));
        tape.push(print(t + 2, 104.0, 1.0, false));
        tape.push(print(t + 3, 106.0, 4.0, false));
        assert_eq!(tape.push(print(t + MINUTE, 100.0, 1.0, true)), Some(t + MINUTE));
        let bar = tape.bar(t).unwrap();
        assert_eq!((bar.buy, bar.sell, bar.max_delta, bar.min_delta), (2.0, 5.0, 2.0, -3.0));
        let rows = bar.rows(5.0);
        assert_eq!(rows.iter().map(|(k, l)| (*k, l.buy, l.sell)).collect::<Vec<_>>(), [(20, 2.0, 1.0), (21, 0.0, 4.0)]);
        assert_eq!(rows[0].1.buy_usd, 202.0);
        assert!(tape.push(print(t, 0.0, 1.0, true)).is_none() && tape.push(print(t, 100.0, f64::NAN, true)).is_none());
    }

    #[test]
    fn the_join_leaves_the_history_its_trades_and_moves_forward_only() {
        let t = utc(2026, 7, 14);
        let mut tape = LiveFlow::new(ChartTimeframe::M1);
        tape.set_join(t + 30_000);
        assert!(tape.push(print(t + 29_999, 100.0, 1.0, true)).is_none(), "the history has it");
        tape.push(print(t + 31_000, 100.0, 1.0, true));
        tape.push(print(t + 45_000, 100.0, 2.0, false));
        tape.push(print(t + MINUTE + 1, 100.0, 3.0, true));
        assert!(!tape.covers(t) && tape.covers(t + MINUTE));
        // The history read again reaches past the first trade.
        tape.set_join(t + 40_000);
        assert_eq!((tape.bar(t).unwrap().buy, tape.bar(t).unwrap().sell), (0.0, 2.0));
        assert!(tape.push(print(t + 31_000, 100.0, 1.0, true)).is_none(), "replayed after the history has it");
        tape.set_join(t);
        assert_eq!(tape.join(), Some(t + 40_000), "never back");
        tape.set_join(t + MINUTE);
        assert!(tape.bar(t).is_none() && tape.bar(t + MINUTE).is_some());
    }

    #[test]
    fn set_join_replacing_keeps_unreplaced_closed_bars_and_drops_replaced_ones() {
        let t = utc(2026, 7, 14);
        let mut tape = LiveFlow::new(ChartTimeframe::H1);
        tape.push(print(t + 1_000, 130.0, 5.0, false));
        tape.push(print(t + HOUR + 10, 130.0, 3.0, false));
        // Reconnect in the next hour with no history row replacing either bar.
        tape.set_join_replacing(t + HOUR + 5_000, |_| false);
        assert_eq!(tape.bar(t).map(|b| b.sell), Some(5.0), "unreplaced closed bar kept");
        assert_eq!(tape.bar(t + HOUR).map(|b| b.sell), Some(3.0), "unreplaced current bar kept");
        assert_eq!(tape.join(), Some(t + HOUR + 5_000));
        // Later a history row read after bar `t`'s end replaces `t` alone.
        tape.set_join_replacing(t + HOUR + 10_000, |open| open == t);
        assert!(tape.bar(t).is_none(), "replaced closed bar dropped");
        assert_eq!(tape.bar(t + HOUR).map(|b| b.sell), Some(3.0), "current bar still unreplaced");
    }

    #[test]
    fn tape_caps_bar_count_and_level_budget_evicting_oldest_first() {
        let t = utc(2026, 7, 14);
        let mut tape = LiveFlow::with_limits(ChartTimeframe::M1, 3, 100);
        for i in 0..5 {
            tape.push(print(t + i * MINUTE + 1, 100.0, 1.0, true));
        }
        assert_eq!(tape.opens().collect::<Vec<_>>(), vec![t + 2 * MINUTE, t + 3 * MINUTE, t + 4 * MINUTE]);
        assert_eq!(tape.take_evicted(), vec![t, t + MINUTE]);

        // Level budget cap evicts oldest bars while keeping at least the newest bar.
        let mut level_capped = LiveFlow::with_limits(ChartTimeframe::M1, 100, 4);
        for p in 0..3 {
            level_capped.push(print(t + 1, 100.0 + p as f64, 1.0, true));
        }
        for p in 0..3 {
            level_capped.push(print(t + MINUTE + 1, 100.0 + p as f64, 1.0, true));
        }
        assert_eq!(level_capped.opens().collect::<Vec<_>>(), vec![t + MINUTE]);
        assert_eq!(level_capped.take_evicted(), vec![t]);
    }

    #[test]
    fn decode_prints_accepts_only_zero_or_one_side() {
        let flat = [
            1_000.0, 100.0, 2.0, 1.0,
            2_000.0, 101.0, 3.0, 0.0,
            3_000.0, 102.0, 4.0, f64::NAN,
            4_000.0, 103.0, 5.0, -1.0,
            5_000.0, 104.0, 6.0, 2.0,
            6_000.0, 105.0, 7.0, 0.5,
            f64::INFINITY, 106.0, 8.0, 1.0,
        ];
        let prints = decode_prints(&flat);
        assert_eq!(
            prints,
            vec![
                Print { time: 1_000, price: 100.0, qty: 2.0, buy: true },
                Print { time: 2_000, price: 101.0, qty: 3.0, buy: false },
            ]
        );
    }

    #[test]
    fn what_the_rows_do_not_hold_goes_by_the_buyers_else_the_share() {
        assert_eq!(uncovered(10.0, Some(7.0), 0.0), (7.0, 3.0));
        assert_eq!(uncovered(10.0, None, 1.0), (10.0, 0.0));
        assert_eq!(uncovered(10.0, Some(1.0), 0.5), (1.0, 9.0));
        assert_eq!(uncovered(10.0, Some(20.0), 0.5), (10.0, 0.0), "no more buyers than the bar holds");
        assert_eq!(uncovered(0.0, Some(5.0), 0.5), (0.0, 0.0), "an empty bar");
        assert_eq!(uncovered_volume(10.0, 1.0, 1.0), 8.0);
        assert_eq!(uncovered_volume(10.0, 6.0, 4.0), 0.0);
    }

    #[test]
    fn coverage_reports_bar_and_volume_shares_and_estimated_source() {
        let partial = Coverage { bars_covered: 1, bars_total: 2, volume_covered: 30.0, volume_total: 100.0, estimated_source: false };
        assert!((partial.bar_ratio() - 0.5).abs() < 1e-12);
        assert!((partial.volume_share() - 0.3).abs() < 1e-12);
        assert!((partial.estimated_volume() - 70.0).abs() < 1e-12);
        assert!((partial.estimated_pct() - 70.0).abs() < 1e-12);
        assert!(partial.has_real_delta());

        let none = Coverage { bars_covered: 0, bars_total: 10, volume_covered: 0.0, volume_total: 50.0, estimated_source: false };
        assert!(!none.has_real_delta());
        assert!((none.estimated_pct() - 100.0).abs() < 1e-12);

        let bars_src = Coverage { bars_covered: 0, bars_total: 10, volume_covered: 0.0, volume_total: 50.0, estimated_source: true };
        assert!(!bars_src.has_real_delta());
        assert_eq!(bars_src.volume_share(), 0.0);
        assert!((bars_src.estimated_pct() - 100.0).abs() < 1e-12);
    }
}
