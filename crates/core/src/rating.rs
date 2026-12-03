//! A market's technical rating and its returns over set spans, for the symbol
//! card beside the watchlist, worked out as the reference's card works them out.
//!
//! - The rating reads the last bars of the chart's timeframe: ten moving
//!   averages (simple and exponential at 10, 20, 50, 100, 200), each a buy with
//!   price above it and a sell below, and seven oscillators (RSI 14, MACD
//!   12/26/9, Stochastic 9, Williams %R 14, CCI 20, Momentum 10 and the Awesome
//!   Oscillator), each a buy, a sell or neutral. The score is buys less sells
//!   over all of them, from -1 to 1.
//! - The returns read daily bars: the last close against the close of the last
//!   bar on or before a week, a month, three, six, the year's start and a year
//!   back.

use crate::time::{utc, year_of, DAY};

/// How a market rates: from -1, every one a sell, to 1, every one a buy.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rating {
    pub score: f64,
    pub buy: u32,
    pub sell: u32,
    pub neutral: u32,
    /// The moving averages: buys, sells.
    pub ma: (u32, u32),
    /// The oscillators: buys, sells, neutral.
    pub osc: (u32, u32, u32),
}

impl Rating {
    /// `strong_buy`, `buy`, `neutral`, `sell` or `strong_sell`.
    pub fn label(&self) -> &'static str {
        match self.score {
            s if s > 0.5 => "strong_buy",
            s if s > 0.1 => "buy",
            s if s < -0.5 => "strong_sell",
            s if s < -0.1 => "sell",
            _ => "neutral",
        }
    }
}

/// The mean of the `n` values before `end`; NaN with fewer.
fn sma(v: &[f64], n: usize, end: usize) -> f64 {
    if end < n || n == 0 {
        return f64::NAN;
    }
    v[end - n..end].iter().sum::<f64>() / n as f64
}

/// The exponential average at every value, from the first.
fn ema(v: &[f64], n: usize) -> Vec<f64> {
    let k = 2.0 / (n as f64 + 1.0);
    let mut out: Vec<f64> = Vec::with_capacity(v.len());
    for (i, x) in v.iter().enumerate() {
        let next = if i == 0 { *x } else { x * k + out[i - 1] * (1.0 - k) };
        out.push(next);
    }
    out
}

fn sign(v: f64) -> i32 {
    if v > 0.0 {
        1
    } else if v < 0.0 {
        -1
    } else {
        0
    }
}

/// The rating over bars' highs, lows and closes, oldest first; none under sixty bars.
pub fn technical(high: &[f64], low: &[f64], close: &[f64]) -> Option<Rating> {
    let t = close.len().min(high.len()).min(low.len());
    if t < 60 {
        return None;
    }
    let (high, low, close) = (&high[..t], &low[..t], &close[..t]);
    let i = t - 1;
    let s = close[i];
    let mut r = Rating::default();
    let mut osc = |v: i32| match v {
        1 => r.osc.0 += 1,
        -1 => r.osc.1 += 1,
        _ => r.osc.2 += 1,
    };
    let mut ma = (0u32, 0u32);
    for n in [10usize, 20, 50, 100, 200] {
        if t < n {
            continue;
        }
        if sma(close, n, t) < s { ma.0 += 1 } else { ma.1 += 1 }
        if ema(close, n)[i] < s { ma.0 += 1 } else { ma.1 += 1 }
    }
    // RSI, Wilder's smoothing from the first bar.
    let (mut up, mut down) = (0.0, 0.0);
    for k in 1..t {
        let d = close[k] - close[k - 1];
        up = (13.0 * up + d.max(0.0)) / 14.0;
        down = (13.0 * down + (-d).max(0.0)) / 14.0;
    }
    let rsi = if down != 0.0 { 100.0 - 100.0 / (1.0 + up / down) } else { 50.0 };
    osc(if rsi < 30.0 { 1 } else if rsi > 70.0 { -1 } else { 0 });
    // MACD over its signal line.
    let (fast, slow) = (ema(close, 12), ema(close, 26));
    let macd: Vec<f64> = fast.iter().zip(&slow).map(|(a, b)| a - b).collect();
    let signal = ema(&macd, 9);
    osc(if macd[i] > signal[i] { 1 } else { -1 });
    let last = |v: &[f64], n: usize| -> (f64, f64) {
        let w = &v[t.saturating_sub(n)..];
        (w.iter().copied().fold(f64::NEG_INFINITY, f64::max), w.iter().copied().fold(f64::INFINITY, f64::min))
    };
    // Stochastic %K over nine bars.
    let (h9, _) = last(high, 9);
    let (_, l9) = last(low, 9);
    let k = if h9 == l9 { 50.0 } else { (s - l9) / (h9 - l9) * 100.0 };
    osc(if k < 20.0 { 1 } else if k > 80.0 { -1 } else { 0 });
    // Williams %R over fourteen.
    let (h14, _) = last(high, 14);
    let (_, l14) = last(low, 14);
    let w = if h14 == l14 { -50.0 } else { -((h14 - s) / (h14 - l14) * 100.0) };
    osc(if w < -80.0 { 1 } else if w > -20.0 { -1 } else { 0 });
    // CCI over twenty.
    let from = t.saturating_sub(20);
    let typical: Vec<f64> = (from..t).map(|j| (close[j] + high[j] + low[j]) / 3.0).collect();
    let mean = typical.iter().sum::<f64>() / typical.len() as f64;
    let dev = typical.iter().map(|v| (v - mean).abs()).sum::<f64>() / typical.len() as f64;
    let cci = if dev != 0.0 { (typical[typical.len() - 1] - mean) / (0.015 * dev) } else { 0.0 };
    osc(if cci < -100.0 { 1 } else if cci > 100.0 { -1 } else { 0 });
    // Momentum over ten.
    osc(if t > 10 { sign(s - close[i - 10]) } else { 0 });
    // The Awesome Oscillator: the median price's five-bar average against its thirty-four.
    let median: Vec<f64> = high.iter().zip(low).map(|(h, l)| (h + l) / 2.0).collect();
    osc(sign(sma(&median, 5, t) - sma(&median, 34, t)));
    r.ma = ma;
    r.buy = r.ma.0 + r.osc.0;
    r.sell = r.ma.1 + r.osc.1;
    r.neutral = r.osc.2;
    let all = r.buy + r.sell + r.neutral;
    r.score = if all > 0 { (f64::from(r.buy) - f64::from(r.sell)) / f64::from(all) } else { 0.0 };
    Some(r)
}

/// The spans a return is read over, as the card names them.
pub const SPANS: [&str; 6] = ["1W", "1M", "3M", "6M", "YTD", "1Y"];

/// Percent returns over `SPANS` from daily bars' open times and closes, oldest
/// first; none where no bar is that old.
pub fn returns(time: &[i64], close: &[f64]) -> [Option<f64>; 6] {
    let n = time.len().min(close.len());
    let Some(last) = n.checked_sub(1) else { return [None; 6] };
    let (now, end) = (time[last], close[last]);
    let at = |ms: i64| (0..n).rev().find(|&j| time[j] <= ms).map(|j| close[j]);
    let year = utc(year_of(now), 0, 1);
    let back = [now - 7 * DAY, now - 30 * DAY, now - 90 * DAY, now - 180 * DAY, year - DAY, now - 365 * DAY];
    back.map(|ms| at(ms).filter(|c| *c != 0.0 && c.is_finite()).map(|c| (end / c - 1.0) * 100.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quickening_rise_rates_a_buy_on_every_average_and_its_stretched_oscillators_sell() {
        let close: Vec<f64> = (0..300).map(|i| 100.0 + i as f64 + 0.01 * (i * i) as f64).collect();
        let high: Vec<f64> = close.iter().map(|c| c + 0.5).collect();
        let low: Vec<f64> = close.iter().map(|c| c - 0.5).collect();
        let r = technical(&high, &low, &close).unwrap();
        assert_eq!(r.ma, (10, 0), "price over all ten");
        // No bar fell, so RSI reads 50: neutral. MACD over its signal, momentum and AO buy;
        // %K and %R at the top and CCI over 100 sell.
        assert_eq!(r.osc, (3, 3, 1), "{r:?}");
        assert_eq!((r.buy, r.sell, r.neutral), (13, 3, 1));
        assert!((r.score - 10.0 / 17.0).abs() < 1e-12);
        assert_eq!(r.label(), "strong_buy");
    }

    #[test]
    fn under_sixty_bars_there_is_no_rating_and_a_short_history_skips_the_long_averages() {
        let close = vec![1.0; 59];
        assert!(technical(&close, &close, &close).is_none());
        let close: Vec<f64> = (0..120).map(|i| 50.0 - i as f64 * 0.1).collect();
        let r = technical(&close, &close, &close).unwrap();
        assert_eq!(r.ma.0 + r.ma.1, 8, "no 200-bar averages on 120 bars");
    }

    #[test]
    fn returns_read_the_last_close_on_or_before_each_span() {
        // A bar a day through 2025 and into 2026, closing at its day number.
        let start = utc(2025, 0, 1);
        let time: Vec<i64> = (0..430).map(|d| start + d * DAY).collect();
        let close: Vec<f64> = (0..430).map(|d| 100.0 + d as f64).collect();
        let r = returns(&time, &close);
        let last = 529.0;
        assert!((r[0].unwrap() - (last / 522.0 - 1.0) * 100.0).abs() < 1e-9, "a week back is day 422");
        assert!((r[4].unwrap() - (last / 464.0 - 1.0) * 100.0).abs() < 1e-9, "the year's start reads 31 Dec 2025, day 364");
        assert!((r[5].unwrap() - (last / 164.0 - 1.0) * 100.0).abs() < 1e-9, "a year back is day 64");
        assert_eq!(returns(&time[..3], &close[..3])[5], None, "no bar a year old");
    }
}
