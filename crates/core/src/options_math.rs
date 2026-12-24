//! Options exposure math, node classification, flip contour, sensitivity calibration,
//! and OKLab diverging colourmaps for the Options Heatmap indicator.
//!
//! Pure math only (no I/O or system clock) so both `muara-local-server` and `muara-wasm`
//! compute identical numbers from one implementation.

use std::collections::BTreeMap;

const YEAR_MS: f64 = 31_536_000_000.0;
const DAY_MS: f64 = 86_400_000.0;
/// Below 15 minutes to expiry, charm and vanna diverge sharply and are zeroed.
const MIN_SECOND_ORDER_T: f64 = 900_000.0 / YEAR_MS;
const INV_SQRT_2PI: f64 = 0.398_942_280_401_432_7;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum OptionMetric {
    #[default]
    NetGex = 0,
    Vex = 1,
    GexVex = 2,
    Dex = 3,
    Charm = 4,
    Vanna = 5,
    Oi = 6,
    Iv = 7,
}

impl OptionMetric {
    pub fn from_index(i: usize) -> Self {
        match i {
            1 => Self::Vex,
            2 => Self::GexVex,
            3 => Self::Dex,
            4 => Self::Charm,
            5 => Self::Vanna,
            6 => Self::Oi,
            7 => Self::Iv,
            _ => Self::NetGex,
        }
    }

    pub fn from_key(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "vex" => Self::Vex,
            "gexvex" | "gex_vex" | "gex+vex" => Self::GexVex,
            "dex" => Self::Dex,
            "charm" => Self::Charm,
            "vanna" => Self::Vanna,
            "oi" => Self::Oi,
            "iv" => Self::Iv,
            _ => Self::NetGex,
        }
    }

    pub const fn as_key(self) -> &'static str {
        match self {
            Self::NetGex => "netGex",
            Self::Vex => "vex",
            Self::GexVex => "gexVex",
            Self::Dex => "dex",
            Self::Charm => "charm",
            Self::Vanna => "vanna",
            Self::Oi => "oi",
            Self::Iv => "iv",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::NetGex => "Net GEX",
            Self::Vex => "VEX",
            Self::GexVex => "GEX + VEX",
            Self::Dex => "DEX",
            Self::Charm => "Charm",
            Self::Vanna => "Vanna",
            Self::Oi => "OI",
            Self::Iv => "IV",
        }
    }

    pub const fn is_signed(self) -> bool {
        !matches!(self, Self::Oi | Self::Iv)
    }

    pub const fn supports_nodes(self) -> bool {
        !matches!(self, Self::Iv)
    }

    pub const fn supports_zero_line(self) -> bool {
        matches!(self, Self::NetGex)
    }

    pub fn format_value(self, v: f64) -> String {
        if !v.is_finite() {
            return "—".to_string();
        }
        match self {
            Self::Iv => format!("{v:.1}%"),
            Self::GexVex => {
                let sign = if v > 0.0 { "+" } else if v < 0.0 { "-" } else { "" };
                format!("{sign}{:.0}%", v.abs())
            }
            Self::Oi => format_compact_number(v, "", false),
            _ => format_compact_number(v, "$", true),
        }
    }
}

pub fn format_compact_number(v: f64, prefix: &str, signed: bool) -> String {
    if !v.is_finite() {
        return "—".to_string();
    }
    let sign = if v < 0.0 {
        "-"
    } else if signed && v > 0.0 {
        "+"
    } else {
        ""
    };
    let a = v.abs();
    if a >= 1e9 {
        format!("{sign}{prefix}{:.2}B", a / 1e9)
    } else if a >= 1e6 {
        format!("{sign}{prefix}{:.2}M", a / 1e6)
    } else if a >= 1e3 {
        format!("{sign}{prefix}{:.1}K", a / 1e3)
    } else if a >= 10.0 {
        format!("{sign}{prefix}{a:.0}")
    } else {
        format!("{sign}{prefix}{a:.1}")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ExpiryFilter {
    #[default]
    All = 0,
    Month = 1,
    Week = 2,
    Nearest = 3,
}

impl ExpiryFilter {
    pub fn from_index(i: usize) -> Self {
        match i {
            1 => Self::Month,
            2 => Self::Week,
            3 => Self::Nearest,
            _ => Self::All,
        }
    }

    pub fn from_key(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "month" | "1m" => Self::Month,
            "week" | "1w" => Self::Week,
            "nearest" | "0dte" => Self::Nearest,
            _ => Self::All,
        }
    }

    pub const fn as_key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Month => "month",
            Self::Week => "week",
            Self::Nearest => "nearest",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum OptionBasis {
    #[default]
    OpenInterest = 0,
    DealerFlow = 1,
}

impl OptionBasis {
    pub fn from_index(i: usize) -> Self {
        if i == 1 {
            Self::DealerFlow
        } else {
            Self::OpenInterest
        }
    }

    pub fn from_key(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "dealerflow" | "dealer_flow" | "dealer" | "flow" | "1" => Self::DealerFlow,
            _ => Self::OpenInterest,
        }
    }

    pub const fn as_key(self) -> &'static str {
        match self {
            Self::OpenInterest => "naive",
            Self::DealerFlow => "dealerFlow",
        }
    }
}

/// Per-contract dealer flow state: net signed maker inventory in coins and
/// lifetime tape coverage (`0.0..=1.0`, i.e. `observed_span / contract_age`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DealerFlowEntry {
    pub inv: f64,
    pub coverage: f64,
}

/// Canonical contract key `(expiry_ms, strike_micros, is_call)` used to join live chains
/// with accumulated WebSocket/historical trade-flow dealer inventory.
#[inline]
pub fn contract_flow_key(expiry_ms: i64, strike: f64, is_call: bool) -> (i64, i64, bool) {
    (expiry_ms, (strike * 1_000_000.0).round() as i64, is_call)
}

/// Reconcile accumulated dealer trade inventory against current contract OI.
///
/// Exact formula:
/// - If `|inventory| > oi`: cap to `sign(inventory) * oi`, `recon_quality = oi / |inventory|`.
/// - Otherwise: `effective = inventory`, `recon_quality = 1.0`.
/// - `coverage = time_coverage * recon_quality`.
/// - When `coverage >= 0.6` and `inventory != 0`: use `effective` (`dealer_signed = true`).
/// - Otherwise: fall back to naive OI weight (`+oi` for calls, `-oi` for puts, `dealer_signed = false`).
pub fn reconcile_dealer_weight(
    oi: f64,
    is_call: bool,
    inventory_coin: Option<f64>,
    time_coverage: f64,
) -> (f64, bool) {
    let naive = if is_call { oi } else { -oi };
    let Some(inv) = inventory_coin.filter(|v| v.is_finite() && *v != 0.0) else {
        return (naive, false);
    };
    if !(oi > 0.0 && oi.is_finite()) {
        return (naive, false);
    }
    let abs_inv = inv.abs();
    let (effective, recon_quality) = if abs_inv > oi {
        (inv.signum() * oi, oi / abs_inv)
    } else {
        (inv, 1.0)
    };
    let coverage = time_coverage.clamp(0.0, 1.0) * recon_quality;
    if coverage >= 0.6 {
        (effective, true)
    } else {
        (naive, false)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OptionContract {
    pub strike: f64,
    pub expiry_ms: i64,
    pub is_call: bool,
    /// Open interest in base asset units (coins / contracts * contract_size).
    pub oi: f64,
    /// Implied volatility in percentage points (e.g. `65.0` for 65% IV).
    pub mark_iv: f64,
    /// Underlying spot price in USD (fallback to column spot if <= 0).
    pub underlying_price: f64,
    /// Contract multiplier (1.0 for coin-denominated crypto options).
    pub multiplier: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Greeks {
    pub delta: f64,
    pub gamma: f64,
    pub vega: f64,
    pub charm: f64,
    pub vanna: f64,
}

/// Standard normal PDF.
#[inline]
pub fn norm_pdf(x: f64) -> f64 {
    (-0.5 * x * x).exp() * INV_SQRT_2PI
}

/// Standard normal CDF via Abramowitz–Stegun 7.1.26 (max abs error < 7.5e-8).
#[inline]
pub fn norm_cdf(x: f64) -> f64 {
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let z = x.abs() / std::f64::consts::SQRT_2;
    let t = 1.0 / (1.0 + 0.327_591_1 * z);
    let poly = (((((1.061_405_429 * t - 1.453_152_027) * t) + 1.421_413_741) * t - 0.284_496_736) * t + 0.254_829_592) * t;
    let erf = 1.0 - poly * (-z * z).exp();
    0.5 * (1.0 + sign * erf)
}

/// Black-Scholes Greeks with zero risk-free rate (`r = 0`).
/// `mark_iv_pct` is percentage IV (e.g. `72.5` for 72.5%).
pub fn black_scholes_greeks(spot: f64, strike: f64, mark_iv_pct: f64, expiry_ms: i64, as_of_ms: i64, is_call: bool) -> Greeks {
    if !(spot > 0.0 && strike > 0.0 && mark_iv_pct > 0.0 && spot.is_finite() && strike.is_finite() && mark_iv_pct.is_finite()) {
        return Greeks::default();
    }
    let dt_ms = (expiry_ms - as_of_ms) as f64;
    if !(dt_ms > 0.0) {
        return Greeks::default();
    }
    let t = dt_ms / YEAR_MS;
    let sigma = mark_iv_pct / 100.0;
    let sqrt_t = t.sqrt();
    let vol_sqrt_t = sigma * sqrt_t;
    if !(vol_sqrt_t > 1e-12) {
        return Greeks::default();
    }
    let d1 = ((spot / strike).ln() + 0.5 * sigma * sigma * t) / vol_sqrt_t;
    let d2 = d1 - vol_sqrt_t;
    let pdf = norm_pdf(d1);
    let cdf = norm_cdf(d1);

    let delta = if is_call { cdf } else { cdf - 1.0 };
    let gamma = pdf / (spot * vol_sqrt_t);
    let vega = spot * pdf * sqrt_t / 100.0;
    let (charm, vanna) = if t < MIN_SECOND_ORDER_T {
        (0.0, 0.0)
    } else {
        (pdf * d2 / (2.0 * t) / 365.0, -pdf * d2 / sigma / 100.0)
    };
    Greeks { delta, gamma, vega, charm, vanna }
}

/// Filter active expiries according to `ExpiryFilter`.
pub fn allowed_expiry_cutoff(contracts: &[OptionContract], filter: ExpiryFilter, as_of_ms: i64) -> Option<i64> {
    match filter {
        ExpiryFilter::All => None,
        ExpiryFilter::Month => Some(as_of_ms + (31.0 * DAY_MS) as i64),
        ExpiryFilter::Week => Some(as_of_ms + (7.0 * DAY_MS) as i64),
        ExpiryFilter::Nearest => contracts
            .iter()
            .filter(|c| c.expiry_ms > as_of_ms)
            .map(|c| c.expiry_ms)
            .min(),
    }
}

/// Aggregate raw option contracts into sorted `(strike, value)` pairs for one timestamp column
/// using naive Open Interest basis (`+OI` calls, `-OI` puts).
pub fn aggregate_column(
    contracts: &[OptionContract],
    spot: f64,
    as_of_ms: i64,
    metric: OptionMetric,
    expiry: ExpiryFilter,
) -> Vec<(f64, f64)> {
    aggregate_column_with_basis(
        contracts,
        spot,
        as_of_ms,
        metric,
        expiry,
        OptionBasis::OpenInterest,
        None,
        0.0,
    )
    .0
}

/// Aggregate raw option contracts with selectable `OptionBasis` (`OpenInterest` or `DealerFlow`)
/// using one shared `time_coverage` across all contracts (legacy convenience wrapper).
pub fn aggregate_column_with_basis(
    contracts: &[OptionContract],
    spot: f64,
    as_of_ms: i64,
    metric: OptionMetric,
    expiry: ExpiryFilter,
    basis: OptionBasis,
    dealer_inv: Option<&std::collections::HashMap<(i64, i64, bool), f64>>,
    time_coverage: f64,
) -> (Vec<(f64, f64)>, f64) {
    let entries: Option<std::collections::HashMap<(i64, i64, bool), DealerFlowEntry>> = dealer_inv.map(|m| {
        m.iter()
            .map(|(&k, &inv)| (k, DealerFlowEntry { inv, coverage: time_coverage }))
            .collect()
    });
    aggregate_column_with_dealer_map(contracts, spot, as_of_ms, metric, expiry, basis, entries.as_ref())
}

/// Aggregate raw option contracts with selectable `OptionBasis` and per-contract
/// `(inv, coverage)` dealer flow entries.
///
/// Reconciles dealer inventory against total combined OI per `(expiry, strike, is_call)`
/// so multi-venue snapshots never double-count inventory and un-backfilled long-dated
/// contracts stay safely on naive OI rather than flipping sign on partial closing flow.
pub fn aggregate_column_with_dealer_map(
    contracts: &[OptionContract],
    spot: f64,
    as_of_ms: i64,
    metric: OptionMetric,
    expiry: ExpiryFilter,
    basis: OptionBasis,
    dealer_map: Option<&std::collections::HashMap<(i64, i64, bool), DealerFlowEntry>>,
) -> (Vec<(f64, f64)>, f64) {
    if !(spot > 0.0 && spot.is_finite()) || contracts.is_empty() {
        return (Vec::new(), 0.0);
    }
    if metric == OptionMetric::GexVex {
        let (gex, pct) = aggregate_column_with_dealer_map(
            contracts,
            spot,
            as_of_ms,
            OptionMetric::NetGex,
            expiry,
            basis,
            dealer_map,
        );
        let (vex, _) = aggregate_column_with_dealer_map(
            contracts,
            spot,
            as_of_ms,
            OptionMetric::Vex,
            expiry,
            basis,
            dealer_map,
        );
        return (combine_gex_vex(&gex, &vex), pct);
    }

    let cutoff = allowed_expiry_cutoff(contracts, expiry, as_of_ms);
    let lo = spot * 0.4;
    let hi = spot * 1.6;
    let use_dealer = basis == OptionBasis::DealerFlow && dealer_map.is_some();

    // When reconciling dealer flow across multiple venues, sum total OI per contract key first
    // so the contract's reconciled dealer inventory is allocated proportionally by venue OI
    // instead of being double-counted or rejected on smaller secondary venues.
    let mut total_oi_by_contract: std::collections::HashMap<(i64, i64, bool), f64> =
        std::collections::HashMap::new();
    if use_dealer && !matches!(metric, OptionMetric::Oi | OptionMetric::Iv) {
        for c in contracts {
            if c.expiry_ms <= as_of_ms {
                continue;
            }
            if let Some(max_exp) = cutoff {
                if c.expiry_ms > max_exp {
                    continue;
                }
            }
            if !(c.strike >= lo && c.strike <= hi && c.strike.is_finite()) {
                continue;
            }
            if !(c.oi > 0.0 && c.oi.is_finite() && c.mark_iv > 0.0 && c.mark_iv.is_finite()) {
                continue;
            }
            let mult = if c.multiplier > 0.0 && c.multiplier.is_finite() {
                c.multiplier
            } else {
                1.0
            };
            let fkey = contract_flow_key(c.expiry_ms, c.strike, c.is_call);
            *total_oi_by_contract.entry(fkey).or_insert(0.0) += c.oi * mult;
        }
    }

    // Key by quantized strike bits (1e-6 precision) in BTreeMap for deterministic ascending order.
    let mut sum_by_strike: BTreeMap<i64, (f64, f64)> = BTreeMap::new();
    // For IV: track (strike, iv, expiry_ms, is_otm) preferring OTM and nearest expiry.
    let mut iv_by_strike: BTreeMap<i64, (f64, f64, i64, bool)> = BTreeMap::new();
    let mut total_abs_gex = 0.0f64;
    let mut dealer_abs_gex = 0.0f64;

    for c in contracts {
        if c.expiry_ms <= as_of_ms {
            continue;
        }
        if let Some(max_exp) = cutoff {
            if c.expiry_ms > max_exp {
                continue;
            }
        }
        if !(c.strike >= lo && c.strike <= hi && c.strike.is_finite()) {
            continue;
        }
        let s = if c.underlying_price > 0.0 && c.underlying_price.is_finite() {
            c.underlying_price
        } else {
            spot
        };
        let mult = if c.multiplier > 0.0 && c.multiplier.is_finite() {
            c.multiplier
        } else {
            1.0
        };
        let key = (c.strike * 1_000_000.0).round() as i64;

        if metric == OptionMetric::Oi {
            if c.oi > 0.0 && c.oi.is_finite() {
                let entry = sum_by_strike.entry(key).or_insert((c.strike, 0.0));
                entry.1 += c.oi * mult;
            }
            continue;
        }

        if metric == OptionMetric::Iv {
            if c.mark_iv > 0.0 && c.mark_iv.is_finite() {
                let is_otm = if c.strike < s { !c.is_call } else { c.is_call };
                let replace = match iv_by_strike.get(&key) {
                    None => true,
                    Some(&(_, _, prev_exp, prev_otm)) => {
                        (is_otm && !prev_otm) || (is_otm == prev_otm && c.expiry_ms < prev_exp)
                    }
                };
                if replace {
                    iv_by_strike.insert(key, (c.strike, c.mark_iv, c.expiry_ms, is_otm));
                }
            }
            continue;
        }

        if !(c.oi > 0.0 && c.oi.is_finite() && c.mark_iv > 0.0 && c.mark_iv.is_finite()) {
            continue;
        }
        let g = black_scholes_greeks(s, c.strike, c.mark_iv, c.expiry_ms, as_of_ms, c.is_call);
        let eff_oi = c.oi * mult;
        let (signed_w, is_dealer) = if use_dealer {
            let fkey = contract_flow_key(c.expiry_ms, c.strike, c.is_call);
            let total_oi = total_oi_by_contract.get(&fkey).copied().unwrap_or(eff_oi).max(eff_oi);
            let entry = dealer_map.and_then(|m| m.get(&fkey).copied());
            let (inv_opt, cov) = match entry {
                Some(e) => (Some(e.inv), e.coverage),
                None => (None, 0.0),
            };
            let (total_signed, signed) = reconcile_dealer_weight(total_oi, c.is_call, inv_opt, cov);
            let share = if total_oi > 0.0 { eff_oi / total_oi } else { 1.0 };
            (total_signed * share, signed)
        } else {
            (if c.is_call { eff_oi } else { -eff_oi }, false)
        };
        let gex_mag = (eff_oi * g.gamma * s * s * 0.01).abs();
        if gex_mag.is_finite() {
            total_abs_gex += gex_mag;
            if is_dealer {
                dealer_abs_gex += gex_mag;
            }
        }
        let contrib = match metric {
            OptionMetric::NetGex => signed_w * g.gamma * s * s * 0.01,
            OptionMetric::Vex => signed_w * g.vega,
            OptionMetric::Dex => g.delta * eff_oi * s,
            OptionMetric::Charm => signed_w * g.charm * s,
            OptionMetric::Vanna => signed_w * g.vanna * s,
            OptionMetric::GexVex | OptionMetric::Oi | OptionMetric::Iv => unreachable!(),
        };
        if contrib.is_finite() {
            let entry = sum_by_strike.entry(key).or_insert((c.strike, 0.0));
            entry.1 += contrib;
        }
    }

    let dealer_pct = if use_dealer && total_abs_gex > 0.0 {
        (dealer_abs_gex / total_abs_gex * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    };

    let levels = if metric == OptionMetric::Iv {
        iv_by_strike.into_values().map(|(k, iv, _, _)| (k, iv)).collect()
    } else {
        sum_by_strike.into_values().filter(|(_, v)| v.is_finite()).collect()
    };
    (levels, dealer_pct)
}

/// Normalize Net GEX and VEX to `[-100, +100]` by column max abs, then take
/// `sign(gex != 0 ? gex : vex) * max(|gex|%, |vex|%)`.
pub fn combine_gex_vex(gex: &[(f64, f64)], vex: &[(f64, f64)]) -> Vec<(f64, f64)> {
    if gex.is_empty() && vex.is_empty() {
        return Vec::new();
    }
    let g_max = gex.iter().map(|(_, v)| v.abs()).fold(0.0f64, f64::max);
    let v_max = vex.iter().map(|(_, v)| v.abs()).fold(0.0f64, f64::max);
    let mut map: BTreeMap<i64, (f64, f64, f64)> = BTreeMap::new();
    for &(k, v) in gex {
        let key = (k * 1_000_000.0).round() as i64;
        map.entry(key).or_insert((k, 0.0, 0.0)).1 = v;
    }
    for &(k, v) in vex {
        let key = (k * 1_000_000.0).round() as i64;
        map.entry(key).or_insert((k, 0.0, 0.0)).2 = v;
    }
    map.into_values()
        .map(|(k, g, v)| {
            let g_pct = if g_max > 0.0 { g.abs() / g_max * 100.0 } else { 0.0 };
            let v_pct = if v_max > 0.0 { v.abs() / v_max * 100.0 } else { 0.0 };
            let mag = g_pct.max(v_pct);
            let dir = if g != 0.0 { g } else { v };
            let out = if dir > 0.0 {
                mag
            } else if dir < 0.0 {
                -mag
            } else {
                0.0
            };
            (k, out)
        })
        .collect()
}

/// First zero-crossing of the cumulative strike sum (from lowest strike upward),
/// linearly interpolated between adjacent strikes.
pub fn cumulative_flip_price(levels: &[(f64, f64)]) -> Option<f64> {
    if levels.len() < 2 {
        return None;
    }
    let mut prev_k = f64::NAN;
    let mut prev_cum = 0.0f64;
    let mut has_prev = false;
    let mut cum = 0.0f64;
    for &(k, v) in levels {
        if !(k.is_finite() && v.is_finite()) {
            continue;
        }
        cum += v;
        if has_prev {
            if prev_cum == 0.0 {
                return Some(prev_k);
            }
            if (prev_cum < 0.0 && cum >= 0.0) || (prev_cum > 0.0 && cum <= 0.0) {
                let denom = prev_cum.abs() + cum.abs();
                if denom > 0.0 {
                    let frac = prev_cum.abs() / denom;
                    return Some(prev_k + (k - prev_k) * frac);
                }
            }
        }
        prev_k = k;
        prev_cum = cum;
        has_prev = true;
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeRole {
    Top,
    Gate,
    Floor,
    Ceiling,
    StandoutPos,
    StandoutNeg,
    Significant,
}

impl NodeRole {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Top => "Top",
            Self::Gate => "Gate",
            Self::Floor => "Floor",
            Self::Ceiling => "Ceiling",
            Self::StandoutPos | Self::StandoutNeg => "Standout",
            Self::Significant => "Node",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClassifiedNode {
    pub strike: f64,
    pub value: f64,
    pub role: NodeRole,
    pub pct_of_top: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColumnSummary {
    pub nodes: Vec<ClassifiedNode>,
    pub above_net: f64,
    pub below_net: f64,
    pub top_abs: f64,
}

/// Classify significant option exposure nodes on one sorted `(strike, value)` column.
///
/// Rules:
/// - `TOP`: largest `|v|` (tie-break closest to spot, then lower strike)
/// - `FLOOR`: largest `|v|` strictly below `spot`
/// - `CEILING`: largest `|v|` strictly above `spot`
/// - `GATE`: largest `|v|` strictly between `spot` and `TOP`, only if `|v| >= 35%` of `|TOP|`
/// - `STANDOUT`: local peak (`>= neighbors`) with `|v| >= 50%` of `|TOP|` (not `TOP`)
/// - `SIGNIFICANT`: `|v| >= 15%` of `|TOP|`
pub fn classify_nodes(levels: &[(f64, f64)], spot: f64) -> ColumnSummary {
    let mut clean: Vec<(f64, f64)> = levels
        .iter()
        .copied()
        .filter(|(k, v)| k.is_finite() && *k > 0.0 && v.is_finite() && *v != 0.0)
        .collect();
    clean.sort_by(|a, b| a.0.total_cmp(&b.0));
    if clean.is_empty() {
        return ColumnSummary::default();
    }

    let mut above_net = 0.0f64;
    let mut below_net = 0.0f64;
    if spot.is_finite() && spot > 0.0 {
        for &(k, v) in &clean {
            if k > spot {
                above_net += v;
            } else if k < spot {
                below_net += v;
            }
        }
    }

    let mut top_idx = 0usize;
    for i in 1..clean.len() {
        let (ki, vi) = clean[i];
        let (kt, vt) = clean[top_idx];
        let ai = vi.abs();
        let at = vt.abs();
        let better = if (ai - at).abs() > 1e-12 * at.max(1.0) {
            ai > at
        } else if spot.is_finite() && spot > 0.0 {
            let di = (ki - spot).abs();
            let dt = (kt - spot).abs();
            if (di - dt).abs() > 1e-12 { di < dt } else { ki < kt }
        } else {
            ki < kt
        };
        if better {
            top_idx = i;
        }
    }

    let (top_k, top_v) = clean[top_idx];
    let top_abs = top_v.abs();
    if !(top_abs > 0.0) {
        return ColumnSummary { nodes: Vec::new(), above_net, below_net, top_abs: 0.0 };
    }

    let mut floor_idx: Option<usize> = None;
    let mut ceiling_idx: Option<usize> = None;
    let mut gate_idx: Option<usize> = None;

    if spot.is_finite() && spot > 0.0 {
        let lo_gate = spot.min(top_k);
        let hi_gate = spot.max(top_k);
        for (i, &(k, v)) in clean.iter().enumerate() {
            let a = v.abs();
            if k < spot && floor_idx.is_none_or(|j| a > clean[j].1.abs()) {
                floor_idx = Some(i);
            }
            if k > spot && ceiling_idx.is_none_or(|j| a > clean[j].1.abs()) {
                ceiling_idx = Some(i);
            }
            if i != top_idx && k > lo_gate && k < hi_gate && a >= 0.35 * top_abs
                && gate_idx.is_none_or(|j| a > clean[j].1.abs())
            {
                gate_idx = Some(i);
            }
        }
    }

    let mut nodes = Vec::new();
    let push_unique = |nodes: &mut Vec<ClassifiedNode>, idx: usize, role: NodeRole| {
        let (k, v) = clean[idx];
        if !nodes.iter().any(|n| (n.strike - k).abs() <= 1e-9) {
            nodes.push(ClassifiedNode {
                strike: k,
                value: v,
                role,
                pct_of_top: (v.abs() / top_abs * 100.0).clamp(0.0, 100.0),
            });
        }
    };

    push_unique(&mut nodes, top_idx, NodeRole::Top);
    if let Some(i) = gate_idx {
        push_unique(&mut nodes, i, NodeRole::Gate);
    }
    if let Some(i) = floor_idx {
        if i != top_idx {
            push_unique(&mut nodes, i, NodeRole::Floor);
        }
    }
    if let Some(i) = ceiling_idx {
        if i != top_idx {
            push_unique(&mut nodes, i, NodeRole::Ceiling);
        }
    }

    for i in 0..clean.len() {
        let (k, v) = clean[i];
        let a = v.abs();
        if i == top_idx || a < 0.15 * top_abs {
            continue;
        }
        let left_ok = i == 0 || a >= clean[i - 1].1.abs();
        let right_ok = i + 1 == clean.len() || a >= clean[i + 1].1.abs();
        if left_ok && right_ok && a >= 0.50 * top_abs {
            let role = if v >= 0.0 { NodeRole::StandoutPos } else { NodeRole::StandoutNeg };
            push_unique(&mut nodes, i, role);
        } else if !nodes.iter().any(|n| (n.strike - k).abs() <= 1e-9) {
            push_unique(&mut nodes, i, NodeRole::Significant);
        }
    }

    ColumnSummary { nodes, above_net, below_net, top_abs }
}

/// Log-histogram quantile sketch (2% relative bin width) matching the sensitivity slider.
/// Slider `0` = Subtle (`p99.5`), default `~16` = Normal (`p98`), `100` = Vivid (`p90`).
pub fn sensitivity_ceiling(abs_values: &[f32], sensitivity: f32) -> f32 {
    let mut vals: Vec<f32> = abs_values
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();
    if vals.is_empty() {
        return 1.0;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let max_v = *vals.last().unwrap_or(&1.0);
    let s = sensitivity.clamp(0.0, 100.0);
    // Reference quantile bounds: low = 0.995 (s=0), normal = 0.98 (s≈15.79), high = 0.90 (s=100).
    let q = (0.995 - (s as f64 / 100.0) * 0.095).clamp(0.90, 0.995);
    let idx = ((vals.len() as f64 * q).ceil() as usize)
        .saturating_sub(1)
        .min(vals.len() - 1);
    let base = vals[idx];
    if s < 15.79 {
        // Subtle end smoothly widens slightly above p99.5 toward 1.25 * max.
        let t = ((15.79 - s) / 15.79).clamp(0.0, 1.0);
        base.max(base + (max_v * 1.15 - base) * t * 0.5)
    } else {
        base.max(1e-12)
    }
}

/// 11 OKLab-interpolated colourmaps for Options Heatmap (default: `Ember`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum OptionsPalette {
    Classic = 0,
    IceFire = 1,
    VioletGold = 2,
    Magma = 3,
    Ocean = 4,
    Viridis = 5,
    Cividis = 6,
    Inferno = 7,
    Plasma = 8,
    Nodes = 9,
    #[default]
    Ember = 10,
}

impl OptionsPalette {
    pub fn from_index(i: usize) -> Self {
        match i {
            0 => Self::Classic,
            1 => Self::IceFire,
            2 => Self::VioletGold,
            3 => Self::Magma,
            4 => Self::Ocean,
            5 => Self::Viridis,
            6 => Self::Cividis,
            7 => Self::Inferno,
            8 => Self::Plasma,
            9 => Self::Nodes,
            _ => Self::Ember,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Classic => "Classic",
            Self::IceFire => "Ice & Fire",
            Self::VioletGold => "Violet Gold",
            Self::Magma => "Magma",
            Self::Ocean => "Ocean",
            Self::Viridis => "Viridis",
            Self::Cividis => "Cividis",
            Self::Inferno => "Inferno",
            Self::Plasma => "Plasma",
            Self::Nodes => "Nodes",
            Self::Ember => "Ember",
        }
    }

    /// Diverging stops `(t in -1.0..=1.0, 0xRRGGBB)`.
    pub fn stops(self) -> &'static [(f32, u32)] {
        match self {
            Self::Classic => &[(-1.0, 0xe5484d), (0.0, 0x17171c), (1.0, 0x30a46c)],
            Self::IceFire => &[
                (-1.0, 0x7dd3fc),
                (-0.45, 0x1d4ed8),
                (0.0, 0x131722),
                (0.45, 0xb91c1c),
                (1.0, 0xfbbf24),
            ],
            Self::VioletGold => &[
                (-1.0, 0xd8b4fe),
                (-0.45, 0x7c3aed),
                (0.0, 0x141320),
                (0.45, 0xa16207),
                (1.0, 0xfde047),
            ],
            Self::Magma => &[
                (-1.0, 0x8b5cf6),
                (-0.40, 0x4c1d95),
                (0.0, 0x0e0b16),
                (0.40, 0xb73779),
                (1.0, 0xfcfdbf),
            ],
            Self::Ocean => &[
                (-1.0, 0xf0abfc),
                (-0.45, 0xa21caf),
                (0.0, 0x101318),
                (0.45, 0x0f766e),
                (1.0, 0x5eead4),
            ],
            Self::Viridis => &[
                (-1.0, 0xfde725),
                (-0.75, 0x5ec962),
                (-0.50, 0x21918c),
                (-0.25, 0x3b528b),
                (0.0, 0x440154),
                (0.25, 0x3b528b),
                (0.50, 0x21918c),
                (0.75, 0x5ec962),
                (1.0, 0xfde725),
            ],
            Self::Cividis => &[
                (-1.0, 0xfee838),
                (-0.80, 0xc8b866),
                (-0.60, 0x948e77),
                (-0.40, 0x666970),
                (-0.20, 0x35456c),
                (0.0, 0x00224e),
                (0.20, 0x35456c),
                (0.40, 0x666970),
                (0.60, 0x948e77),
                (0.80, 0xc8b866),
                (1.0, 0xfee838),
            ],
            Self::Inferno => &[
                (-1.0, 0xfcffa4),
                (-0.80, 0xfca50a),
                (-0.60, 0xdd513a),
                (-0.40, 0x932667),
                (-0.20, 0x420a68),
                (0.0, 0x000004),
                (0.20, 0x420a68),
                (0.40, 0x932667),
                (0.60, 0xdd513a),
                (0.80, 0xfca50a),
                (1.0, 0xfcffa4),
            ],
            Self::Plasma => &[
                (-1.0, 0xf0f921),
                (-0.80, 0xfca636),
                (-0.60, 0xe16462),
                (-0.40, 0xb12a90),
                (-0.20, 0x6a00a8),
                (0.0, 0x0d0887),
                (0.20, 0x6a00a8),
                (0.40, 0xb12a90),
                (0.60, 0xe16462),
                (0.80, 0xfca636),
                (1.0, 0xf0f921),
            ],
            Self::Nodes => &[
                (-1.0, 0xfb7185),
                (-0.05, 0xe11d48),
                (0.0, 0x0b0b10),
                (0.05, 0x14b8a6),
                (1.0, 0x5eead4),
            ],
            Self::Ember => &[
                (-1.0, 0x9366d1),
                (-0.60, 0x6f3abc),
                (-0.35, 0x452576),
                (-0.18, 0x2e1850),
                (-0.06, 0x140a22),
                (0.0, 0x0a0a0a),
                (0.06, 0x1c1204),
                (0.20, 0x4c3c0c),
                (0.32, 0xa08406),
                (0.45, 0xecc404),
                (0.70, 0xeca404),
                (1.0, 0xec7c04),
            ],
        }
    }

    /// Sample sRGB `[r, g, b]` in `0..=255` at signed position `t` in `-1.0..=1.0` via OKLab interpolation.
    pub fn sample_rgb(self, t: f32) -> [u8; 3] {
        let t = t.clamp(-1.0, 1.0);
        let stops = self.stops();
        if t <= stops[0].0 {
            return hex_to_rgb(stops[0].1);
        }
        for w in stops.windows(2) {
            let (t0, c0) = w[0];
            let (t1, c1) = w[1];
            if t <= t1 {
                let k = if (t1 - t0).abs() > 1e-6 { (t - t0) / (t1 - t0) } else { 0.0 };
                return oklab_lerp(hex_to_rgb(c0), hex_to_rgb(c1), k.clamp(0.0, 1.0));
            }
        }
        hex_to_rgb(stops[stops.len() - 1].1)
    }

    /// Build a `256 x 2` RGBA8 LUT for Muara's WebGL2 `HeatmapCmd`:
    /// - Row 0 (`side = 0.0`): negative branch (`0.0 → -1.0`)
    /// - Row 1 (`side = 1.0`): positive branch (`0.0 → +1.0`)
    /// Keeps dust strikes (`u < 0.04`) transparent while preserving OpenMarket's
    /// linear-`t` Ember visibility on mid-strength bands (`t = 0.25..0.60`).
    pub fn lut_rgba_256x2(self, opacity: f32) -> Vec<u8> {
        let op = opacity.clamp(0.05, 1.0);
        let mut out = vec![0u8; 256 * 2 * 4];
        for i in 0..256usize {
            let u = i as f32 / 255.0;
            // Smooth ramp out of zero (0..0.14) into full opacity; volumetric shader applies
            // `beadInk = mix(0.30, 1.0, t)` so mid-strength strikes stay crisp without crushing contrast.
            let alpha_curve = if u < 0.03 {
                0.0
            } else if u < 0.16 {
                ((u - 0.03) / 0.13).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let a = (alpha_curve * op * 255.0).round().clamp(0.0, 255.0) as u8;

            // Row 0: negative (`0 -> -1`)
            let neg = self.sample_rgb(-u);
            let o0 = i * 4;
            out[o0] = neg[0];
            out[o0 + 1] = neg[1];
            out[o0 + 2] = neg[2];
            out[o0 + 3] = a;

            // Row 1: positive (`0 -> +1`)
            let pos = self.sample_rgb(u);
            let o1 = (256 + i) * 4;
            out[o1] = pos[0];
            out[o1 + 1] = pos[1];
            out[o1 + 2] = pos[2];
            out[o1 + 3] = a;
        }
        out
    }
}

#[inline]
fn hex_to_rgb(hex: u32) -> [u8; 3] {
    [((hex >> 16) & 0xff) as u8, ((hex >> 8) & 0xff) as u8, (hex & 0xff) as u8]
}

#[inline]
fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn rgb_to_oklab(rgb: [u8; 3]) -> [f32; 3] {
    let r = srgb_to_linear(rgb[0] as f32 / 255.0);
    let g = srgb_to_linear(rgb[1] as f32 / 255.0);
    let b = srgb_to_linear(rgb[2] as f32 / 255.0);

    let l = (0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();

    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

fn oklab_to_rgb(lab: [f32; 3]) -> [u8; 3] {
    let [big_l, a, b] = lab;
    let l_ = big_l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = big_l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = big_l - 0.089_484_18 * a - 1.291_485_5 * b;

    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;

    let r = 4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s;
    let g = -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s;
    let b_out = -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s;

    [
        (linear_to_srgb(r) * 255.0).round().clamp(0.0, 255.0) as u8,
        (linear_to_srgb(g) * 255.0).round().clamp(0.0, 255.0) as u8,
        (linear_to_srgb(b_out) * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

fn oklab_lerp(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let la = rgb_to_oklab(a);
    let lb = rgb_to_oklab(b);
    oklab_to_rgb([
        la[0] + (lb[0] - la[0]) * t,
        la[1] + (lb[1] - la[1]) * t,
        la[2] + (lb[2] - la[2]) * t,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn black_scholes_atm_greeks_match_analytical_values() {
        let now = 1_700_000_000_000i64;
        let expiry = now + YEAR_MS as i64; // T = 1.0 yr
        let call = black_scholes_greeks(100.0, 100.0, 50.0, expiry, now, true);
        let put = black_scholes_greeks(100.0, 100.0, 50.0, expiry, now, false);

        // d1 = 0.25, N(0.25) ≈ 0.598706
        assert!((call.delta - 0.5987).abs() < 0.001, "call delta {}", call.delta);
        assert!((put.delta - (call.delta - 1.0)).abs() < 1e-9);
        assert!((call.gamma - put.gamma).abs() < 1e-12);
        assert!(call.gamma > 0.007 && call.gamma < 0.008, "gamma {}", call.gamma);
        assert!(call.vega > 0.35 && call.vega < 0.40, "vega {}", call.vega);
        assert!(call.charm.is_finite() && call.vanna.is_finite());

        // Under 15 minutes to expiry: charm and vanna zeroed.
        let near = black_scholes_greeks(100.0, 100.0, 50.0, now + 600_000, now, true);
        assert_eq!(near.charm, 0.0);
        assert_eq!(near.vanna, 0.0);
        assert!(near.gamma > 0.0);
    }

    #[test]
    fn aggregate_all_metrics_and_gex_vex_combiner() {
        let now = 1_700_000_000_000i64;
        let exp = now + (14.0 * DAY_MS) as i64;
        let contracts = vec![
            OptionContract { strike: 50.0, expiry_ms: exp, is_call: false, oi: 200.0, mark_iv: 80.0, underlying_price: 58.0, multiplier: 1.0 },
            OptionContract { strike: 58.0, expiry_ms: exp, is_call: true, oi: 300.0, mark_iv: 75.0, underlying_price: 58.0, multiplier: 1.0 },
            OptionContract { strike: 58.0, expiry_ms: exp, is_call: false, oi: 100.0, mark_iv: 77.0, underlying_price: 58.0, multiplier: 1.0 },
            OptionContract { strike: 65.0, expiry_ms: exp, is_call: true, oi: 250.0, mark_iv: 82.0, underlying_price: 58.0, multiplier: 1.0 },
        ];

        let gex = aggregate_column(&contracts, 58.0, now, OptionMetric::NetGex, ExpiryFilter::All);
        assert_eq!(gex.len(), 3);
        assert!(gex[0].1 < 0.0, "50 put should have negative GEX");
        assert!(gex[1].1 > 0.0, "58 net call>put should have positive GEX");
        assert!(gex[2].1 > 0.0, "65 call should have positive GEX");

        let gv = aggregate_column(&contracts, 58.0, now, OptionMetric::GexVex, ExpiryFilter::All);
        assert_eq!(gv.len(), 3);
        assert!(gv.iter().any(|(_, v)| (v.abs() - 100.0).abs() < 1e-6));

        let oi = aggregate_column(&contracts, 58.0, now, OptionMetric::Oi, ExpiryFilter::All);
        assert!((oi[1].1 - 400.0).abs() < 1e-6);

        let iv = aggregate_column(&contracts, 58.0, now, OptionMetric::Iv, ExpiryFilter::All);
        assert!((iv[0].1 - 80.0).abs() < 1e-6);
        assert!((iv[1].1 - 75.0).abs() < 1e-6); // OTM at K == spot prefers CALL
    }

    #[test]
    fn flip_contour_and_nodes_classification() {
        let levels = vec![
            (50.0, -100.0),
            (55.0, -40.0),
            (60.0, 200.0),
            (65.0, 80.0),
        ];
        // Cum: -100 @ 50, -140 @ 55, +60 @ 60 -> crossing between 55 and 60 at 55 + 5 * 140/200 = 58.5
        let flip = cumulative_flip_price(&levels).unwrap();
        assert!((flip - 58.5).abs() < 1e-9, "flip {flip}");

        let summary = classify_nodes(&levels, 57.0);
        assert!((summary.below_net - (-140.0)).abs() < 1e-9);
        assert!((summary.above_net - 280.0).abs() < 1e-9);
        assert_eq!(summary.nodes[0].role, NodeRole::Top);
        assert_eq!(summary.nodes[0].strike, 60.0);
        assert!(summary.nodes.iter().any(|n| n.role == NodeRole::Floor && n.strike == 50.0));
        assert!(summary.nodes.iter().any(|n| n.role == NodeRole::Ceiling && n.strike == 60.0 || n.strike == 65.0));
    }

    #[test]
    fn oklab_ember_palette_endpoints_and_lut_size() {
        let neg = OptionsPalette::Ember.sample_rgb(-1.0);
        let mid = OptionsPalette::Ember.sample_rgb(0.0);
        let pos = OptionsPalette::Ember.sample_rgb(1.0);
        assert_eq!(neg, [0x93, 0x66, 0xd1]);
        assert_eq!(mid, [0x0a, 0x0a, 0x0a]);
        assert_eq!(pos, [0xec, 0x7c, 0x04]);

        let lut = OptionsPalette::Ember.lut_rgba_256x2(0.85);
        assert_eq!(lut.len(), 256 * 2 * 4);
        assert_eq!(lut[3], 0); // zero magnitude is transparent
        assert!(lut[255 * 4 + 3] >= 210); // full negative magnitude near 85% opacity
    }

    #[test]
    fn dealer_flow_reconciliation_caps_oi_and_enforces_coverage_threshold() {
        // High coverage (0.8), inventory within OI -> dealer signed
        let (w, signed) = reconcile_dealer_weight(100.0, true, Some(-60.0), 0.8);
        assert!(signed);
        assert!((w - (-60.0)).abs() < 1e-9);

        // Inventory exceeds OI (|inv| = 200, oi = 100 -> recon_quality = 0.5, cov = 1.0 * 0.5 < 0.6 -> fallback naive)
        let (w_fall, signed_fall) = reconcile_dealer_weight(100.0, true, Some(-200.0), 1.0);
        assert!(!signed_fall);
        assert!((w_fall - 100.0).abs() < 1e-9);

        // Inventory slightly exceeds OI (|inv| = 120, oi = 100 -> recon_quality = 0.833, cov = 0.833 >= 0.6 -> capped to -100)
        let (w_cap, signed_cap) = reconcile_dealer_weight(100.0, true, Some(-120.0), 1.0);
        assert!(signed_cap);
        assert!((w_cap - (-100.0)).abs() < 1e-9);

        // Full aggregate_column_with_basis reports dealer_pct and flips sign on dealer-short calls
        let now = 1_700_000_000_000i64;
        let exp = now + (14.0 * DAY_MS) as i64;
        let contracts = vec![OptionContract {
            strike: 60.0,
            expiry_ms: exp,
            is_call: true,
            oi: 200.0,
            mark_iv: 75.0,
            underlying_price: 58.0,
            multiplier: 1.0,
        }];
        let mut inv = std::collections::HashMap::new();
        inv.insert(contract_flow_key(exp, 60.0, true), -150.0);
        let (lvls, pct) = aggregate_column_with_basis(
            &contracts,
            58.0,
            now,
            OptionMetric::NetGex,
            ExpiryFilter::All,
            OptionBasis::DealerFlow,
            Some(&inv),
            1.0,
        );
        assert_eq!(lvls.len(), 1);
        assert!(lvls[0].1 < 0.0, "dealer-short call must produce negative GEX");
        assert!((pct - 100.0).abs() < 1e-6);
    }

    #[test]
    fn per_contract_coverage_prevents_partial_window_inversion_and_multi_venue_double_count() {
        let now = 1_700_000_000_000i64;
        let exp = now + (2.0 * DAY_MS) as i64;
        // Strike 45000 Put across two venues (Deribit 4000 + Bybit 500 = 4500 total OI)
        // with only partial coverage (0.05) and positive closing-trade flow (+300):
        // must stay on naive (-4500), NOT flip to +300!
        let put_a = OptionContract { strike: 45_000.0, expiry_ms: exp, is_call: false, oi: 4000.0, mark_iv: 60.0, underlying_price: 47_000.0, multiplier: 1.0 };
        let put_b = OptionContract { strike: 45_000.0, expiry_ms: exp, is_call: false, oi: 500.0, mark_iv: 60.0, underlying_price: 47_000.0, multiplier: 1.0 };
        // Strike 47500 Call with full lifetime coverage (1.0) and dealer-short inv (-200 out of 300 total OI across 2 venues):
        let call_a = OptionContract { strike: 47_500.0, expiry_ms: exp, is_call: true, oi: 200.0, mark_iv: 45.0, underlying_price: 47_000.0, multiplier: 1.0 };
        let call_b = OptionContract { strike: 47_500.0, expiry_ms: exp, is_call: true, oi: 100.0, mark_iv: 45.0, underlying_price: 47_000.0, multiplier: 1.0 };

        let mut dmap = std::collections::HashMap::new();
        dmap.insert(contract_flow_key(exp, 45_000.0, false), DealerFlowEntry { inv: 300.0, coverage: 0.05 });
        dmap.insert(contract_flow_key(exp, 47_500.0, true), DealerFlowEntry { inv: -200.0, coverage: 1.0 });

        let contracts = vec![put_a.clone(), put_b.clone(), call_a.clone(), call_b.clone()];
        let (lvls, pct) = aggregate_column_with_dealer_map(
            &contracts,
            47_000.0,
            now,
            OptionMetric::NetGex,
            ExpiryFilter::All,
            OptionBasis::DealerFlow,
            Some(&dmap),
        );
        let gex_45k = lvls.iter().find(|(k, _)| (*k - 45_000.0).abs() < 1.0).unwrap().1;
        let gex_475 = lvls.iter().find(|(k, _)| (*k - 47_500.0).abs() < 1.0).unwrap().1;
        assert!(gex_45k < 0.0, "low-coverage put must stay negative naive OI, got {gex_45k}");
        assert!(gex_475 < 0.0, "full-coverage dealer-short call must flip negative, got {gex_475}");

        // Verify multi-venue proportional share did NOT double-count inv=-200:
        let g = black_scholes_greeks(47_000.0, 47_500.0, 45.0, exp, now, true).gamma;
        let expected_475 = -200.0 * g * 47_000.0 * 47_000.0 * 0.01;
        assert!((gex_475 - expected_475).abs() < 1e-3, "got {gex_475}, expected {expected_475}");
        assert!(pct > 0.0 && pct < 100.0, "mixed coverage pct should be strictly between 0 and 100, got {pct}");
    }
}
