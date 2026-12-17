//! Big traders: a market's large aggressive trades, each marked where it
//! printed and sized against the run of large trades before it; and, where
//! asked, the zones those trades leave on their bars, held until price trades
//! back through them.
//!
//! What a trade is weighed against is a ceiling: the mean of every trade let
//! through so far plus `std_dev` of their sample standard deviations. The
//! ceiling only moves when it shifts by 5% or more, and every mark is sized
//! against it as it last stood: at the ceiling a mark is drawn at the largest
//! size and the strongest fill, below it in proportion, down to the smallest.
//!
//! A zone is two ticks either side of a trade's price, starting at the right
//! edge of its bar. It holds price as support when the bar closed above it or
//! the trade stood under the bar's body, else as resistance, and ends at the
//! first later bar whose body (or, where asked, whose wick) crosses it, after
//! `zone_bars` bars, or at the next session's first bar.

use crate::time::DAY;
use crate::Candle;

/// One large trade as the feed sends it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trade {
    pub time: i64,
    pub price: f64,
    /// In coins.
    pub qty: f64,
    /// The taker bought.
    pub buy: bool,
    /// How many of the exchange's own trades the print is made of.
    pub trades: u32,
}

/// The longest gap between two fills of one order, in milliseconds.
const JOIN_MS: i64 = 5;

/// The fills of a market's live trade stream joined into taker orders, as
/// the reference's server joins them: a fill goes into the open order where it
/// is the same side, no more than five milliseconds after the order's last
/// fill, and on through the book the way the order was going (a buyer's fills
/// no lower than the last, a seller's no higher); else it starts the next.
/// An order's price is its fills' volume-weighted price, its time its last
/// fill's. Measured against the reference on Bybit BTCUSDT, 415 of 415 orders
/// came out the same.
#[derive(Clone, Debug, Default)]
pub struct Aggregator {
    closed: Vec<Trade>,
    /// The order still taking fills, its price times coins, and its last fill's price.
    open: Option<(Trade, f64, f64)>,
    /// The smallest fill seen: the market's lot, near enough.
    min_fill: f64,
    /// The most closed orders held; the oldest are let go past it.
    keep: usize,
    /// Orders of no more than this many of the smallest fills are not held: the
    /// reference's own floor for what a chart opens on, and what keeps a day of
    /// a busy market's orders in memory.
    floor_fills: f64,
}

impl Aggregator {
    pub fn new(keep: usize, floor_fills: f64) -> Self {
        Self { keep: keep.max(1), floor_fills: floor_fills.max(0.0), ..Self::default() }
    }

    /// One fill, oldest first; a fill older than the open order's is left out.
    /// Calls `on_close` whenever the previous open order closes and passes the floor.
    pub fn push_with(&mut self, time: i64, price: f64, qty: f64, buy: bool, mut on_close: impl FnMut(Trade)) {
        if !(qty > 0.0 && price > 0.0 && qty.is_finite() && price.is_finite()) {
            return;
        }
        if self.min_fill == 0.0 || qty < self.min_fill {
            self.min_fill = qty;
        }
        if let Some((o, notional, last)) = self.open.as_mut() {
            if time < o.time {
                return;
            }
            let onward = if buy { price >= *last } else { price <= *last };
            if o.buy == buy && time - o.time <= JOIN_MS && onward {
                *last = price;
                *notional += price * qty;
                o.qty += qty;
                o.trades += 1;
                o.time = time;
                o.price = *notional / o.qty;
                return;
            }
        }
        if let Some((o, _, _)) = self.open.take().filter(|(o, _, _)| o.qty > self.min_fill * self.floor_fills + 1e-12) {
            on_close(o);
        }
        self.open = Some((Trade { time, price, qty, buy, trades: 1 }, price * qty, price));
    }

    /// One fill, oldest first; a fill older than the open order's is left out.
    pub fn push(&mut self, time: i64, price: f64, qty: f64, buy: bool) {
        let mut closed = None;
        self.push_with(time, price, qty, buy, |o| closed = Some(o));
        if let Some(o) = closed {
            self.closed.push(o);
            if self.closed.len() > self.keep * 2 {
                let cut = self.closed.len() - self.keep;
                self.closed.drain(..cut);
            }
        }
    }

    /// Every order joined so far with more coins than `floor`, oldest first, the open one last.
    pub fn orders(&self, floor: f64) -> Vec<Trade> {
        let start = self.closed.len().saturating_sub(self.keep);
        self.closed[start..].iter().copied().chain(self.open.map(|(o, _, _)| o)).filter(|o| o.qty > floor).collect()
    }

    /// The orders joined and closed since the last call, oldest first, taken out of
    /// the aggregator; the open one stays. For a recorder that writes orders down
    /// as they close: each comes out once. `orders` does not see them after.
    pub fn take_closed(&mut self) -> Vec<Trade> {
        std::mem::take(&mut self.closed)
    }

    /// The open order, closed and taken out: for a recorder shutting down, or
    /// reading a quiet market's last order. Held to the same floor a closing order is.
    pub fn flush_open(&mut self) -> Option<Trade> {
        let floor = self.min_fill * self.floor_fills + 1e-12;
        self.open.take().map(|(o, _, _)| o).filter(|o| o.qty > floor)
    }

    /// The time of the first order held, if any.
    pub fn first_time(&self) -> Option<i64> {
        let start = self.closed.len().saturating_sub(self.keep);
        self.closed.get(start).or(self.open.as_ref().map(|(o, _, _)| o)).map(|o| o.time)
    }

    pub fn clear(&mut self) {
        *self = Self::new(self.keep, self.floor_fills);
    }
}

/// What a mark stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// Each aggregate trade, as the exchange reports it.
    Aggregated,
    /// The aggregate trades of one taker order (the same millisecond, the same
    /// side) joined, at their volume-weighted price.
    Orders,
}

/// Which trades leave a zone, by how they stand to their bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoneMode {
    All,
    /// A trade against its bar: a sell on a bar that closed up, a buy on one that did not.
    ReverseOnly,
    /// A trade with its bar.
    TrendOnly,
    None,
}

impl ZoneMode {
    pub fn from_index(i: i64) -> Self {
        match i {
            1 => Self::ReverseOnly,
            2 => Self::TrendOnly,
            3 => Self::None,
            _ => Self::All,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    pub input: Input,
    /// The least a trade must be, in coins.
    pub filter_min: f64,
    /// The most a trade may be, in coins; none above 0.
    pub filter_max: f64,
    pub std_dev: f64,
    pub min_size: f64,
    pub max_size: f64,
    /// Percent.
    pub min_opacity: f64,
    /// Percent.
    pub max_opacity: f64,
    /// Marks are outlines only.
    pub hollow: bool,
    pub zones: bool,
    /// Only a bar's largest trade leaves a zone.
    pub biggest_only: bool,
    /// For a trade outside its bar's body.
    pub shadow_mode: ZoneMode,
    /// For a trade inside its bar's body.
    pub body_mode: ZoneMode,
    /// The longest a zone runs, in bars; 0 for as long as price leaves it be.
    pub zone_bars: usize,
    /// A zone ends where a session (a UTC day) begins.
    pub reset_session: bool,
    /// A bar's wick crossing a zone ends it, not only its body.
    pub trigger_shadow: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            input: Input::Aggregated,
            filter_min: 30.0,
            filter_max: 0.0,
            std_dev: 2.5,
            min_size: 0.2,
            max_size: 2.0,
            min_opacity: 10.0,
            max_opacity: 40.0,
            hollow: false,
            zones: false,
            biggest_only: false,
            shadow_mode: ZoneMode::All,
            body_mode: ZoneMode::TrendOnly,
            zone_bars: 10,
            reset_session: false,
            trigger_shadow: false,
        }
    }
}

/// A trade on the chart, sized and shaded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    /// The bar it printed in.
    pub bar: usize,
    pub trade: Trade,
    /// Between the least and the largest size; a marker's half-width is eight pixels a unit.
    pub size: f64,
    /// Of its fill, 0 to 1; 0 is an outline alone.
    pub opacity: f64,
}

/// What a zone left behind holds price as.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zone {
    /// The bar its trade printed in; the zone starts at that bar's right edge.
    pub bar: usize,
    pub price: f64,
    pub low: f64,
    pub high: f64,
    pub buy: bool,
    /// Held as support (its foot is the line price must stay above), else resistance.
    pub support: bool,
    /// The bar position (a bar's middle is its index) where it stopped; none
    /// while price still leaves it be.
    pub end: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    pub marks: Vec<Mark>,
    pub zones: Vec<Zone>,
    /// What the marks are sized against; 0 until two trades are in.
    pub ceiling: f64,
}

/// How far the ceiling has to move before the marks are sized again.
const CEILING_STEP: f64 = 0.05;

/// Whether a trade is let through.
fn passes(t: &Trade, o: &Options) -> bool {
    t.qty > 0.0 && t.qty >= o.filter_min && !(o.filter_max > 0.0 && t.qty > o.filter_max)
}

/// One taker order's aggregate trades joined: the same millisecond and side, one after another.
fn join(trades: &[Trade]) -> Vec<Trade> {
    let mut out: Vec<Trade> = Vec::with_capacity(trades.len());
    let mut notional = 0.0;
    for t in trades {
        match out.last_mut() {
            Some(last) if last.time == t.time && last.buy == t.buy => {
                notional += t.price * t.qty;
                last.qty += t.qty;
                last.trades += t.trades;
                last.price = notional / last.qty;
            }
            _ => {
                notional = t.price * t.qty;
                out.push(*t);
            }
        }
    }
    out
}

/// How a window's ceiling is computed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScaleMethod {
    /// Mean plus `std_dev` sample deviations (original reference scaling).
    Auto,
    /// Single largest trade in the window (peak max, as Volume Bubble Delta scales).
    Peak,
}

/// What a mark's size is weighed against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeScale {
    /// Every trade let through so far, the ceiling moving only by 5% or more: the reference's.
    Reference,
    /// The trades of the bars on screen.
    Visible,
    /// The trades of the mark's own UTC hour.
    Hour1,
    /// The trades of the mark's own 4-hour UTC block.
    Hour4,
    /// The trades of the mark's own UTC day.
    Daily,
    /// The trades of the mark's own week, Monday 00:00 UTC on.
    Weekly,
    /// The trades of the mark's own UTC calendar month.
    Monthly,
    /// The trades of the last this many bars up to the last bar on screen.
    Lookback(usize),
}

/// Mean plus `std_dev` sample deviations of `qtys`; a lone trade is its own ceiling, none none.
fn ceiling_of(qtys: impl Iterator<Item = f64>, std_dev: f64) -> f64 {
    let (mut n, mut mean, mut m2) = (0.0f64, 0.0f64, 0.0f64);
    for q in qtys {
        n += 1.0;
        let d = q - mean;
        mean += d / n;
        m2 += d * (q - mean);
    }
    match n {
        x if x < 1.0 => 0.0,
        x if x < 2.0 => mean,
        _ => mean + (m2 / (n - 1.0)).sqrt() * std_dev,
    }
}

/// Ceiling of `qtys` under `method`: either `mean + std_dev * sd` or the single largest trade.
fn ceiling_with(qtys: impl Iterator<Item = f64>, method: ScaleMethod, std_dev: f64) -> f64 {
    match method {
        ScaleMethod::Auto => ceiling_of(qtys, std_dev),
        ScaleMethod::Peak => qtys.fold(0.0f64, f64::max),
    }
}

/// The UTC time bucket `[start, end)` containing `time` for period-based scaling modes.
fn period_span(time: i64, scale: SizeScale) -> std::ops::Range<i64> {
    match scale {
        SizeScale::Hour1 => {
            let s = time.div_euclid(crate::time::HOUR) * crate::time::HOUR;
            s..(s + crate::time::HOUR)
        }
        SizeScale::Hour4 => {
            let u = 4 * crate::time::HOUR;
            let s = time.div_euclid(u) * u;
            s..(s + u)
        }
        SizeScale::Daily => crate::indicators::volume_bubbles::period(time, false),
        SizeScale::Weekly => crate::indicators::volume_bubbles::period(time, true),
        SizeScale::Monthly => {
            let c = crate::time::civil(time);
            crate::time::utc(c.year, i64::from(c.month0), 1)..crate::time::utc(c.year, i64::from(c.month0) + 1, 1)
        }
        _ => 0..0,
    }
}

/// The marks sized again against `scale`'s window using `method`: either the
/// reference's auto `mean + std_dev * sd` or the window's peak `max` trade.
/// The ceiling given back is the one the last bar on screen is weighed against.
pub fn rescale(out: &mut Output, bars: &[Candle], scale: SizeScale, method: ScaleMethod, shown: std::ops::Range<usize>, o: &Options) {
    if out.marks.is_empty() || bars.is_empty() || (scale == SizeScale::Reference && method == ScaleMethod::Auto) {
        return;
    }
    let shown = shown.start.min(bars.len())..shown.end.min(bars.len()).max(shown.start.min(bars.len()));
    let window = |from: usize, to: usize| ceiling_with(out.marks.iter().filter(|m| m.bar >= from && m.bar < to).map(|m| m.trade.qty), method, o.std_dev);
    match scale {
        SizeScale::Reference => {
            let ceiling = ceiling_with(out.marks.iter().map(|m| m.trade.qty), method, o.std_dev);
            if ceiling > 0.0 {
                out.ceiling = ceiling;
                for m in &mut out.marks {
                    (m.size, m.opacity) = look(m.trade.qty, ceiling, o);
                }
            }
        }
        SizeScale::Visible | SizeScale::Lookback(_) => {
            let from = if let SizeScale::Lookback(n) = scale { shown.end.saturating_sub(n.max(1)) } else { shown.start };
            let ceiling = window(from, shown.end);
            if ceiling > 0.0 {
                out.ceiling = ceiling;
                for m in &mut out.marks {
                    (m.size, m.opacity) = look(m.trade.qty, ceiling, o);
                }
            }
        }
        SizeScale::Hour1 | SizeScale::Hour4 | SizeScale::Daily | SizeScale::Weekly | SizeScale::Monthly => {
            let mut kept: Vec<(std::ops::Range<i64>, f64)> = Vec::new();
            let last = shown.end.checked_sub(1).and_then(|i| bars.get(i)).map(|b| period_span(b.open_time, scale));
            for i in 0..out.marks.len() {
                let span = period_span(bars[out.marks[i].bar].open_time, scale);
                let ceiling = match kept.iter().find(|(r, _)| *r == span) {
                    Some((_, c)) => *c,
                    None => {
                        let c = ceiling_with(out.marks.iter().filter(|m| span.contains(&bars[m.bar].open_time)).map(|m| m.trade.qty), method, o.std_dev);
                        kept.push((span.clone(), c));
                        c
                    }
                };
                if ceiling > 0.0 {
                    let m = &mut out.marks[i];
                    (m.size, m.opacity) = look(m.trade.qty, ceiling, o);
                }
            }
            if let Some(c) = last.and_then(|span| kept.iter().find(|(r, _)| *r == span)).map(|(_, c)| *c).filter(|&c| c > 0.0) {
                out.ceiling = c;
            }
        }
    }
}

/// A mark's size and fill against the ceiling.
pub fn look(qty: f64, ceiling: f64, o: &Options) -> (f64, f64) {
    let size = if ceiling != 0.0 { o.max_size * qty / ceiling } else { o.max_size };
    // As the reference clamps: the largest wins where the two cross.
    let size = size.max(o.min_size).min(o.max_size);
    let span = ((o.max_opacity.min(100.0) - o.min_opacity) / 100.0).max(0.0);
    let opacity = if o.hollow || ceiling == 0.0 { 0.0 } else { qty / ceiling * span * 100.0 + o.min_opacity };
    (size, opacity.clamp(0.0, 100.0) / 100.0)
}

/// Where a trade's zone sits on its bar and what it holds, or none where its mode leaves it out.
fn zone_of(bar: &Candle, index: usize, t: &Trade, tick: f64, o: &Options) -> Option<Zone> {
    let up = bar.close > bar.open;
    let reverse = if up { !t.buy } else { t.buy };
    let (body_low, body_high) = (bar.open.min(bar.close), bar.open.max(bar.close));
    let in_wick = t.price < body_low || t.price > body_high;
    let allowed = match if in_wick { o.shadow_mode } else { o.body_mode } {
        ZoneMode::None => false,
        ZoneMode::All => true,
        ZoneMode::ReverseOnly => reverse,
        ZoneMode::TrendOnly => !reverse,
    };
    if !allowed {
        return None;
    }
    let held_below = if in_wick { t.price < body_high } else { t.price >= bar.open };
    let (high, low) = (t.price + tick, t.price - tick);
    // A bar that closed over the zone makes it support whatever the trade said.
    let support = bar.close >= high || held_below;
    Some(Zone { bar: index, price: t.price, low, high, buy: t.buy, support, end: None })
}

/// Whether `bar` ends `zone`: it crossed the zone's line, or the zone ran its length.
fn ends(zone: &Zone, bar: &Candle, index: usize, o: &Options) -> bool {
    let (low, high) = if o.trigger_shadow { (bar.low, bar.high) } else { (bar.open.min(bar.close), bar.open.max(bar.close)) };
    (o.zone_bars != 0 && index - zone.bar >= o.zone_bars) || (zone.support && low < zone.low) || (!zone.support && high > zone.high)
}

/// The marks and zones for `bars` (oldest first, the last `closed` of them
/// closed and any after still forming) from `trades` (oldest first), with
/// `tick` the market's price step.
pub fn build(bars: &[Candle], closed: usize, tick: f64, trades: &[Trade], o: &Options) -> Output {
    let Some(first) = bars.first() else { return Output::default() };
    let joined;
    let trades = match o.input {
        Input::Aggregated => trades,
        Input::Orders => {
            joined = join(trades);
            &joined
        }
    };
    let mut out = Output::default();
    let (mut n, mut mean, mut m2) = (0.0f64, 0.0f64, 0.0f64);
    for t in trades.iter().filter(|t| t.time >= first.open_time && passes(t, o)) {
        // At its price on the tick grid, as the reference reads an order's weighted price.
        let t = &Trade { price: if tick > 0.0 { (t.price / tick).round() * tick } else { t.price }, ..*t };
        let bar = bars.partition_point(|b| b.open_time <= t.time) - 1;
        n += 1.0;
        let d = t.qty - mean;
        mean += d / n;
        m2 += d * (t.qty - mean);
        if n > 1.0 {
            let ceiling = mean + (m2 / (n - 1.0)).sqrt() * o.std_dev;
            if out.ceiling == 0.0 || ((ceiling - out.ceiling) / ceiling).abs() >= CEILING_STEP {
                out.ceiling = ceiling;
            }
        }
        out.marks.push(Mark { bar, trade: *t, size: 0.0, opacity: 0.0 });
    }
    for m in &mut out.marks {
        (m.size, m.opacity) = look(m.trade.qty, out.ceiling, o);
    }
    if !o.zones || !(tick > 0.0) {
        return out;
    }
    let closed = closed.min(bars.len());
    let mut from = 0;
    while from < out.marks.len() {
        let bar = out.marks[from].bar;
        let to = from + out.marks[from..].iter().take_while(|m| m.bar == bar).count();
        if bar < closed {
            let here = &out.marks[from..to];
            // The first of the largest, where only the largest counts.
            let biggest = here.iter().fold(None::<&Mark>, |best, m| if best.is_none_or(|b| m.trade.qty > b.trade.qty) { Some(m) } else { best });
            let chosen: Vec<&Mark> = if o.biggest_only { biggest.into_iter().collect() } else { here.iter().collect() };
            for m in chosen {
                let Some(mut zone) = zone_of(&bars[bar], bar, &m.trade, tick, o) else { continue };
                for (i, later) in bars.iter().enumerate().skip(bar + 1) {
                    if o.reset_session && later.open_time.div_euclid(DAY) != bars[i - 1].open_time.div_euclid(DAY) {
                        zone.end = Some(i as f64 - 1.0);
                        break;
                    }
                    if ends(&zone, later, i, o) {
                        zone.end = Some(i as f64);
                        break;
                    }
                }
                out.zones.push(zone);
            }
        }
        from = to;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fills(list: &[(i64, f64, f64, bool)]) -> Aggregator {
        let mut a = Aggregator::new(1_000, 0.0);
        for &(t, p, q, buy) in list {
            a.push(t, p, q, buy);
        }
        a
    }

    #[test]
    fn the_fills_of_one_taker_order_are_joined_at_their_weighted_price() {
        // A sell sweep over 3 ms, a buy at once after, then the same seller 7 ms on: three orders.
        let a = fills(&[(100, 50.0, 1.0, false), (101, 49.0, 3.0, false), (103, 48.0, 1.0, false), (103, 48.5, 2.0, true), (110, 48.0, 1.0, false)]);
        let all = a.orders(0.0);
        assert_eq!(all.len(), 3);
        assert_eq!((all[0].time, all[0].qty, all[0].trades, all[0].buy), (103, 5.0, 3, false));
        assert!((all[0].price - (50.0 + 147.0 + 48.0) / 5.0).abs() < 1e-12, "the volume-weighted price");
        assert_eq!((all[1].qty, all[1].buy), (2.0, true));
        assert_eq!(all[2].time, 110, "the open order is told too");
        assert_eq!(a.first_time(), Some(103));
    }

    #[test]
    fn a_fill_back_up_the_book_starts_another_order() {
        // A seller sweeps 100 down to 98; one at 99 a millisecond on is the next order.
        let a = fills(&[(0, 100.0, 1.0, false), (1, 98.0, 1.0, false), (2, 99.0, 1.0, false), (3, 99.0, 1.0, false)]);
        assert_eq!(a.orders(0.0).iter().map(|o| (o.qty, o.trades)).collect::<Vec<_>>(), vec![(2.0, 2), (2.0, 2)]);
    }

    #[test]
    fn a_gap_over_five_milliseconds_starts_another_order() {
        let a = fills(&[(0, 10.0, 1.0, true), (5, 10.0, 1.0, true), (11, 10.0, 1.0, true)]);
        assert_eq!(a.orders(0.0).iter().map(|o| o.qty).collect::<Vec<_>>(), vec![2.0, 1.0]);
    }

    #[test]
    fn orders_of_a_few_lots_are_not_held_and_the_oldest_go_past_the_keep() {
        let mut a = Aggregator::new(2, 20.0);
        // The lot is 0.001: an order of 0.02 or less is let go once closed.
        for (i, q) in [0.001, 0.02, 0.5, 0.03, 0.9, 1.5].into_iter().enumerate() {
            a.push(i as i64 * 100, 100.0, q, i % 2 == 0);
        }
        assert_eq!(a.orders(0.0).iter().map(|o| o.qty).collect::<Vec<_>>(), vec![0.03, 0.9, 1.5], "two closed kept, the open one last");
        assert_eq!(a.orders(1.0).len(), 1, "and over a floor asked for");
    }

    #[test]
    fn draining_closed_orders_gives_what_orders_lists_and_leaves_the_open_one() {
        // Buys joining at 100/101, a sell, a buy a second later, two sells joining, a last buy left open.
        let seq = [
            (1_000, 100.0, 1.0, true),
            (1_002, 101.0, 2.0, true),
            (1_100, 99.0, 0.5, false),
            (2_100, 102.0, 4.0, true),
            (2_300, 98.0, 1.5, false),
            (2_303, 97.0, 0.5, false),
            (3_000, 100.0, 7.0, true),
        ];
        let mut a = Aggregator::new(1_000, 0.0);
        let mut b = a.clone();
        for &(t, p, q, buy) in &seq {
            a.push(t, p, q, buy);
            b.push(t, p, q, buy);
        }
        let all = a.orders(0.0);
        assert_eq!(all.len(), 5);
        let closed = a.take_closed();
        assert_eq!(closed, all[..4].to_vec(), "every closed order, oldest first");
        assert_eq!(a.orders(0.0), all[4..].to_vec(), "the open one is still there");
        assert!(a.take_closed().is_empty(), "each comes out once");
        assert_eq!(a.flush_open(), Some(all[4]));
        assert_eq!(a.flush_open(), None);
        assert!(a.orders(0.0).is_empty());
        // The open order takes a fill still: draining closed ones did not touch it.
        let mut c = b.clone();
        c.take_closed();
        c.push(3_002, 101.0, 1.0, true);
        assert_eq!(c.flush_open().map(|o| (o.qty, o.trades)), Some((8.0, 2)));
        // The same floor as closing: a flushed order of a few lots is let go.
        let mut d = Aggregator::new(10, 20.0);
        d.push(0, 100.0, 0.001, true);
        assert_eq!(d.flush_open(), None);
    }

    fn bar(t: i64, open: f64, high: f64, low: f64, close: f64) -> Candle {
        Candle { open_time: t, open, high, low, close, volume: 1.0, quote_volume: None, taker_buy: None }
    }

    fn trade(time: i64, price: f64, qty: f64, buy: bool) -> Trade {
        Trade { time, price, qty, buy, trades: 1 }
    }

    #[test]
    fn marks_are_sized_against_the_mean_and_spread_of_the_trades_let_through() {
        let bars = [bar(0, 100.0, 110.0, 90.0, 105.0), bar(60, 105.0, 112.0, 100.0, 108.0)];
        let trades = [trade(1, 101.0, 10.0, true), trade(2, 102.0, 20.0, false), trade(61, 106.0, 40.0, true), trade(62, 106.0, 5.0, true)];
        let o = Options { filter_min: 8.0, ..Options::default() };
        let out = build(&bars, 2, 0.5, &trades, &o);
        assert_eq!(out.marks.len(), 3, "the 5-coin trade is under the filter");
        // 10, 20, 40: mean 23.33, sample deviation 15.28; the ceiling last moved at the third.
        let ceiling = 70.0 / 3.0 + (700.0 / 3.0f64).sqrt() * 2.5;
        assert!((out.ceiling - ceiling).abs() < 1e-9, "{} vs {ceiling}", out.ceiling);
        let (size, opacity) = look(40.0, out.ceiling, &o);
        assert_eq!(out.marks[2].size, size);
        assert!((size - 2.0 * 40.0 / out.ceiling).abs() < 1e-12, "in proportion under the ceiling");
        assert!((opacity - (40.0 / out.ceiling * 30.0 + 10.0) / 100.0).abs() < 1e-12);
        assert_eq!(out.marks[2].bar, 1);
        assert_eq!(look(1.0, out.ceiling, &o).0, 0.2, "never under the least size");
        assert_eq!(look(1.0, 0.0, &o), (2.0, 0.0), "one trade alone: the largest size, unfilled");
        assert_eq!(look(1.0, out.ceiling, &Options { hollow: true, ..o }).1, 0.0);
    }

    /// The reference's own Big Trades on Bybit BTCUSDT, 30 Nov 2026 (filter 21,
    /// standard deviation 2.5, sizes 0.2 to 2, opacity 10 to 40): its 44 trades
    /// in the order it read them, the ceiling it reached, and the size and fill
    /// it gave its first ten marks, read from its page.
    #[test]
    fn the_reference_s_own_trades_come_out_at_its_own_sizes() {
        let rows: [(i64, f64, bool); 44] = [
            (1796076327207, 76.677, false), (1796076600798, 21.663, true), (1796076824288, 50.0, true), (1796076827511, 50.0, true),
            (1796076838524, 25.0, true), (1796076907299, 100.074, true), (1796076982770, 50.0, true), (1796077032980, 75.0, true),
            (1796077042891, 67.862, true), (1796077246643, 50.806, true), (1796077344984, 67.646, false), (1796077366966, 50.806, false),
            (1796077622621, 43.301, true), (1796077867005, 49.096, false), (1796078101732, 21.599, true), (1796079146374, 73.297, true),
            (1796079177083, 50.0, true), (1796079178035, 79.866, true), (1796079194961, 25.0, true), (1796079400452, 67.646, true),
            (1796079650813, 67.486, false), (1796079703725, 40.0, true), (1796079776056, 22.2, false), (1796079864251, 57.0, true),
            (1796079864269, 69.093, true), (1796079864281, 54.707, true), (1796079869882, 50.017, true), (1796079871375, 50.0, true),
            (1796079967741, 51.3, true), (1796079974040, 114.71, false), (1796080022248, 46.17000000000001, true), (1796080187606, 67.22599999999987, false),
            (1796080318457, 41.55299999999995, true), (1796080324924, 37.39800000000007, true), (1796080401055, 30.000000000000025, false), (1796080455717, 60.513999999999946, false),
            (1796080457730, 23.388000000000062, true), (1796080466086, 33.657999999999994, true), (1796080580945, 47.10499999999998, true), (1796080639529, 67.35900000000002, true),
            (1796080733154, 30.292000000000026, true), (1796080740977, 68.15900000000003, true), (1796080746251, 51.11899999999978, true), (1796080748616, 150.00000000000048, true),
        ];
        let trades: Vec<Trade> = rows.iter().map(|&(time, qty, buy)| trade(time, 59_000.0, qty, buy)).collect();
        let bars = [bar(1796076000000, 59_000.0, 59_000.0, 59_000.0, 59_000.0)];
        let out = build(&bars, 1, 0.1, &trades, &Options { filter_min: 21.0, ..Options::default() });
        assert_eq!(out.marks.len(), 44);
        assert!((out.ceiling - 117.577_423_921_939_31).abs() < 1e-9, "{}", out.ceiling);
        // Its marks' `gi` is twice the size; its fill's alpha the opacity.
        let theirs = [(2.608561999, 0.29564214993579), (0.736978215, 0.15527336612098), (1.70100682, 0.22757551151961), (1.70100682, 0.22757551151961), (0.85050341, 0.16378775575981), (3.404531131, 0.35533983479628), (1.70100682, 0.22757551151961), (2.55151023, 0.29136326727942), (2.308674497, 0.27315058725488), (1.72842705, 0.22963202876531)];
        for (m, (gi, alpha)) in out.marks.iter().zip(theirs) {
            assert!((m.size * 2.0 - gi).abs() < 1e-8, "size {} vs {}", m.size * 2.0, gi);
            assert!((m.opacity - alpha).abs() < 1e-12, "opacity {} vs {}", m.opacity, alpha);
        }
    }

    #[test]
    fn marks_can_be_weighed_against_a_window_of_bars_as_the_bubbles_are() {
        // Four bars a day apart, a trade on each: 10, 20, 40, 80 coins.
        let day = crate::time::DAY;
        let bars: Vec<Candle> = (0..4).map(|i| bar(i * day, 1.0, 1.0, 1.0, 1.0)).collect();
        let trades: Vec<Trade> = [10.0, 20.0, 40.0, 80.0].iter().enumerate().map(|(i, q)| trade(i as i64 * day + 1, 1.0, *q, true)).collect();
        let o = Options { filter_min: 0.0, std_dev: 0.0, ..Options::default() };
        let reference = build(&bars, 4, 0.1, &trades, &o);
        let sized = |scale: SizeScale, method: ScaleMethod, shown: std::ops::Range<usize>| {
            let mut out = reference.clone();
            rescale(&mut out, &bars, scale, method, shown, &o);
            (out.ceiling, out.marks.iter().map(|m| m.size).collect::<Vec<_>>())
        };
        // Against the mean of the last two bars on screen (40 and 80: 60), the 80 tops the size.
        let (c, sizes) = sized(SizeScale::Lookback(2), ScaleMethod::Auto, 0..4);
        assert_eq!((c, sizes[3]), (60.0, 2.0));
        assert!((sizes[2] - 2.0 * 40.0 / 60.0).abs() < 1e-12);
        // Under Peak mode, the single largest trade in the window (80) is the ceiling: 40 is half max_size.
        let (c, sizes) = sized(SizeScale::Lookback(2), ScaleMethod::Peak, 0..4);
        assert_eq!((c, sizes[3], sizes[2]), (80.0, 2.0, 1.0));
        // On screen only the first two (mean 15): every later mark is past it.
        let (c, sizes) = sized(SizeScale::Visible, ScaleMethod::Auto, 0..2);
        assert_eq!((c, sizes[3]), (15.0, 2.0));
        assert!((sizes[0] - 2.0 * 10.0 / 15.0).abs() < 1e-12);
        // Each its own day: alone in it, each mark is its own ceiling.
        assert_eq!(sized(SizeScale::Daily, ScaleMethod::Auto, 0..4).1, vec![2.0; 4]);
        // 1-hour, 4-hour, and 1-month buckets under Peak mode:
        let h = crate::time::HOUR;
        let hbars: Vec<Candle> = [0, 30 * crate::time::MINUTE, 2 * h, 5 * h, 35 * day].iter().map(|&t| bar(t, 1.0, 1.0, 1.0, 1.0)).collect();
        let htrades: Vec<Trade> = [(10, 10.0), (30 * crate::time::MINUTE + 1, 20.0), (2 * h + 1, 40.0), (5 * h + 1, 80.0), (35 * day + 1, 100.0)]
            .iter()
            .map(|&(t, q)| trade(t, 1.0, q, true))
            .collect();
        let href = build(&hbars, 5, 0.1, &htrades, &o);
        let mut h1 = href.clone();
        rescale(&mut h1, &hbars, SizeScale::Hour1, ScaleMethod::Peak, 0..5, &o);
        assert_eq!((h1.marks[0].size, h1.marks[1].size, h1.marks[2].size), (1.0, 2.0, 2.0), "first two share UTC hour 0 (peak 20); 2h is alone");
        let mut h4 = href.clone();
        rescale(&mut h4, &hbars, SizeScale::Hour4, ScaleMethod::Peak, 0..5, &o);
        assert_eq!((h4.marks[0].size, h4.marks[1].size, h4.marks[2].size, h4.marks[3].size), (0.5, 1.0, 2.0, 2.0), "0h..3h share 4h block (peak 40); 5h is in block 4..8");
        let mut mo = href.clone();
        rescale(&mut mo, &hbars, SizeScale::Monthly, ScaleMethod::Peak, 0..5, &o);
        assert_eq!((mo.marks[2].size, mo.marks[3].size, mo.marks[4].size), (1.0, 2.0, 2.0), "Jan trades share peak 80; Feb trade is alone in its own month");
        // The reference's running ceiling is left as it was under Auto; Peak takes overall max.
        assert_eq!(sized(SizeScale::Reference, ScaleMethod::Auto, 0..2), (reference.ceiling, reference.marks.iter().map(|m| m.size).collect()));
        assert_eq!(sized(SizeScale::Reference, ScaleMethod::Peak, 0..2).0, 80.0);
        // With the spread: mean plus two and a half sample deviations of what the window holds.
        assert!((ceiling_of([10.0, 20.0, 40.0].into_iter(), 2.5) - (70.0 / 3.0 + (700.0 / 3.0f64).sqrt() * 2.5)).abs() < 1e-9);
        // An empty lookback window keeps the built ceiling instead of dropping to zero (all hollow max rings).
        let bars5: Vec<Candle> = (0..5).map(|i| bar(i * day, 1.0, 1.0, 1.0, 1.0)).collect();
        let ref5 = build(&bars5, 5, 0.1, &trades, &o);
        let mut empty_win = ref5.clone();
        rescale(&mut empty_win, &bars5, SizeScale::Lookback(1), ScaleMethod::Auto, 0..5, &o);
        assert_eq!(empty_win.ceiling, ref5.ceiling);
        assert_eq!(empty_win.marks.iter().map(|m| (m.size, m.opacity)).collect::<Vec<_>>(), ref5.marks.iter().map(|m| (m.size, m.opacity)).collect::<Vec<_>>());
    }

    #[test]
    fn the_ceiling_holds_until_it_moves_five_percent() {
        let bars = [bar(0, 1.0, 1.0, 1.0, 1.0)];
        let o = Options { filter_min: 0.0, std_dev: 0.0, ..Options::default() };
        let mean = |qs: &[f64]| build(&bars, 1, 0.1, &qs.iter().enumerate().map(|(i, q)| trade(i as i64, 1.0, *q, true)).collect::<Vec<_>>(), &o).ceiling;
        assert_eq!(mean(&[100.0, 100.0]), 100.0);
        assert_eq!(mean(&[100.0, 100.0, 108.0]), 100.0, "a mean of 102.7 is under 5% away");
        assert!((mean(&[100.0, 100.0, 120.0]) - 320.0 / 3.0).abs() < 1e-9, "106.7 is over it");
    }

    #[test]
    fn an_order_is_its_trades_of_one_millisecond_and_side() {
        let joined = join(&[trade(5, 100.0, 1.0, true), trade(5, 102.0, 3.0, true), trade(5, 99.0, 2.0, false), trade(6, 99.0, 1.0, false)]);
        assert_eq!(joined.len(), 3);
        assert_eq!((joined[0].qty, joined[0].trades, joined[0].price), (4.0, 2, 101.5));
    }

    #[test]
    fn a_zone_holds_until_a_body_crosses_it_or_its_bars_run_out() {
        // An up bar with a buy in its body: a trend trade, held as support under 104.5.
        let bars = [
            bar(0, 100.0, 106.0, 99.0, 105.0),
            bar(60, 105.0, 107.0, 103.0, 106.0),
            bar(120, 106.0, 106.0, 104.0, 105.0),
            bar(180, 105.0, 105.5, 103.0, 103.5),
        ];
        let o = Options { filter_min: 0.0, zones: true, ..Options::default() };
        let out = build(&bars, 4, 0.5, &[trade(10, 105.0, 50.0, true)], &o);
        assert_eq!(out.zones.len(), 1);
        let z = out.zones[0];
        assert!(z.support && z.low == 104.5 && z.high == 105.5);
        assert_eq!(z.end, Some(3.0), "the wick at 103 alone did not end it at bar 1; the body under 104.5 did at bar 3");
        let wick = build(&bars, 4, 0.5, &[trade(10, 105.0, 50.0, true)], &Options { trigger_shadow: true, ..o });
        assert_eq!(wick.zones[0].end, Some(1.0), "the wick ends it where wicks count");
        let short = build(&bars, 4, 0.5, &[trade(10, 105.0, 50.0, true)], &Options { zone_bars: 2, ..o });
        assert_eq!(short.zones[0].end, Some(2.0), "two bars on, it has run its length");
        let reverse = build(&bars, 4, 0.5, &[trade(10, 105.0, 50.0, false)], &o);
        assert!(reverse.zones.is_empty(), "a sell inside an up bar is a reverse trade, which the body mode leaves out");
        let forming = build(&bars, 0, 0.5, &[trade(10, 105.0, 50.0, true)], &o);
        assert!(forming.zones.is_empty(), "a bar still forming leaves no zone yet");
    }

    #[test]
    fn a_trade_in_the_upper_wick_leaves_resistance_and_a_new_day_ends_it() {
        let bars = [bar(DAY - 120, 100.0, 110.0, 99.0, 101.0), bar(DAY - 60, 101.0, 102.0, 100.0, 101.5), bar(DAY, 101.5, 103.0, 101.0, 102.0)];
        let o = Options { filter_min: 0.0, zones: true, reset_session: true, ..Options::default() };
        let out = build(&bars, 3, 1.0, &[trade(DAY - 100, 109.0, 9.0, false)], &o);
        let z = out.zones[0];
        assert!(!z.support && z.high == 110.0, "above the body: resistance, its line the top");
        assert_eq!(z.end, Some(1.0), "the session's last bar is where it stops");
    }
}
