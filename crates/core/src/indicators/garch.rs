//! GARCH(1,1) volatility forecasting, regime classification, and risk-based position sizing.
//!
//! Models volatility clustering (`σ²_{t+1} = ω + α·ε²_t + β·σ²_t`) directly from OHLCV log returns:
//! - `AutoMle`: Gaussian Quasi-MLE with variance targeting + 2D Nelder-Mead + ω polish.
//! - `Ewma`: RiskMetrics exponentially weighted variance (`λ = 0.94`, `ω = 0`).
//! - `Manual`: User-supplied `(α, β)` with variance-targeted `ω = (1 − α − β)·v₀`.
//! - Optional UTC hour-of-day seasonality normalization for intraday timeframes (`< 4h`).

use std::cell::RefCell;

use crate::time::{HOUR, MINUTE};
use crate::Candle;

use super::Series;

/// Cap the Quasi-MLE fitting sample to the latest 750 returns (2+ years on 1D, ~8 days on 15m)
/// so initial estimation stays sub-millisecond in WASM even on 1,500+ bar histories.
const MAX_MLE_BARS: usize = 750;

#[derive(Clone, Copy, PartialEq, Eq)]
struct MleCacheKey {
    closed_len: usize,
    first_time: i64,
    last_closed_time: i64,
    last_closed_close_bits: u64,
    seasonality: bool,
}

thread_local! {
    static MLE_CACHE: RefCell<Vec<(MleCacheKey, (f64, f64, f64))>> = const { RefCell::new(Vec::new()) };
}

fn cached_mle(key: MleCacheKey, eps: &[f64], v0: f64) -> (f64, f64, f64) {
    if let Some(hit) = MLE_CACHE.with(|c| c.borrow().iter().find(|(k, _)| *k == key).map(|(_, v)| *v)) {
        return hit;
    }
    let slice = if eps.len() > MAX_MLE_BARS { &eps[eps.len() - MAX_MLE_BARS..] } else { eps };
    let v_fit = (slice.iter().map(|&e| e * e).sum::<f64>() / slice.len().max(1) as f64).max(1e-8);
    let fitted = fit_garch_mle(slice, v_fit);
    MLE_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.len() >= 16 {
            cache.remove(0);
        }
        cache.push((key, fitted));
    });
    let _ = v0;
    fitted
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GarchMode {
    AutoMle = 0,
    Ewma = 1,
    Manual = 2,
}

impl GarchMode {
    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Ewma,
            2 => Self::Manual,
            _ => Self::AutoMle,
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Self::AutoMle => "Auto",
            Self::Ewma => "EWMA",
            Self::Manual => "Manual",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GarchRegime {
    Calm,
    Slow,
    Trending,
    Choppy,
    Fast,
    Turbulent,
}

impl GarchRegime {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Calm => "Calm",
            Self::Slow => "Slow",
            Self::Trending => "Trending",
            Self::Choppy => "Choppy",
            Self::Fast => "Fast",
            Self::Turbulent => "Turbulent",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct GarchConfig {
    pub mode: GarchMode,
    /// Stop distance multiplier (`k · σ`), e.g. `2.0`.
    pub mult: f64,
    /// Planned dollar risk per trade (`R`), e.g. `100.0`.
    pub risk_usd: f64,
    /// Manual shock weight `α` (used when `mode == Manual`).
    pub alpha: f64,
    /// Manual persistence/memory weight `β` (used when `mode == Manual`).
    pub beta: f64,
    /// Normalize UTC hour-of-day volatility profile on intraday timeframes (`< 4h`).
    pub seasonality: bool,
}

impl Default for GarchConfig {
    fn default() -> Self {
        Self {
            mode: GarchMode::AutoMle,
            mult: 2.0,
            risk_usd: 100.0,
            alpha: 0.10,
            beta: 0.88,
            seasonality: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct GarchOutput {
    /// Bar-aligned 1-step-ahead volatility forecast `σ_t` (%).
    pub sigma: Series,
    /// Bar-aligned long-run normal volatility `σ_∞` (%) (sample σ for EWMA).
    pub normal: Series,
    /// Bar-aligned absolute log return `|r_t|` (%).
    pub abs_return: Series,
    /// True on bars where `|r_t| > k · σ_t` (volatility shock).
    pub shock: Vec<bool>,
    /// Overlay forecast upper band: `C_{t-1} · (1 + k · σ_t / 100)`.
    pub upper: Series,
    /// Overlay reference center: `C_{t-1}`.
    pub basis: Series,
    /// Overlay forecast lower band: `C_{t-1} · (1 − k · σ_t / 100)`.
    pub lower: Series,
    pub omega: f64,
    pub alpha: f64,
    pub beta: f64,
    pub mu: f64,
    /// Next-bar volatility forecast `σ_{N+1}` (%) after incorporating the newest bar.
    pub sigma_next: f64,
    /// Long-run unconditional volatility `σ_∞` (%).
    pub sigma_long_run: f64,
    /// Shock half-life in bars: `ln(0.5) / ln(α + β)`.
    pub half_life: Option<f64>,
    pub regime: GarchRegime,
    /// `σ_next / σ_∞`.
    pub regime_ratio: f64,
    /// Planned stop distance `k · σ_next` (%).
    pub stop_pct: f64,
    pub long_stop: f64,
    pub short_stop: f64,
    /// Position notional `R / (stop_pct / 100)` in quote currency ($).
    pub notional_usd: f64,
    /// Position size in asset units `notional_usd / last_close`.
    pub units: f64,
    pub seasonality_applied: bool,
}

impl GarchOutput {
    fn empty(n: usize) -> Self {
        Self {
            sigma: vec![None; n],
            normal: vec![None; n],
            abs_return: vec![None; n],
            shock: vec![false; n],
            upper: vec![None; n],
            basis: vec![None; n],
            lower: vec![None; n],
            omega: 0.0,
            alpha: 0.0,
            beta: 0.0,
            mu: 0.0,
            sigma_next: 0.0,
            sigma_long_run: 0.0,
            half_life: None,
            regime: GarchRegime::Calm,
            regime_ratio: 1.0,
            stop_pct: 0.0,
            long_stop: 0.0,
            short_stop: 0.0,
            notional_usd: 0.0,
            units: 0.0,
            seasonality_applied: false,
        }
    }
}

/// Infer median bar spacing (ms) from up to 32 recent bars.
fn bar_step_ms(candles: &[Candle]) -> Option<i64> {
    if candles.len() < 2 {
        return None;
    }
    let start = candles.len().saturating_sub(33);
    let mut diffs: Vec<i64> = candles[start..]
        .windows(2)
        .map(|w| w[1].open_time - w[0].open_time)
        .filter(|&d| d > 0)
        .collect();
    if diffs.is_empty() {
        return None;
    }
    diffs.sort_unstable();
    Some(diffs[diffs.len() / 2])
}

#[inline]
fn utc_hour(ms: i64) -> usize {
    let h = ms.div_euclid(HOUR).rem_euclid(24);
    h as usize
}

/// Gaussian negative log-likelihood (per observation, up to additive constant) for GARCH(1,1).
fn garch_nll(eps: &[f64], omega: f64, alpha: f64, beta: f64, init_var: f64) -> f64 {
    if !(omega > 1e-12 && alpha >= 0.005 && beta >= 0.05 && alpha + beta < 0.998) {
        return f64::INFINITY;
    }
    let mut v = init_var.max(1e-8);
    let mut sum = 0.0;
    for &e in eps {
        let vv = v.max(1e-8);
        sum += vv.ln() + (e * e) / vv;
        v = omega + alpha * e * e + beta * vv;
    }
    let avg = sum / eps.len() as f64;
    if avg.is_finite() { avg } else { f64::INFINITY }
}

/// Fit GARCH(1,1) `(omega, alpha, beta)` via variance-targeted grid search + 2D Nelder-Mead + ω polish.
fn fit_garch_mle(eps: &[f64], v0: f64) -> (f64, f64, f64) {
    let m = eps.len();
    if m < 30 || !(v0 > 1e-10) {
        let (a, b) = (0.09, 0.88);
        return (((1.0 - a - b) * v0).max(1e-8), a, b);
    }

    let eval_ap = |alpha: f64, persist: f64| -> f64 {
        if !(0.008..=0.45).contains(&alpha) || !(0.50..=0.994).contains(&persist) {
            return f64::INFINITY;
        }
        let beta = persist - alpha;
        if beta < 0.10 {
            return f64::INFINITY;
        }
        let omega = ((1.0 - persist) * v0).max(1e-8);
        garch_nll(eps, omega, alpha, beta, v0)
    };

    // 1. Coarse global grid over (alpha, persistence = alpha + beta) to avoid local minima.
    const ALPHAS: [f64; 7] = [0.03, 0.06, 0.09, 0.13, 0.18, 0.24, 0.32];
    const PERSISTS: [f64; 7] = [0.75, 0.85, 0.90, 0.94, 0.965, 0.982, 0.991];
    let mut best_a = 0.09;
    let mut best_p = 0.965;
    let mut best_val = f64::INFINITY;
    for &a in &ALPHAS {
        for &p in &PERSISTS {
            if p - a < 0.15 {
                continue;
            }
            let val = eval_ap(a, p);
            if val < best_val {
                best_val = val;
                best_a = a;
                best_p = p;
            }
        }
    }

    // 2. 2D Nelder-Mead simplex refinement in (alpha, persistence).
    let mut simplex: [([f64; 2], f64); 3] = [
        ([best_a, best_p], best_val),
        ([(best_a + 0.025).min(0.42), best_p], eval_ap((best_a + 0.025).min(0.42), best_p)),
        ([best_a, (best_p - 0.018).max(0.55)], eval_ap(best_a, (best_p - 0.018).max(0.55))),
    ];
    for _ in 0..55 {
        simplex.sort_by(|x, y| x.1.total_cmp(&y.1));
        if (simplex[2].1 - simplex[0].1).abs() < 1e-8 {
            break;
        }
        let cx = 0.5 * (simplex[0].0[0] + simplex[1].0[0]);
        let cy = 0.5 * (simplex[0].0[1] + simplex[1].0[1]);
        let [wx, wy] = simplex[2].0;
        let rx = cx + (cx - wx);
        let ry = cy + (cy - wy);
        let rv = eval_ap(rx, ry);
        if rv < simplex[0].1 {
            let ex = cx + 2.0 * (rx - cx);
            let ey = cy + 2.0 * (ry - cy);
            let ev = eval_ap(ex, ey);
            simplex[2] = if ev < rv { ([ex, ey], ev) } else { ([rx, ry], rv) };
        } else if rv < simplex[1].1 {
            simplex[2] = ([rx, ry], rv);
        } else {
            let kx = cx + 0.5 * (wx - cx);
            let ky = cy + 0.5 * (wy - cy);
            let kv = eval_ap(kx, ky);
            if kv < simplex[2].1 {
                simplex[2] = ([kx, ky], kv);
            } else {
                let [bx, by] = simplex[0].0;
                for item in simplex.iter_mut().skip(1) {
                    let nx = bx + 0.5 * (item.0[0] - bx);
                    let ny = by + 0.5 * (item.0[1] - by);
                    *item = ([nx, ny], eval_ap(nx, ny));
                }
            }
        }
    }
    simplex.sort_by(|x, y| x.1.total_cmp(&y.1));
    let alpha = simplex[0].0[0].clamp(0.008, 0.45);
    let persist = simplex[0].0[1].clamp((alpha + 0.10).min(0.994), 0.994);
    let beta = (persist - alpha).max(0.10);
    let base_omega = ((1.0 - alpha - beta) * v0).max(1e-8);

    // 3. 1D golden-section polish on omega scale ∈ [0.55, 1.65] for tighter unrestricted likelihood.
    let mut lo = 0.55_f64;
    let mut hi = 1.65_f64;
    let phi = 0.618_033_988_75_f64;
    let mut x1 = hi - phi * (hi - lo);
    let mut x2 = lo + phi * (hi - lo);
    let mut f1 = garch_nll(eps, base_omega * x1, alpha, beta, v0);
    let mut f2 = garch_nll(eps, base_omega * x2, alpha, beta, v0);
    for _ in 0..18 {
        if f1 < f2 {
            hi = x2;
            x2 = x1;
            f2 = f1;
            x1 = hi - phi * (hi - lo);
            f1 = garch_nll(eps, base_omega * x1, alpha, beta, v0);
        } else {
            lo = x1;
            x1 = x2;
            f1 = f2;
            x2 = lo + phi * (hi - lo);
            f2 = garch_nll(eps, base_omega * x2, alpha, beta, v0);
        }
    }
    let scale = if f1 < f2 { x1 } else { x2 };
    let omega = if garch_nll(eps, base_omega * scale, alpha, beta, v0) < simplex[0].1 {
        (base_omega * scale).max(1e-8)
    } else {
        base_omega
    };
    (omega, alpha, beta)
}

/// Classify market regime combining GARCH volatility ratio (`σ / σ_∞`) and Kaufman Efficiency Ratio.
fn classify_regime(candles: &[Candle], ratio: f64) -> GarchRegime {
    let n = candles.len();
    let er = if n >= 5 {
        let w = 14usize.min(n - 1);
        let net = (candles[n - 1].close - candles[n - 1 - w].close).abs();
        let path: f64 = candles[n - 1 - w..n]
            .windows(2)
            .map(|p| (p[1].close - p[0].close).abs())
            .sum();
        if path > 1e-12 { net / path } else { 0.0 }
    } else {
        0.0
    };
    if ratio < 0.75 {
        GarchRegime::Calm
    } else if ratio < 1.15 {
        if er >= 0.35 { GarchRegime::Trending } else { GarchRegime::Slow }
    } else if ratio < 1.65 {
        if er >= 0.35 { GarchRegime::Trending } else { GarchRegime::Choppy }
    } else if er >= 0.38 {
        GarchRegime::Fast
    } else {
        GarchRegime::Turbulent
    }
}

/// Compute GARCH(1,1) volatility series, bands, shocks, regime, and position sizing.
pub fn garch(candles: &[Candle], cfg: GarchConfig) -> GarchOutput {
    let n = candles.len();
    if n < 5 {
        return GarchOutput::empty(n);
    }

    let mult = cfg.mult.clamp(0.5, 6.0);
    let risk_usd = cfg.risk_usd.max(1.0);

    // 1. Log returns in percent: r_t = 100 * ln(C_t / C_{t-1}) for bar index t = 1..n.
    let m = n - 1;
    let mut returns = Vec::with_capacity(m);
    for i in 1..n {
        let prev = candles[i - 1].close;
        let cur = candles[i].close;
        let r = if prev > 0.0 && cur > 0.0 { 100.0 * (cur / prev).ln() } else { 0.0 };
        returns.push(if r.is_finite() { r } else { 0.0 });
    }

    let mu = returns.iter().sum::<f64>() / m as f64;
    let mut eps: Vec<f64> = returns.iter().map(|&r| r - mu).collect();
    let raw_var = (eps.iter().map(|&e| e * e).sum::<f64>() / m as f64).max(1e-8);

    // 2. Optional intraday UTC hour-of-day seasonality normalization (only for bar steps < 4h).
    let step = bar_step_ms(candles).unwrap_or(HOUR);
    let seasonality_applied = cfg.seasonality && step < 4 * HOUR && step >= MINUTE && m >= 48;
    let mut hour_mult = [1.0_f64; 24];
    if seasonality_applied {
        let mut sum_sq = [0.0_f64; 24];
        let mut cnt = [0usize; 24];
        for (k, &e) in eps.iter().enumerate() {
            let h = utc_hour(candles[k + 1].open_time);
            sum_sq[h] += e * e;
            cnt[h] += 1;
        }
        let prior = 3.0;
        for h in 0..24 {
            let hv = (sum_sq[h] + prior * raw_var) / (cnt[h] as f64 + prior);
            hour_mult[h] = (hv / raw_var).sqrt().clamp(0.5, 2.5);
        }
        // Normalize multipliers so mean squared multiplier across observed bars = 1.0.
        let mean_sq = eps
            .iter()
            .enumerate()
            .map(|(k, _)| {
                let f = hour_mult[utc_hour(candles[k + 1].open_time)];
                f * f
            })
            .sum::<f64>()
            / m as f64;
        let norm_scale = mean_sq.sqrt().max(1e-6);
        for f in &mut hour_mult {
            *f /= norm_scale;
        }
        for (k, e) in eps.iter_mut().enumerate() {
            let f = hour_mult[utc_hour(candles[k + 1].open_time)];
            *e /= f;
        }
    }

    let v0 = (eps.iter().map(|&e| e * e).sum::<f64>() / m as f64).max(1e-8);

    // 3. Determine (omega, alpha, beta) for the requested mode.
    // Auto-MLE fits on closed bars (`eps[..m-1]` when m >= 32) and caches by closed-bar fingerprint
    // so live forming-bar ticks and paired GarchBands+GarchVol studies hit 0ms cached MLE with zero jitter.
    let (omega, alpha, beta) = match cfg.mode {
        GarchMode::AutoMle => {
            let closed_len = if m >= 32 { m - 1 } else { m };
            let last_closed = &candles[closed_len];
            let key = MleCacheKey {
                closed_len,
                first_time: candles[0].open_time,
                last_closed_time: last_closed.open_time,
                last_closed_close_bits: last_closed.close.to_bits(),
                seasonality: seasonality_applied,
            };
            cached_mle(key, &eps[..closed_len], v0)
        }
        GarchMode::Ewma => (0.0, 0.06, 0.94),
        GarchMode::Manual => {
            let mut a = cfg.alpha.clamp(0.01, 0.45);
            let mut b = cfg.beta.clamp(0.10, 0.98);
            if a + b > 0.995 {
                let s = 0.995 / (a + b);
                a *= s;
                b *= s;
            }
            let om = ((1.0 - a - b) * v0).max(1e-8);
            (om, a, b)
        }
    };

    let persist = alpha + beta;
    let sigma_long_run = if persist < 0.999 && omega > 0.0 {
        (omega / (1.0 - persist)).sqrt()
    } else {
        raw_var.sqrt()
    };
    let half_life = if persist > 0.0 && persist < 0.9995 {
        Some((0.5_f64.ln() / persist.ln()).max(0.1))
    } else {
        None
    };

    // 4. Filter conditional variance forward (1-step-ahead forecast per bar: zero lookahead).
    let mut sigma = vec![None; n];
    let mut normal = vec![None; n];
    let mut abs_return = vec![None; n];
    let mut shock = vec![false; n];
    let mut upper = vec![None; n];
    let mut basis = vec![None; n];
    let mut lower = vec![None; n];

    let mut var = v0;
    for i in 1..n {
        let h_factor = if seasonality_applied { hour_mult[utc_hour(candles[i].open_time)] } else { 1.0 };
        let sig_i = var.max(1e-10).sqrt() * h_factor;
        let ret_abs = returns[i - 1].abs();
        let prev_close = candles[i - 1].close;

        sigma[i] = Some(sig_i);
        normal[i] = Some(sigma_long_run);
        abs_return[i] = Some(ret_abs);
        shock[i] = ret_abs > mult * sig_i;

        let band = (mult * sig_i / 100.0).min(0.95);
        basis[i] = Some(prev_close);
        upper[i] = Some(prev_close * (1.0 + band));
        lower[i] = Some(prev_close * (1.0 - band));

        let e = eps[i - 1];
        var = (omega + alpha * e * e + beta * var).max(1e-10);
    }

    // 5. Next-bar forecast (incorporating the latest bar's shock) & sizing calculations.
    let next_h_factor = if seasonality_applied {
        hour_mult[utc_hour(candles[n - 1].open_time + step)]
    } else {
        1.0
    };
    let sigma_next = var.max(1e-10).sqrt() * next_h_factor;
    let regime_ratio = sigma_next / sigma_long_run.max(1e-6);
    let regime = classify_regime(candles, regime_ratio);

    let last_close = candles[n - 1].close.max(1e-12);
    let stop_pct = mult * sigma_next;
    let stop_frac = (stop_pct / 100.0).max(1e-6);
    let long_stop = (last_close * (1.0 - stop_frac)).max(0.0);
    let short_stop = last_close * (1.0 + stop_frac);
    let notional_usd = risk_usd / stop_frac;
    let units = notional_usd / last_close;

    GarchOutput {
        sigma,
        normal,
        abs_return,
        shock,
        upper,
        basis,
        lower,
        omega,
        alpha,
        beta,
        mu,
        sigma_next,
        sigma_long_run,
        half_life,
        regime,
        regime_ratio,
        stop_pct,
        long_stop,
        short_stop,
        notional_usd,
        units,
        seasonality_applied,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_candles(returns: &[f64], step_ms: i64) -> Vec<Candle> {
        let mut out = Vec::with_capacity(returns.len() + 1);
        let mut p = 100.0_f64;
        let t0 = 1_700_000_000_000_i64;
        out.push(Candle { open_time: t0, open: p, high: p * 1.005, low: p * 0.995, close: p, volume: 1000.0, quote_volume: None, taker_buy: None });
        for (i, &r) in returns.iter().enumerate() {
            let next = p * (r / 100.0).exp();
            let hi = p.max(next) * 1.003;
            let lo = p.min(next) * 0.997;
            out.push(Candle { open_time: t0 + (i as i64 + 1) * step_ms, open: p, high: hi, low: lo, close: next, volume: 1000.0, quote_volume: None, taker_buy: None });
            p = next;
        }
        out
    }

    #[test]
    fn garch_manual_matches_recursive_formula_after_shock() {
        // Calm +/-1% alternating returns then a -5% shock on the final bar.
        let mut rets = vec![0.0; 40];
        for (i, r) in rets.iter_mut().enumerate() {
            *r = if i % 2 == 0 { 1.0 } else { -1.0 };
        }
        rets.push(-5.0);
        let candles = synthetic_candles(&rets, 24 * HOUR);
        let out = garch(&candles, GarchConfig { mode: GarchMode::Manual, mult: 2.0, risk_usd: 100.0, alpha: 0.10, beta: 0.88, seasonality: false });

        assert_eq!(out.sigma.len(), candles.len());
        assert!(out.sigma[0].is_none());
        let pre_shock = out.sigma[candles.len() - 1].unwrap();
        assert!(out.shock[candles.len() - 1], "-5% return must register as >2σ shock");
        assert!(out.sigma_next > pre_shock * 1.4, "σ_next ({}) must jump sharply after -5% shock (pre={})", out.sigma_next, pre_shock);
        assert!((out.stop_pct - 2.0 * out.sigma_next).abs() < 1e-9);
        assert!((out.notional_usd * (out.stop_pct / 100.0) - 100.0).abs() < 1e-6, "planned risk must stay $100");
        assert!(out.half_life.unwrap() > 30.0 && out.half_life.unwrap() < 40.0);
    }

    #[test]
    fn garch_auto_mle_recovers_clustering_and_stays_stationary() {
        // Simulate 250 bars from a known GARCH(1,1) process with clustering.
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next_u = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            ((seed >> 11) as f64 / (1u64 << 53) as f64).clamp(1e-9, 1.0 - 1e-9)
        };
        let mut next_z = || (-2.0 * next_u().ln()).sqrt() * (std::f64::consts::TAU * next_u()).cos();

        let mut v = 4.0_f64;
        let mut rets = Vec::with_capacity(260);
        for i in 0..260 {
            let r = if i == 120 { -14.0 } else { v.sqrt() * next_z() };
            rets.push(r);
            v = 0.25 + 0.12 * r * r + 0.84 * v;
        }
        let candles = synthetic_candles(&rets, 24 * HOUR);
        let out = garch(&candles, GarchConfig::default());

        assert!(out.alpha > 0.01 && out.alpha < 0.45, "alpha={}", out.alpha);
        assert!(out.beta > 0.40 && out.beta < 0.99, "beta={}", out.beta);
        assert!(out.alpha + out.beta < 0.996, "stationary α+β={}", out.alpha + out.beta);
        assert!(out.omega > 0.0, "omega={}", out.omega);
        assert!(out.shock[121], "-14% bar must be flagged as shock");
        assert!(out.sigma[122].unwrap() > out.sigma[121].unwrap() * 1.5, "next bar σ must react to shock");
        assert!(!out.seasonality_applied, "daily bars must not apply intraday seasonality");
    }

    #[test]
    fn garch_intraday_seasonality_activates_under_4h() {
        // 15m candles over 3 days (288 bars) with higher volatility at UTC hour 14.
        let mut rets = Vec::with_capacity(288);
        for i in 0..288 {
            let hour = ((i * 15) / 60) % 24;
            let amp = if hour == 14 { 2.4 } else { 0.4 };
            rets.push(if i % 2 == 0 { amp } else { -amp });
        }
        let candles = synthetic_candles(&rets, 15 * MINUTE);
        let out = garch(&candles, GarchConfig { mode: GarchMode::Ewma, seasonality: true, ..GarchConfig::default() });
        assert!(out.seasonality_applied, "15m candles should activate hour-of-day seasonality");
        assert!(out.sigma_next.is_finite() && out.sigma_next > 0.0);
    }
}
