//! Indicators a reader adds to the chart.
//!
//! Studies sharing a `group` share a pane: a pane has one price scale, and mixing
//! scales is how RSI ends up a flat line beside a MACD measured in dollars.

use crate::format::{fixed, plain};
use crate::indicators::{self, Series};
use crate::time::{london, new_york, weekday, week_index, month_index, year_of, DAY, HOUR, MINUTE};
use crate::Candle;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StudyKind {
    Ema,
    Sma,
    Bb,
    Rsi,
    StochRsi,
    Macd,
    Atr,
    Keltner,
    /// GARCH(1,1) ±kσ forecast bands on price with shock markers and sizing readout.
    GarchBands,
    /// GARCH(1,1) conditional volatility (σ %), normal level (σ∞), |r| shock bars, and sizing readout.
    GarchVol,
    Ichimoku,
    Sessions,
    Moon,
    VolumeDelta,
    /// Cumulative volume delta: a running sum of each bar's, started again as its anchor turns over.
    Cvd,
    VisibleProfile,
    KeyLevels,
    Avwap,
    Vwap,
    VwapLevels,
    SwingMap,
    OpenInterest,
    Flow,
    /// One of the reader's own formulas (crates/frost-script): its lines come worked out, from the page.
    Formula,
    /// CoinGlass funding rate, in percent, a pane of its own.
    Funding,
    /// CoinGlass liquidations per bar: shorts up, longs down.
    Liq,
    /// CoinGlass taker buy less sell value, in dollars.
    Taker,
    /// CoinGlass aggregated long/short account ratio.
    LongShort,
    /// The crypto fear and greed index, 0 to 100.
    FearGreed,
    /// Coinbase premium index: Coinbase spot against Binance.
    Premium,
    /// Futures against spot volume, as a ratio.
    FutSpot,
    /// Aggregated futures CVD across venues, in coins.
    FutCvd,
    /// Aggregated spot CVD across venues, in coins.
    SpotCvd,
    /// Order book bid & ask depth within 1% of mid price.
    ObDepth,
    /// Order book bid minus ask depth within 1% of mid price.
    ObDepthDelta,
    /// Order book bid to ask depth ratio within 1%.
    ObDepthRatio,
    /// Active taker buy minus sell quantity in coins.
    TakerQty,
    /// Active taker buy minus sell trade count.
    TakerCount,
    /// Aggregated futures taker buy minus sell USD volume.
    AggFutTaker,
    /// Aggregated spot taker buy minus sell USD volume.
    AggSpotTaker,
    /// Aggregated futures total USD volume.
    AggFutVol,
    /// Aggregated spot total USD volume.
    AggSpotVol,
    /// Aggregated spot resting bid & ask depth within 1%.
    AggSpotDepth,
    /// Aggregated spot bid minus ask depth within 1%.
    AggSpotDepthDelta,
    /// Aggregated spot bid to ask depth ratio within 1%.
    AggSpotDepthRatio,
    /// Aggregated futures resting bid & ask depth within 1%.
    AggFutDepth,
    /// Aggregated futures bid minus ask depth within 1%.
    AggFutDepthDelta,
    /// Aggregated futures bid to ask depth ratio within 1%.
    AggFutDepthRatio,
    /// Whale activity index tier 1.
    Whale1,
    /// Whale activity index tier 2.
    Whale2,
    /// Whale activity index tier 3.
    Whale3,
    /// Whale activity index tier 4.
    Whale4,
    OiDelta,
    OiUm,
    OiCm,
    OiAgg,
    CmeBtcOi,
    CmeEthOi,
    OiMc,
    Pfr,
    AvgFr,
    LsAcc,
    LsTopPos,
    LsTopAcc,
    NetLong,
    NetShort,
    LiqCoin,
    LiqUm,
    LiqCm,
    IndexPrice,
    Basis,
    MarketCap,
    PremiumIdx,
    MarginRate,
    GrayscaleOi,
    /// CoinGlass liquidation heatmap behind the candles: its cells come from the page.
    LiqHeat,
    /// Resting order book liquidity heatmap behind the candles.
    BookHeat,
    /// Options exposure heatmap behind the candles (GEX, VEX, DEX, Charm, Vanna, OI, IV).
    OptionsHeat,
    /// Options gamma exposure walls and flip, from the page.
    Gex,
    /// One TPO block profile per session (a UTC day, week or month) over the candles, with the session's
    /// volume or delta profile beside it. Worked out of the bars (and the footprint, where the chart holds one).
    SessionTpo,
    /// Large aggressive trades marked where they printed, sized against the run of them, and the zones they leave.
    BigTraders,
    /// A bubble on each price bin of each bar that traded enough, by volume or by delta.
    VolumeBubbles,
}

impl StudyKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ema => "ema",
            Self::Sma => "sma",
            Self::Bb => "bb",
            Self::Rsi => "rsi",
            Self::StochRsi => "stochrsi",
            Self::Macd => "macd",
            Self::Atr => "atr",
            Self::Keltner => "keltner",
            Self::GarchBands => "garchbands",
            Self::GarchVol => "garchvol",
            Self::Ichimoku => "ichimoku",
            Self::Sessions => "sessions",
            Self::Moon => "moon",
            Self::VolumeDelta => "volumedelta",
            Self::Cvd => "cvd",
            Self::VisibleProfile => "vpvr",
            Self::KeyLevels => "keylevels",
            Self::Avwap => "avwap",
            Self::Vwap => "vwap",
            Self::VwapLevels => "vwaplevels",
            Self::SwingMap => "swingmap",
            Self::OpenInterest => "oi",
            Self::Flow => "flow",
            Self::Formula => "formula",
            Self::Funding => "funding",
            Self::Liq => "liq",
            Self::Taker => "taker",
            Self::LongShort => "ls",
            Self::FearGreed => "fng",
            Self::Premium => "premium",
            Self::FutSpot => "futspot",
            Self::FutCvd => "futcvd",
            Self::SpotCvd => "spotcvd",
            Self::ObDepth => "obdepth",
            Self::ObDepthDelta => "obdepthdelta",
            Self::ObDepthRatio => "obdepthratio",
            Self::TakerQty => "takerqty",
            Self::TakerCount => "takercount",
            Self::AggFutTaker => "aggfuttaker",
            Self::AggSpotTaker => "aggspottaker",
            Self::AggFutVol => "aggfutvol",
            Self::AggSpotVol => "aggspotvol",
            Self::AggSpotDepth => "aggspotdepth",
            Self::AggSpotDepthDelta => "aggspotdepthdelta",
            Self::AggSpotDepthRatio => "aggspotdepthratio",
            Self::AggFutDepth => "aggfutdepth",
            Self::AggFutDepthDelta => "aggfutdepthdelta",
            Self::AggFutDepthRatio => "aggfutdepthratio",
            Self::Whale1 => "whale1",
            Self::Whale2 => "whale2",
            Self::Whale3 => "whale3",
            Self::Whale4 => "whale4",
            Self::OiDelta => "oidelta",
            Self::OiUm => "oium",
            Self::OiCm => "oicm",
            Self::OiAgg => "oiagg",
            Self::CmeBtcOi => "cmebtcoi",
            Self::CmeEthOi => "cmeethoi",
            Self::OiMc => "oimc",
            Self::Pfr => "pfr",
            Self::AvgFr => "avgfr",
            Self::LsAcc => "lsacc",
            Self::LsTopPos => "lstoppos",
            Self::LsTopAcc => "lstopacc",
            Self::NetLong => "netlong",
            Self::NetShort => "netshort",
            Self::LiqCoin => "liqcoin",
            Self::LiqUm => "liqum",
            Self::LiqCm => "liqcm",
            Self::IndexPrice => "indexprice",
            Self::Basis => "basis",
            Self::MarketCap => "marketcap",
            Self::PremiumIdx => "premiumidx",
            Self::MarginRate => "marginrate",
            Self::GrayscaleOi => "grayscaleoi",
            Self::LiqHeat => "liqheat",
            Self::BookHeat => "bookheat",
            Self::OptionsHeat => "optheat",
            Self::Gex => "gex",
            Self::SessionTpo => "sessiontpo",
            Self::BigTraders => "bigtraders",
            Self::VolumeBubbles => "volbubbles",
        }
    }

    /// What a CoinGlass study asks the server's `/api/feeds/kline` for, as `kind`.
    pub fn feed_kind(self) -> Option<&'static str> {
        Some(match self {
            Self::Funding => "funding",
            Self::Liq => "liq",
            Self::Taker => "taker_val",
            Self::LongShort => "ls_ratio",
            Self::FearGreed => "fear_greed",
            Self::Premium => "cb_premium",
            Self::FutSpot => "fut_spot_ratio",
            Self::FutCvd => "agg_fut_cvd",
            Self::SpotCvd => "agg_spot_cvd",
            Self::ObDepth => "ob_depth",
            Self::ObDepthDelta => "ob_depth_delta",
            Self::ObDepthRatio => "ob_depth_ratio",
            Self::TakerQty => "taker_qty",
            Self::TakerCount => "taker_count",
            Self::AggFutTaker => "agg_fut_taker",
            Self::AggSpotTaker => "agg_spot_taker",
            Self::AggFutVol => "agg_fut_vol",
            Self::AggSpotVol => "agg_spot_vol",
            Self::AggSpotDepth => "agg_spot_depth",
            Self::AggSpotDepthDelta => "agg_spot_depth_delta",
            Self::AggSpotDepthRatio => "agg_spot_depth_ratio",
            Self::AggFutDepth => "agg_fut_depth",
            Self::AggFutDepthDelta => "agg_fut_depth_delta",
            Self::AggFutDepthRatio => "agg_fut_depth_ratio",
            Self::Whale1 => "whale_1",
            Self::Whale2 => "whale_2",
            Self::Whale3 => "whale_3",
            Self::Whale4 => "whale_4",
            Self::OiDelta => "oi_delta",
            Self::OiUm => "oi_um",
            Self::OiCm => "oi_cm",
            Self::OiAgg => "oi_agg",
            Self::CmeBtcOi => "cme_btc_oi",
            Self::CmeEthOi => "cme_eth_oi",
            Self::OiMc => "oi_mc_ratio",
            Self::Pfr => "pfr",
            Self::AvgFr => "avg_fr",
            Self::LsAcc => "ls_acc",
            Self::LsTopPos => "ls_top_pos",
            Self::LsTopAcc => "ls_top_acc",
            Self::NetLong => "net_long",
            Self::NetShort => "net_short",
            Self::LiqCoin => "liq_coin",
            Self::LiqUm => "liq_um",
            Self::LiqCm => "liq_cm",
            Self::IndexPrice => "index_price",
            Self::Basis => "basis",
            Self::MarketCap => "market_cap",
            Self::PremiumIdx => "premium_idx",
            Self::MarginRate => "margin_rate",
            Self::GrayscaleOi => "grayscale_oi",
            _ => return None,
        })
    }

    /// Drawn from what the page hands the chart, not worked out of the bars.
    pub fn is_overlay_feed(self) -> bool {
        matches!(self, Self::LiqHeat | Self::BookHeat | Self::OptionsHeat | Self::Gex)
    }
}

/// A series the server fetched from CoinGlass, oldest first: what a CoinGlass study folds into the bars.
#[derive(Clone, Debug, PartialEq)]
pub struct ExternalFeed {
    pub kind: StudyKind,
    pub time: Vec<i64>,
    pub primary: Vec<f64>,
    pub secondary: Vec<f64>,
    /// Where the series came from when the main source had nothing, as the legend says it;
    /// empty for the main source.
    pub fallback: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Price,
    Pct,
    /// Stoch RSI in a pane of its own, apart from RSI's, when the chart says so.
    Stoch,
    Macd,
    Atr,
    /// GARCH conditional volatility in percent, in a pane of its own (0% floor).
    Garch,
    /// Open interest: its own pane, in coins or dollars.
    Oi,
    /// Bought less sold, in coins.
    Delta,
    /// Bought less sold, added up: far larger than one bar's, so a pane apart from `Delta`.
    Cvd,
    /// A VWAP of volume, in coins: no price, so a pane of its own.
    Volume,
    /// A formula's own pane: one each, by its place among the chart's formulas.
    Formula(u8),
    /// A CoinGlass series' own pane, by its place in `FEED_PANES`.
    Feed(u8),
}

/// The panes CoinGlass studies draw in, by name.
pub const FEED_PANES: [&str; 51] = [
    "fd0", "fd1", "fd2", "fd3", "fd4", "fd5", "fd6", "fd7", "fd8", "fd9",
    "fd10", "fd11", "fd12", "fd13", "fd14", "fd15", "fd16", "fd17", "fd18", "fd19",
    "fd20", "fd21", "fd22", "fd23", "fd24", "fd25", "fd26", "fd27", "fd28", "fd29",
    "fd30", "fd31", "fd32", "fd33", "fd34", "fd35", "fd36", "fd37", "fd38", "fd39",
    "fd40", "fd41", "fd42", "fd43", "fd44", "fd45", "fd46", "fd47", "fd48", "fd49",
    "fd50",
];

/// The panes formulas draw in, by name, and their lines', fills' and marks' keys.
pub const FORMULA_PANES: [&str; 8] = ["fx0", "fx1", "fx2", "fx3", "fx4", "fx5", "fx6", "fx7"];
pub const FORMULA_LINES: [&str; 16] = ["p0", "p1", "p2", "p3", "p4", "p5", "p6", "p7", "p8", "p9", "p10", "p11", "p12", "p13", "p14", "p15"];
pub const FORMULA_FILLS: [&str; 8] = ["f0", "f1", "f2", "f3", "f4", "f5", "f6", "f7"];
pub const FORMULA_MARKS: [&str; 8] = ["m0", "m1", "m2", "m3", "m4", "m5", "m6", "m7"];

impl Group {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Price => "price",
            Self::Pct => "pct",
            Self::Stoch => "stoch",
            Self::Macd => "macd",
            Self::Atr => "atr",
            Self::Garch => "garch",
            Self::Oi => "oi",
            Self::Delta => "delta",
            Self::Cvd => "cvd",
            Self::Volume => "vol",
            Self::Formula(n) => FORMULA_PANES[usize::from(n) % FORMULA_PANES.len()],
            Self::Feed(n) => FEED_PANES[usize::from(n) % FEED_PANES.len()],
        }
    }
}

pub struct StudyParam {
    pub name: &'static str,
    pub default: f64,
    pub min: f64,
    pub max: f64,
    /// What a value moves by: whole for a length, finer for a multiplier.
    pub step: f64,
}

/// What the engine needs of a study: the page's own catalogue
/// (web/src/lib/study-schema) names and describes it, in the picker's chunk
/// rather than in the wasm every chart waits for.
pub struct StudyDefinition {
    pub kind: StudyKind,
    pub short: &'static str,
    pub group: Group,
    pub params: &'static [StudyParam],
}

const fn p(name: &'static str, default: u32, min: u32, max: u32) -> StudyParam {
    StudyParam { name, default: default as f64, min: min as f64, max: max as f64, step: 1.0 }
}

/// A money or coin amount, in hundredths; 0 leaves the share beside it in force.
const fn amount(name: &'static str) -> StudyParam {
    StudyParam { name, default: 0.0, min: 0.0, max: 1e15, step: 0.01 }
}

/// A multiplier, in tenths.
const fn x(name: &'static str, default: f64, min: f64) -> StudyParam {
    StudyParam { name, default, min, max: 10.0, step: 0.1 }
}

/// What `vwap`'s first parameter starts it from.
pub(crate) const VWAP_ANCHORS: [&str; 5] = ["Session", "Week", "Month", "Year", "Quarter"];
/// The bars `vwap`'s `timeframe` works it out on, folded from the chart's: the first is the chart's own.
const VWAP_TIMEFRAMES: [(i64, &str); 13] = [(0, ""), (MINUTE, "1m"), (3 * MINUTE, "3m"), (5 * MINUTE, "5m"), (15 * MINUTE, "15m"), (30 * MINUTE, "30m"), (HOUR, "1h"), (2 * HOUR, "2h"), (4 * HOUR, "4h"), (6 * HOUR, "6h"), (12 * HOUR, "12h"), (DAY, "1D"), (7 * DAY, "1W")];
/// The last period's levels, as the chart labels them: `pMVAH` is last month's.
const VWAP_PREVIOUS: [[&str; 3]; 5] = [["pDVAH", "pDVWAP", "pDVAL"], ["pWVAH", "pWVWAP", "pWVAL"], ["pMVAH", "pMVWAP", "pMVAL"], ["pYVAH", "pYVWAP", "pYVAL"], ["pQVAH", "pQVWAP", "pQVAL"]];

/// The colours a formula names (crates/frost-script): its line, and the shade of a fill in it.
pub const FORMULA_COLORS: [(&str, &str, &str); 12] = [
    ("green", "#26a69a", "#26a69a26"),
    ("lime", "#aafd35", "#aafd3526"),
    ("red", "#ff4d5f", "#ff4d5f26"),
    ("orange", "#ff9800", "#ff980026"),
    ("yellow", "#ffeb3b", "#ffeb3b26"),
    ("blue", "#2962ff", "#2962ff1f"),
    ("aqua", "#00bcd4", "#00bcd426"),
    ("teal", "#009688", "#00968826"),
    ("purple", "#b388ff", "#b388ff26"),
    ("pink", "#f06292", "#f0629226"),
    ("white", "#e8e8e8", "#e8e8e81f"),
    ("gray", "#787b86", "#787b8626"),
];

/// The colours an indicator's lines start with, in order. A lone line takes the first
/// (the orange CVD is read in); a study of several takes the next for each, a band's
/// upper and lower sharing one. The chart's theme starts its indicator slots from the
/// same list (`muara_render::theme::Theme`), so a line left without a colour of its own
/// follows it, and a user's own pick for a slot moves every line that uses it.
pub const LINE_PALETTE: [&str; 6] = ["#ff9800", "#29b6f6", "#b388ff", "#26a69a", "#f06292", "#ffeb3b"];

pub static STUDIES: [StudyDefinition; 81] = [
    StudyDefinition { kind: StudyKind::Ema, short: "EMA", group: Group::Price, params: &[p("length", 50, 2, 1000)] },
    StudyDefinition { kind: StudyKind::Sma, short: "SMA", group: Group::Price, params: &[p("length", 50, 2, 1000)] },
    StudyDefinition { kind: StudyKind::Bb, short: "BB", group: Group::Price, params: &[p("length", 20, 2, 1000), x("mult", 2.0, 0.1)] },
    StudyDefinition { kind: StudyKind::Keltner, short: "KC", group: Group::Price, params: &[p("length", 20, 2, 1000), x("mult", 2.0, 0.1), p("atr", 10, 1, 1000)] },
    StudyDefinition { kind: StudyKind::Ichimoku, short: "Ichimoku", group: Group::Price, params: &[p("conversion", 9, 1, 1000), p("base", 26, 1, 1000), p("span", 52, 1, 1000), p("shift", 26, 1, 500)] },
    StudyDefinition { kind: StudyKind::Rsi, short: "RSI", group: Group::Pct, params: &[p("length", 14, 2, 1000)] },
    StudyDefinition { kind: StudyKind::StochRsi, short: "Stoch RSI", group: Group::Pct, params: &[p("rsi", 14, 2, 1000), p("stoch", 14, 2, 1000), p("k", 3, 1, 100), p("d", 3, 1, 100)] },
    StudyDefinition { kind: StudyKind::Macd, short: "MACD", group: Group::Macd, params: &[p("fast", 12, 1, 1000), p("slow", 26, 2, 1000), p("signal", 9, 1, 1000)] },
    StudyDefinition { kind: StudyKind::KeyLevels, short: "Key Levels", group: Group::Price, params: &[] },
    // A band of 0 is not drawn. `source` 0 is (H+L+C)/3 (`source_price`), 8 volume; `offset` moves the lines by bars;
    // `mode` 1 makes the bands percent of the VWAP; `hide` 1 draws nothing on daily bars and longer;
    // `timeframe` is a place in VWAP_TIMEFRAMES; `wait` 1 moves only as a bar of it closes.
    StudyDefinition {
        kind: StudyKind::Vwap,
        short: "VWAP",
        group: Group::Price,
        params: &[p("anchor", 0, 0, 4), x("band1", 1.0, 0.0), x("band2", 0.0, 0.0), x("band3", 0.0, 0.0), p("source", 0, 0, 8), StudyParam { name: "offset", default: 0.0, min: -500.0, max: 500.0, step: 1.0 }, p("mode", 0, 0, 1), p("hide", 0, 0, 1), p("timeframe", 0, 0, 12), p("wait", 1, 0, 1)],
    },
    // `periods` a bit each for the day, week, month, quarter and year; `previous` 1 labels the last of each too.
    StudyDefinition { kind: StudyKind::VwapLevels, short: "VWAP Levels", group: Group::Price, params: &[p("periods", 30, 1, 31), p("previous", 1, 0, 1), x("band", 1.0, 0.1)] },
    StudyDefinition { kind: StudyKind::Avwap, short: "Multi-VWAP", group: Group::Price, params: &[] },
    StudyDefinition { kind: StudyKind::SwingMap, short: "Swings", group: Group::Price, params: &[p("left", 5, 1, 100), p("right", 5, 1, 100)] },
    StudyDefinition { kind: StudyKind::Flow, short: "Flow", group: Group::Price, params: &[] },
    StudyDefinition { kind: StudyKind::Sessions, short: "Sessions", group: Group::Price, params: &[] },
    StudyDefinition { kind: StudyKind::Moon, short: "Moon", group: Group::Price, params: &[] },
    // `view` 0 each bar's, 1 cumulative.
    StudyDefinition { kind: StudyKind::VolumeDelta, short: "Vol Delta", group: Group::Delta, params: &[p("view", 0, 0, 1)] },
    // `reset` 0 never, else one more than a place in VWAP_ANCHORS; `view` 0 a line, 1 candles; `smooth` an EMA's length, 0 none.
    StudyDefinition { kind: StudyKind::Cvd, short: "CVD", group: Group::Cvd, params: &[p("reset", 0, 0, 5), p("view", 0, 0, 1), p("smooth", 0, 0, 1000)] },
    // `side` 0 Auto (right edge, automatically moves left when orderbook heatmap profile is active), 1 Left, 2 Right;
    // `profileType` 0 Volume, 1 Bid/Ask, 2 Delta, 3 Delta + Total;
    // `style` 0 Solid, 1 Hollow, 2 Line, 3 Combined; `envelope` 0 Off, 1 On; `rowTicks` 0 auto (FRVP Auto grouping in ticks; `rows` kept only for index compat / unknown-tick fallback), else fixed tick height;
    // `source` 0 Footprint (fallback OHLCV), 1 Candles only; `vwap` 0 Off, 1 On; `labels` 0 Off, 1 On; `lineReach` 0 Profile only, 1 Full chart, 2 Off.
    StudyDefinition { kind: StudyKind::VisibleProfile, short: "VPVR", group: Group::Price, params: &[p("rows", 200, 5, 400), p("va", 70, 1, 100), p("width", 14, 5, 90), p("side", 0, 0, 2), p("profileType", 3, 0, 3), p("style", 3, 0, 3), p("envelope", 1, 0, 1), p("rowTicks", 0, 0, 100_000), p("source", 0, 0, 1), p("vwap", 0, 0, 1), p("labels", 0, 0, 1), p("lineReach", 0, 0, 2)] },
    StudyDefinition { kind: StudyKind::Atr, short: "ATR", group: Group::Atr, params: &[p("length", 14, 2, 1000)] },
    // `mode`: 0 Auto MLE, 1 EWMA (0.94), 2 Manual (α, β); `mult`: stop k·σ; `risk`: USD risk;
    // `alpha` & `beta`: manual GARCH weights; `seasonality`: intraday UTC hour normalization (<4h); `shocks`: markers.
    StudyDefinition {
        kind: StudyKind::GarchBands,
        short: "GARCH Bands",
        group: Group::Price,
        params: &[
            p("mode", 0, 0, 2),
            StudyParam { name: "mult", default: 2.0, min: 0.5, max: 6.0, step: 0.1 },
            StudyParam { name: "risk", default: 100.0, min: 1.0, max: 1_000_000.0, step: 10.0 },
            StudyParam { name: "alpha", default: 0.10, min: 0.01, max: 0.45, step: 0.01 },
            StudyParam { name: "beta", default: 0.88, min: 0.10, max: 0.98, step: 0.01 },
            p("seasonality", 1, 0, 1),
            p("shocks", 1, 0, 1),
        ],
    },
    StudyDefinition {
        kind: StudyKind::GarchVol,
        short: "GARCH Vol",
        group: Group::Garch,
        params: &[
            p("mode", 0, 0, 2),
            StudyParam { name: "mult", default: 2.0, min: 0.5, max: 6.0, step: 0.1 },
            StudyParam { name: "risk", default: 100.0, min: 1.0, max: 1_000_000.0, step: 10.0 },
            StudyParam { name: "alpha", default: 0.10, min: 0.01, max: 0.45, step: 0.01 },
            StudyParam { name: "beta", default: 0.88, min: 0.10, max: 0.98, step: 0.01 },
            p("seasonality", 1, 0, 1),
        ],
    },
    // `venues` is a bit per venue in the server's order; `measure` 0 coins, 1 dollars; `view` 0 candles, 1 line.
    StudyDefinition { kind: StudyKind::OpenInterest, short: "Aggregated OI", group: Group::Oi, params: &[p("venues", OI_ALL_VENUES, 1, OI_ALL_VENUES), p("measure", 0, 0, 1), p("view", 0, 0, 1)] },
    // CoinGlass Legend's series, each in a pane of its own, fetched by the server.
    StudyDefinition { kind: StudyKind::Funding, short: "Funding Rate", group: Group::Feed(0), params: &[] },
    StudyDefinition { kind: StudyKind::Liq, short: "Liquidations", group: Group::Feed(1), params: &[] },
    StudyDefinition { kind: StudyKind::Taker, short: "Taker Buy/Sell Value", group: Group::Feed(2), params: &[] },
    StudyDefinition { kind: StudyKind::LongShort, short: "Long/Short Ratio", group: Group::Feed(3), params: &[] },
    StudyDefinition { kind: StudyKind::FearGreed, short: "Fear & Greed", group: Group::Feed(4), params: &[] },
    StudyDefinition { kind: StudyKind::Premium, short: "Coinbase Premium", group: Group::Feed(5), params: &[] },
    StudyDefinition { kind: StudyKind::FutSpot, short: "Futures/Spot Volume", group: Group::Feed(6), params: &[] },
    StudyDefinition { kind: StudyKind::FutCvd, short: "Futures CVD", group: Group::Feed(7), params: &[] },
    StudyDefinition { kind: StudyKind::SpotCvd, short: "Spot CVD", group: Group::Feed(8), params: &[] },
    StudyDefinition { kind: StudyKind::ObDepth, short: "Order Book Depth (1%)", group: Group::Feed(9), params: &[] },
    StudyDefinition { kind: StudyKind::ObDepthDelta, short: "Order Book Depth Delta", group: Group::Feed(10), params: &[] },
    StudyDefinition { kind: StudyKind::ObDepthRatio, short: "Order Book Depth Ratio", group: Group::Feed(11), params: &[] },
    StudyDefinition { kind: StudyKind::TakerQty, short: "Active Buy/Sell Volume", group: Group::Feed(12), params: &[] },
    StudyDefinition { kind: StudyKind::TakerCount, short: "Active Buy/Sell Trades", group: Group::Feed(13), params: &[] },
    StudyDefinition { kind: StudyKind::AggFutTaker, short: "Aggregated Futures Taker Delta", group: Group::Feed(14), params: &[] },
    StudyDefinition { kind: StudyKind::AggSpotTaker, short: "Aggregated Spot Taker Delta", group: Group::Feed(15), params: &[] },
    StudyDefinition { kind: StudyKind::AggFutVol, short: "Aggregated Futures Volume", group: Group::Feed(16), params: &[] },
    StudyDefinition { kind: StudyKind::AggSpotVol, short: "Aggregated Spot Volume", group: Group::Feed(17), params: &[] },
    StudyDefinition { kind: StudyKind::AggSpotDepth, short: "Aggregated Spot Bid & Ask", group: Group::Feed(18), params: &[] },
    StudyDefinition { kind: StudyKind::AggSpotDepthDelta, short: "Aggregated Spot Depth Delta", group: Group::Feed(19), params: &[] },
    StudyDefinition { kind: StudyKind::AggSpotDepthRatio, short: "Aggregated Spot Depth Ratio", group: Group::Feed(20), params: &[] },
    StudyDefinition { kind: StudyKind::AggFutDepth, short: "Aggregated Futures Bid & Ask", group: Group::Feed(21), params: &[] },
    StudyDefinition { kind: StudyKind::AggFutDepthDelta, short: "Aggregated Futures Depth Delta", group: Group::Feed(22), params: &[] },
    StudyDefinition { kind: StudyKind::AggFutDepthRatio, short: "Aggregated Futures Depth Ratio", group: Group::Feed(23), params: &[] },
    StudyDefinition { kind: StudyKind::Whale1, short: "Whale Activity 1", group: Group::Feed(24), params: &[] },
    StudyDefinition { kind: StudyKind::Whale2, short: "Whale Activity 2", group: Group::Feed(25), params: &[] },
    StudyDefinition { kind: StudyKind::Whale3, short: "Whale Activity 3", group: Group::Feed(26), params: &[] },
    StudyDefinition { kind: StudyKind::Whale4, short: "Whale Activity 4", group: Group::Feed(27), params: &[] },
    StudyDefinition { kind: StudyKind::OiDelta, short: "Open Interest Delta", group: Group::Feed(28), params: &[] },
    StudyDefinition { kind: StudyKind::OiUm, short: "USDT-M Aggregated OI", group: Group::Feed(29), params: &[] },
    StudyDefinition { kind: StudyKind::OiCm, short: "Coin-M Aggregated OI", group: Group::Feed(30), params: &[] },
    StudyDefinition { kind: StudyKind::OiAgg, short: "Coin Aggregated OI", group: Group::Feed(31), params: &[] },
    StudyDefinition { kind: StudyKind::CmeBtcOi, short: "CME BTC Futures OI", group: Group::Feed(32), params: &[] },
    StudyDefinition { kind: StudyKind::CmeEthOi, short: "CME ETH Futures OI", group: Group::Feed(33), params: &[] },
    StudyDefinition { kind: StudyKind::OiMc, short: "OI / Market Cap Ratio", group: Group::Feed(34), params: &[] },
    StudyDefinition { kind: StudyKind::Pfr, short: "Predicted Funding Rate", group: Group::Feed(35), params: &[] },
    StudyDefinition { kind: StudyKind::AvgFr, short: "OI-Weighted Funding Rate", group: Group::Feed(36), params: &[] },
    StudyDefinition { kind: StudyKind::LsAcc, short: "Long/Short Account Ratio", group: Group::Feed(37), params: &[] },
    StudyDefinition { kind: StudyKind::LsTopPos, short: "Top Trader Position Ratio", group: Group::Feed(38), params: &[] },
    StudyDefinition { kind: StudyKind::LsTopAcc, short: "Top Trader Account Ratio", group: Group::Feed(39), params: &[] },
    StudyDefinition { kind: StudyKind::NetLong, short: "Net Long Positions", group: Group::Feed(40), params: &[] },
    StudyDefinition { kind: StudyKind::NetShort, short: "Net Short Positions", group: Group::Feed(41), params: &[] },
    StudyDefinition { kind: StudyKind::LiqCoin, short: "Coin Liquidations", group: Group::Feed(42), params: &[] },
    StudyDefinition { kind: StudyKind::LiqUm, short: "USDT-M Aggregated Liquidations", group: Group::Feed(43), params: &[] },
    StudyDefinition { kind: StudyKind::LiqCm, short: "Coin-M Aggregated Liquidations", group: Group::Feed(44), params: &[] },
    StudyDefinition { kind: StudyKind::IndexPrice, short: "Index Price", group: Group::Feed(45), params: &[] },
    StudyDefinition { kind: StudyKind::Basis, short: "Basis", group: Group::Feed(46), params: &[] },
    StudyDefinition { kind: StudyKind::MarketCap, short: "Market Cap", group: Group::Feed(47), params: &[] },
    StudyDefinition { kind: StudyKind::PremiumIdx, short: "Premium Index", group: Group::Feed(48), params: &[] },
    StudyDefinition { kind: StudyKind::MarginRate, short: "Borrow Yearly Interest Rate", group: Group::Feed(49), params: &[] },
    StudyDefinition { kind: StudyKind::GrayscaleOi, short: "Grayscale Holdings", group: Group::Feed(50), params: &[] },
    // `palette` 0..11 (Aurora..Ink); `opacity` and `threshold` in percent; `profile` right edge; `model` 1..3.
    StudyDefinition { kind: StudyKind::LiqHeat, short: "Liquidation Heatmap", group: Group::Price, params: &[p("palette", 1, 0, 16), p("opacity", 85, 10, 100), StudyParam { name: "threshold", default: 0.0, min: 0.0, max: 90.0, step: 0.01 }, p("profile", 1, 0, 1), p("model", 1, 1, 3), StudyParam { name: "ceiling", default: 70.0, min: 1.0, max: 100.0, step: 0.01 }, p("lens", 0, 0, 4), p("show", 0, 0, 2), p("keyLevels", 0, 0, 1), p("screenRange", 0, 0, 1), p("cellValues", 1, 0, 1), p("magnifier", 1, 0, 1), p("magnifierSize", 1, 0, 3), p("values", 0, 0, 1), amount("thresholdAmount"), amount("ceilingAmount"), StudyParam { name: "gamma", default: 1.0, min: 0.25, max: 4.0, step: 0.05 }] },
    StudyDefinition { kind: StudyKind::BookHeat, short: "Liquidity Heatmap", group: Group::Price, params: &[p("palette", 0, 0, 18), p("opacity", 100, 10, 100), StudyParam { name: "threshold", default: 0.0, min: 0.0, max: 90.0, step: 0.01 }, p("profile", 1, 0, 1), p("walls", 1, 0, 1), p("wallRange", 3, 1, 10), StudyParam { name: "ceiling", default: 20.0, min: 1.0, max: 100.0, step: 0.01 }, p("show", 0, 0, 2), p("exchanges", 0, 0, 1), p("unit", 0, 0, 1), p("screenRange", 0, 0, 1), p("style3d", 0, 0, 1), p("cellValues", 1, 0, 1), p("magnifier", 1, 0, 1), p("magnifierSize", 1, 0, 3), p("values", 0, 0, 1), p("profileSource", 0, 0, 2), p("profileGrid", 0, 0, 10_000), amount("thresholdAmount"), amount("ceilingAmount"), p("bookSide", 0, 0, 3), p("depthCurve", 0, 0, 1), p("liveTape", 1, 0, 1), p("extendRight", 0, 0, 1), StudyParam { name: "gamma", default: 1.0, min: 0.25, max: 4.0, step: 0.05 }] },
    // `metric` 0..7 (Net GEX, VEX, GEX+VEX, DEX, Charm, Vanna, OI, IV); `expiry` 0..3 (All, <=1M, <=1W, Nearest);
    // `basis` 0..1 (OI, Dealer flow); `palette` 0..10 (Classic..Ember); `sensitivity` 0..100; `opacity` 20..100;
    // `style` 0 Volumetric / 1 Classic; `magnifier`, `nodes`, `zeroLine`; `venues` bitmask (1 Deribit, 2 Bybit, 4 OKX, 8 Binance);
    // `nodePct` 0 Off / 1 Focus / 2 Top; `lowNodes` 0 Show / 1 Dim / 2 Fade.
    StudyDefinition { kind: StudyKind::OptionsHeat, short: "Options Heatmap", group: Group::Price, params: &[p("metric", 0, 0, 7), p("expiry", 0, 0, 3), p("basis", 0, 0, 1), p("palette", 10, 0, 10), p("sensitivity", 16, 0, 100), p("opacity", 85, 20, 100), p("style", 0, 0, 1), p("magnifier", 0, 0, 1), p("nodes", 1, 0, 1), p("zeroLine", 0, 0, 1), p("venues", 7, 1, 15), p("nodePct", 1, 0, 2), p("lowNodes", 0, 0, 2), p("magnifierSize", 1, 0, 3)] },
    // `source` 0 Derive and Deribit, 1 Derive, 2 Deribit; how many call and put walls.
    StudyDefinition { kind: StudyKind::Gex, short: "GEX Levels", group: Group::Price, params: &[p("source", 3, 0, 7), p("calls", 2, 1, 5), p("puts", 3, 1, 5), p("show", 7, 0, 7), p("label", 0, 0, 1), p("width", 1, 1, 4), p("asset", 0, 0, 12), p("maxDist", 0, 0, 100)] },
    StudyDefinition { kind: StudyKind::SessionTpo, short: "Session TPO", group: Group::Price, params: &[p("period", 0, 0, 2), p("sessions", 10, 1, 60), p("rowTicks", 0, 0, 1_000_000), p("rowsTarget", 100, 20, 400), p("valueArea", 70, 30, 95), p("block", 0, 0, 6), p("blockColour", 0, 0, 1), p("lines", 1, 0, 1), p("reach", 0, 0, 2), p("side", 2, 0, 2), p("source", 0, 0, 1), p("sideWidth", 18, 3, 80), p("sideLines", 1, 0, 1), p("sideReach", 0, 0, 1), p("labels", 1, 0, 1), p("gap", 1, 0, 1), p("opacity", 100, 10, 100), p("tooltip", 1, 0, 1)] },
    StudyDefinition {
        kind: StudyKind::BigTraders,
        short: "Big traders",
        group: Group::Price,
        params: &[
            p("input", 0, 0, 1),
            StudyParam { name: "filterMin", default: 30.0, min: 0.0, max: 100_000_000.0, step: 0.01 },
            StudyParam { name: "filterMax", default: 0.0, min: 0.0, max: 100_000_000.0, step: 0.01 },
            p("marker", 0, 0, 3),
            p("hollow", 0, 0, 1),
            p("showText", 0, 0, 1),
            StudyParam { name: "stdDev", default: 2.5, min: 0.25, max: 7.5, step: 0.25 },
            StudyParam { name: "minSize", default: 0.2, min: 0.2, max: 50.0, step: 0.2 },
            StudyParam { name: "maxSize", default: 2.0, min: 0.2, max: 50.0, step: 0.2 },
            p("minOpacity", 10, 0, 100),
            p("maxOpacity", 40, 0, 100),
            p("textInside", 1, 0, 1),
            p("tooltip", 1, 0, 1),
            p("zones", 0, 0, 1),
            p("biggestOnly", 0, 0, 1),
            p("shadowMode", 0, 0, 3),
            p("bodyMode", 2, 0, 3),
            p("zoneOpacity", 40, 0, 100),
            p("zoneBars", 10, 0, 10_000),
            p("resetSession", 0, 0, 1),
            p("triggerShadow", 0, 0, 1),
            // How far back before the chart opened the feed is read: 0 an hour, 1 four hours, 2 a day, 3 a week,
            // 4 two weeks, 5 a month, 6 the number of the chart's bars in historyBars.
            p("history", 0, 0, 6),
            p("historyBars", 500, 1, 100_000),
            // What a mark is sized against: 0 every trade so far (the reference's), 1 the bars on screen,
            // 2 its UTC day, 3 its week, 4 the last scaleBars bars up to the last on screen,
            // 5 its UTC hour, 6 its 4-hour UTC block, 7 its UTC calendar month.
            p("scaleFrom", 0, 0, 7),
            p("scaleBars", 500, 1, 100_000),
            // How a window's ceiling is computed: 0 auto (mean + std_dev * sd, original), 1 window peak max.
            p("scaleMethod", 0, 0, 1),
        ],
    },
    StudyDefinition {
        kind: StudyKind::VolumeBubbles,
        short: "Volume Bubble Delta",
        group: Group::Price,
        params: &[
            p("mode", 1, 0, 1),
            p("size", 25, 1, 200),
            StudyParam { name: "threshold", default: 30.0, min: 0.0, max: 100.0, step: 0.5 },
            StudyParam { name: "fillAlpha", default: 0.35, min: 0.0, max: 1.0, step: 0.05 },
            StudyParam { name: "outline", default: 1.0, min: 0.0, max: 5.0, step: 0.5 },
            p("scaleFrom", 0, 0, 3),
            p("lookback", 500, 1, 20_000),
            p("labels", 1, 0, 1),
            p("labelUnits", 0, 0, 2),
            StudyParam { name: "bin", default: 0.0, min: 0.0, max: 1_000_000.0, step: 0.000_001 },
            // The window's largest of the prices on screen alone (the reference's way): 0 of every price in it.
            p("screenPrices", 0, 0, 1),
        ],
    },
];

/// One bit per open interest venue, in the server's order.
pub const OI_VENUES: [&str; 8] = ["binance-usdt", "bybit-usdt", "okx-usdt", "deribit-usd", "hyperliquid-usd", "binance-usd", "bybit-usd", "okx-usd"];
pub const OI_ALL_VENUES: u32 = (1 << OI_VENUES.len()) - 1;

pub fn definition(kind: &str) -> Option<&'static StudyDefinition> {
    let kind = legacy_id(kind).unwrap_or(kind);
    STUDIES.iter().find(|d| d.kind.as_str() == kind)
}
/// Ids the feed studies had before they were renamed: a chart saved with one reads it as the new id.
const LEGACY_IDS: [(&str, &str); 30] = [
    ("cgaggspotdepthdelta", "aggspotdepthdelta"),
    ("cgaggspotdepthratio", "aggspotdepthratio"),
    ("cgaggfutdepthdelta", "aggfutdepthdelta"),
    ("cgaggfutdepthratio", "aggfutdepthratio"),
    ("cgaggspotdepth", "aggspotdepth"),
    ("cgaggspottaker", "aggspottaker"),
    ("cgobdepthdelta", "obdepthdelta"),
    ("cgobdepthratio", "obdepthratio"),
    ("cgaggfutdepth", "aggfutdepth"),
    ("cgaggfuttaker", "aggfuttaker"),
    ("cgaggspotvol", "aggspotvol"),
    ("cgtakercount", "takercount"),
    ("cgaggfutvol", "aggfutvol"),
    ("cgbookheat", "bookheat"),
    ("cgtakerqty", "takerqty"),
    ("cgfunding", "funding"),
    ("cgfutspot", "futspot"),
    ("cgliqheat", "liqheat"),
    ("cgobdepth", "obdepth"),
    ("cgpremium", "premium"),
    ("cgspotcvd", "spotcvd"),
    ("cgfutcvd", "futcvd"),
    ("cgwhale1", "whale1"),
    ("cgwhale2", "whale2"),
    ("cgwhale3", "whale3"),
    ("cgwhale4", "whale4"),
    ("cgtaker", "taker"),
    ("cgfng", "fng"),
    ("cgliq", "liq"),
    ("cgls", "ls"),
];

/// The id a study has now, for one saved under an earlier name.
pub fn legacy_id(id: &str) -> Option<&'static str> {
    LEGACY_IDS.iter().find(|(old, _)| *old == id).map(|(_, new)| *new)
}

/// The place of a feed pane among `FEED_PANES`, by its name (`fd3`, or `cg3` as an earlier chart saved it).
pub fn feed_pane_index(name: &str) -> Option<usize> {
    let n: usize = name.strip_prefix("fd").or_else(|| name.strip_prefix("cg"))?.parse().ok()?;
    (n < FEED_PANES.len()).then_some(n)
}


#[derive(Clone, Debug, PartialEq)]
pub struct StudySpec {
    pub kind: StudyKind,
    pub params: Vec<f64>,
}

impl StudySpec {
    fn def(&self) -> &'static StudyDefinition {
        STUDIES.iter().find(|d| d.kind == self.kind).expect("every kind has a definition")
    }

    /// Its `i`th parameter, or the definition's default.
    fn number(&self, i: usize) -> f64 {
        self.params.get(i).copied().unwrap_or(self.def().params.get(i).map_or(0.0, |p| p.default))
    }

    fn param(&self, i: usize) -> usize {
        self.number(i) as usize
    }

    /// `ema:50` — the id AND the wire format: what localStorage holds and what a
    /// legend row is keyed by, so a study cannot be added twice under two names.
    /// The inputs VWAP gained after its first four are written only where set, so
    /// the ids charts already hold still name it (`studyId` in web/src/lib/study-schema).
    pub fn id(&self) -> String {
        let defaults = self.def().params;
        let mut n = self.params.len();
        let kept = match self.kind {
            StudyKind::Vwap | StudyKind::VisibleProfile => 4,
            StudyKind::BookHeat => 16,
            StudyKind::LiqHeat => 14,
            StudyKind::OptionsHeat => 13,
            _ => n,
        };
        while n > kept && defaults.get(n - 1).is_some_and(|d| d.default == self.params[n - 1]) {
            n -= 1;
        }
        std::iter::once(self.kind.as_str().to_string()).chain(self.params[..n].iter().map(|v| plain(*v))).collect::<Vec<_>>().join(":")
    }

    /// `EMA 50`, `Stoch RSI 14 14 3 3`.
    pub fn label(&self) -> String {
        let short = self.def().short;
        if self.kind == StudyKind::OpenInterest {
            let venues = self.params.first().map_or(OI_ALL_VENUES, |v| *v as u32);
            let measure = if self.param(1) == 1 { "USD" } else { "Coins" };
            let view = if self.param(2) == 1 { "Line" } else { "Candles" };
            let count = if venues == OI_ALL_VENUES { String::new() } else { format!(" · {} venues", venues.count_ones()) };
            return format!("{short} {measure} {view}{count}");
        }
        if self.kind == StudyKind::VolumeDelta {
            return if self.param(0) == 1 { "CVD".to_string() } else { short.to_string() };
        }
        if self.kind == StudyKind::Cvd {
            let mut label = short.to_string();
            if let Some(anchor) = self.param(0).min(5).checked_sub(1) {
                label += " ";
                label += VWAP_ANCHORS[anchor];
            }
            if self.param(2) > 0 {
                label += &format!(" · EMA {}", self.param(2));
            }
            return label;
        }
        if self.kind == StudyKind::VisibleProfile {
            let ticks = self.param(7);
            return if ticks == 0 { format!("{short} Auto") } else { format!("{short} {ticks}t") };
        }
        if self.kind == StudyKind::GarchBands {
            let mode = indicators::GarchMode::from_index(self.param(0)).short();
            return format!("{short} {mode} ±{}σ", plain(self.number(1)));
        }
        if self.kind == StudyKind::GarchVol {
            let mode = indicators::GarchMode::from_index(self.param(0)).short();
            return format!("{short} {mode} {}σ", plain(self.number(1)));
        }
        if self.kind.is_overlay_feed() {
            return short.to_string();
        }
        if self.kind == StudyKind::Vwap {
            let mut label = format!("{short} ");
            let timeframe = VWAP_TIMEFRAMES[self.param(8).min(12)].1;
            if !timeframe.is_empty() {
                label += timeframe;
                label += " ";
            }
            label += VWAP_ANCHORS[self.param(0).min(4)];
            for band in (1..4).map(|i| self.number(i)).filter(|b| *b > 0.0) {
                label += " ±";
                label += &plain(band);
                if self.param(6) == 1 {
                    label += "%";
                }
            }
            if self.param(4) == 8 {
                label += " · Volume";
            }
            return label;
        }
        if self.params.is_empty() || self.kind == StudyKind::VwapLevels {
            short.to_string()
        } else {
            format!("{short} {}", self.params.iter().map(|v| plain(*v)).collect::<Vec<_>>().join(" "))
        }
    }

    pub fn group(&self) -> Group {
        if self.kind == StudyKind::Vwap && self.param(4) == 8 { Group::Volume } else { self.def().group }
    }
}

/// Parse `ema:50,rsi:14`. Unknown kinds and out-of-range parameters are DROPPED
/// rather than failing the list: it comes from storage an older version may have
/// written, and a chart that refuses to load is worse than one missing a study.
pub fn parse_studies(raw: &str, max: usize) -> Vec<StudySpec> {
    let mut out: Vec<StudySpec> = Vec::new();
    for token in raw.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        let mut parts = token.split(':');
        let Some(def) = parts.next().and_then(definition) else { continue };
        let rest: Vec<&str> = parts.collect();
        let params: Option<Vec<f64>> = def
            .params
            .iter()
            .enumerate()
            .map(|(i, param)| {
                let value = match rest.get(i) {
                    None => param.default,
                    Some(s) if s.trim().is_empty() => 0.0,
                    Some(s) => crate::format::parse_number(s.trim())?,
                };
                // Hundredths at the finest, so a typed 0.3 does not come back 0.30000000000000004.
                (value.is_finite() && value >= param.min && value <= param.max).then(|| if param.step >= 1.0 { value.round() } else { (value * 100.0).round() / 100.0 })
            })
            .collect();
        let Some(params) = params else { continue };
        let spec = StudySpec { kind: def.kind, params };
        if out.iter().any(|s| s == &spec) {
            continue;
        }
        out.push(spec);
        if out.len() >= max {
            break;
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineType {
    Line,
    Histogram,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineStyle {
    Solid,
    /// Holds each value flat until the next — what an opening price does.
    Step,
    /// Starts again each time this anchor turns over, with no line across the turn;
    /// its values moved this many bars to the right (left where below 0).
    Anchored(usize, isize),
    /// Its last value alone: a short stub and its label, right of the newest bar.
    Tag,
    /// Not stroked: the series only carries values for the legend and the axis.
    None,
}

/// How a line is stroked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pattern {
    Solid,
    Dashed,
    Dotted,
}

#[derive(Clone, Debug)]
pub struct StudyLine {
    pub key: &'static str,
    pub label: String,
    pub kind: LineType,
    pub values: Series,
    pub style: LineStyle,
    pub pattern: Pattern,
    /// Fixed colour for lines told apart BY colour; otherwise the chart's palette.
    pub color: Option<&'static str>,
    pub width: f32,
    /// Whether its last value gets a badge on the axis.
    pub badge: bool,
    /// A colour of a script's own, `0xRRGGBBAA`, over `color`.
    pub rgba: Option<u32>,
    /// A colour a bar, where a script colours the line bar by bar; 0 leaves that bar out.
    pub bar_rgba: Option<Vec<u32>>,
    /// A dot a bar, with nothing between.
    pub dots: bool,
}

impl StudyLine {
    fn line(key: &'static str, label: impl Into<String>, values: Series) -> Self {
        Self { key, label: label.into(), kind: LineType::Line, values, style: LineStyle::Solid, pattern: Pattern::Solid, color: None, width: 1.0, badge: true, rgba: None, bar_rgba: None, dots: false }
    }

    fn inked(key: &'static str, label: &'static str, values: Series, color: &'static str) -> Self {
        Self { color: Some(color), ..Self::line(key, label, values) }
    }
}

/// What a study reads besides the closed candles.
#[derive(Clone, Copy, Debug, Default)]
pub struct StudyInputs<'a> {
    /// Summed open interest as `(time, [open, high, low, close])` candles of
    /// some step no longer than a bar, oldest first.
    pub open_interest: &'a [(i64, [f64; 4])],
    /// The forming bar's open time and last price: open interest runs to it.
    pub live: Option<(i64, f64)>,
    /// The daily bars the chart's own were folded from, oldest first. A bar
    /// longer than a day straddles the turn of a week, month or year, so its
    /// open is not the period's open; these say where the period really opened.
    /// Empty when the chart's bars are a day or shorter, where they already do.
    pub days: &'a [Candle],
    /// Hourly and daily bars back to the start of last month and last year, for VWAP levels.
    pub hourly: &'a [Candle],
    pub daily: &'a [Candle],
    /// CoinGlass series the page handed in, one per study kind.
    pub external: &'a [ExternalFeed],
}

/// A level that holds for a bounded stretch of time — last week's open is a fact
/// about last week, not a line carried to the right edge.
#[derive(Clone, Debug, PartialEq)]
pub struct StudySegment {
    pub from: i64,
    pub to: i64,
    pub price: f64,
    /// The line whose style it takes.
    pub key: &'static str,
    pub label: &'static str,
    pub color: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Bull,
    Bear,
    Neutral,
    /// A colour of its own.
    Ink(&'static str),
    /// A script's colour, `0xRRGGBBAA`.
    Rgba(u32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct StudyMarker {
    pub time: i64,
    pub above: bool,
    /// None draws a larger mark with nothing beside it.
    pub text: String,
    pub tone: Tone,
    /// The plot whose style it takes.
    pub plot: &'static str,
    /// A ring, not a disc.
    pub hollow: bool,
}

/// The shade between two lines, in another colour where they have crossed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StudyFill {
    pub upper: &'static str,
    pub lower: &'static str,
    pub key: &'static str,
    pub color: &'static str,
    pub crossed_key: &'static str,
    pub crossed_color: &'static str,
    /// A script's colour, `0xRRGGBBAA`, over both; 0 for none of its own.
    pub rgba: u32,
}

impl StudyFill {
    /// One colour, whichever line is on top: a channel's background.
    const fn between(upper: &'static str, lower: &'static str, key: &'static str, color: &'static str) -> Self {
        Self { upper, lower, key, color, crossed_key: key, crossed_color: color, rgba: 0 }
    }
}

/// What a Frost Script draws besides its lines: shapes it places and moves, the
/// background behind its bars, its candles' colours, and a table. Places are
/// bar indices of the chart's closed bars (past the newest is ahead of it),
/// colours `0xRRGGBBAA`, 0 none.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FormulaArt {
    /// Each a colour a bar.
    pub backgrounds: Vec<Vec<u32>>,
    /// A colour a bar; 0 leaves a candle as it is.
    pub bar_colors: Vec<u32>,
    pub lines: Vec<ArtLine>,
    pub labels: Vec<ArtLabel>,
    pub boxes: Vec<ArtBox>,
    /// Down (top, middle, bottom) and across (left, centre, right).
    pub table: Option<(u8, u8)>,
    pub cells: Vec<ArtCell>,
    /// `overlay(height, gap)`: drawn in the candle pane along its foot, this share of it tall, the candles kept the gap above.
    pub overlay: Option<(f32, f32)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArtLine {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
    pub color: u32,
    pub width: f32,
    /// 0 solid, 1 dashed, 2 dotted.
    pub style: u8,
    /// 1 on past its first point, 2 past its second, 3 both.
    pub extend: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArtLabel {
    pub x: f64,
    pub y: f64,
    pub text: String,
    pub color: u32,
    /// 0: whichever of dark and light reads on its box.
    pub text_color: u32,
    /// 0 above, 1 below, 2 left of, 3 right of, 4 on its point.
    pub place: u8,
    /// 0 tiny to 3 large.
    pub size: u8,
    /// Its text alone, no box.
    pub plain: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArtBox {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
    pub fill: u32,
    pub border: u32,
    pub width: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArtCell {
    pub col: u8,
    pub row: u8,
    pub text: String,
    pub color: u32,
    pub background: u32,
}

/// A stretch of time and the range price traded in it.
#[derive(Clone, Debug, PartialEq)]
pub struct StudyBox {
    pub from: i64,
    pub to: i64,
    pub top: f64,
    pub bottom: f64,
    pub key: &'static str,
    pub label: &'static str,
    pub color: &'static str,
}

#[derive(Clone, Debug)]
pub struct ComputedStudy {
    pub id: String,
    pub kind: StudyKind,
    pub label: String,
    pub group: Group,
    pub params: Vec<f64>,
    pub lines: Vec<StudyLine>,
    pub fills: Vec<StudyFill>,
    pub boxes: Vec<StudyBox>,
    pub segments: Vec<StudySegment>,
    pub markers: Vec<StudyMarker>,
    pub stats: Vec<(&'static str, String)>,
    /// Candles drawn in the study's pane, one per bar — the forming one included.
    pub candles: Vec<Option<[f64; 4]>>,
    /// A Frost Script's shapes, background, candle colours and table.
    pub art: Option<Box<FormulaArt>>,
}

pub fn compute_study(spec: &StudySpec, candles: &[Candle]) -> ComputedStudy {
    compute_study_with(spec, candles, &StudyInputs::default())
}

/// A study named and listed, with nothing worked out: what a hidden one holds
/// until it is shown, its bars unread.
pub fn idle_study(spec: &StudySpec) -> ComputedStudy {
    let def = spec.def();
    ComputedStudy { id: spec.id(), kind: def.kind, label: spec.label(), group: spec.group(), params: spec.params.clone(), lines: Vec::new(), fills: Vec::new(), boxes: Vec::new(), segments: Vec::new(), markers: Vec::new(), stats: Vec::new(), candles: Vec::new(), art: None }
}

pub fn compute_study_with(spec: &StudySpec, candles: &[Candle], inputs: &StudyInputs<'_>) -> ComputedStudy {
    let def = spec.def();
    let close: Series = candles.iter().map(|c| Some(c.close)).collect();
    let label = spec.label();
    let param = |i: usize| spec.param(i);
    let mut study = idle_study(spec);

    match def.kind {
        StudyKind::Ema => study.lines.push(StudyLine::line("ema", label, indicators::ema(&close, param(0)))),
        StudyKind::Sma => study.lines.push(StudyLine::line("sma", label, indicators::sma(&close, param(0)))),
        StudyKind::Bb => {
            let b = indicators::bollinger(&close, param(0), param(1) as f64);
            study.lines = vec![StudyLine::inked("upper", "Upper", b.upper, LINE_PALETTE[1]), StudyLine::inked("basis", "Basis", b.basis, LINE_PALETTE[0]), StudyLine::inked("lower", "Lower", b.lower, LINE_PALETTE[1])];
            study.fills = vec![StudyFill::between("upper", "lower", "fill", BAND_FILL)];
        }
        StudyKind::Keltner => {
            let (basis, atr, k) = (indicators::ema(&close, param(0)), indicators::atr(candles, param(2)), spec.number(1));
            study.lines = vec![StudyLine::inked("upper", "Upper", mixed(&basis, &atr, 1.0, k), LINE_PALETTE[1]), StudyLine::inked("basis", "Basis", basis.clone(), LINE_PALETTE[0]), StudyLine::inked("lower", "Lower", mixed(&basis, &atr, 1.0, -k), LINE_PALETTE[1])];
            study.fills = vec![StudyFill::between("upper", "lower", "fill", BAND_FILL)];
        }
        StudyKind::Ichimoku => (study.lines, study.fills) = ichimoku(candles, &close, [param(0), param(1), param(2)], param(3)),
        StudyKind::Sessions => (study.boxes, study.stats) = sessions(candles),
        StudyKind::Moon => study.markers = moon_marks(candles),
        StudyKind::VolumeDelta => (study.lines, study.stats) = volume_delta(candles, param(0) == 1),
        StudyKind::Cvd => (study.lines, study.candles, study.stats) = cvd(candles, spec),
        // The bars on screen are the chart's to know: it works the rows out as it
        // draws them, and these only carry the levels for the legend.
        StudyKind::VisibleProfile => {
            let level = |key, label, color| StudyLine { style: LineStyle::None, color: Some(color), badge: false, ..StudyLine::line(key, label, Vec::new()) };
            study.lines = vec![level("poc", "POC", "#e6f5d3"), level("vah", "VAH", "#7c847d"), level("val", "VAL", "#7c847d")];
        }
        StudyKind::Rsi => study.lines.push(StudyLine::line("rsi", label, indicators::rsi(&close, param(0)))),
        StudyKind::StochRsi => {
            let s = indicators::stoch_rsi(&close, param(0), param(1), param(2), param(3));
            study.lines = vec![StudyLine::line("k", "%K", s.k), StudyLine::line("d", "%D", s.d)];
        }
        StudyKind::Macd => {
            let m = indicators::macd(&close, param(0), param(1), param(2));
            // Histogram first so the lines are drawn over the bars.
            study.lines = vec![
                StudyLine { kind: LineType::Histogram, ..StudyLine::line("histogram", "Histogram", m.histogram) },
                StudyLine::inked("macd", "MACD", m.macd, LINE_PALETTE[0]),
                StudyLine::inked("signal", "Signal", m.signal, LINE_PALETTE[1]),
            ];
        }
        // Its marks are minutes the server measured, not anything the candles
        // hold: the chart draws them from what the page sent, and the study
        // being here is what says to draw them at all.
        StudyKind::Flow | StudyKind::Formula | StudyKind::LiqHeat | StudyKind::BookHeat | StudyKind::OptionsHeat | StudyKind::Gex | StudyKind::SessionTpo | StudyKind::BigTraders | StudyKind::VolumeBubbles => {}
        StudyKind::Funding | StudyKind::Liq | StudyKind::Taker | StudyKind::LongShort | StudyKind::FearGreed | StudyKind::Premium | StudyKind::FutSpot | StudyKind::FutCvd | StudyKind::SpotCvd
        | StudyKind::ObDepth | StudyKind::ObDepthDelta | StudyKind::ObDepthRatio
        | StudyKind::TakerQty | StudyKind::TakerCount
        | StudyKind::AggFutTaker | StudyKind::AggSpotTaker | StudyKind::AggFutVol | StudyKind::AggSpotVol
        | StudyKind::AggSpotDepth | StudyKind::AggSpotDepthDelta | StudyKind::AggSpotDepthRatio
        | StudyKind::AggFutDepth | StudyKind::AggFutDepthDelta | StudyKind::AggFutDepthRatio
        | StudyKind::Whale1 | StudyKind::Whale2 | StudyKind::Whale3 | StudyKind::Whale4
        | StudyKind::OiDelta | StudyKind::OiUm | StudyKind::OiCm | StudyKind::OiAgg | StudyKind::CmeBtcOi | StudyKind::CmeEthOi | StudyKind::OiMc
        | StudyKind::Pfr | StudyKind::AvgFr
        | StudyKind::LsAcc | StudyKind::LsTopPos | StudyKind::LsTopAcc | StudyKind::NetLong | StudyKind::NetShort
        | StudyKind::LiqCoin | StudyKind::LiqUm | StudyKind::LiqCm
        | StudyKind::IndexPrice | StudyKind::Basis | StudyKind::MarketCap | StudyKind::PremiumIdx | StudyKind::MarginRate | StudyKind::GrayscaleOi => {
            (study.lines, study.stats) = feed_series(def.kind, candles, inputs);
        }
        StudyKind::Atr => study.lines.push(StudyLine::line("atr", label, indicators::atr(candles, param(0)))),
        StudyKind::GarchBands => (study.lines, study.fills, study.markers, study.stats) = garch_bands_study(candles, spec),
        StudyKind::GarchVol => (study.lines, study.stats) = garch_vol_study(candles, spec),
        StudyKind::KeyLevels => (study.lines, study.segments) = key_levels(candles, inputs.days),
        StudyKind::Avwap => study.lines = anchored_vwap(candles),
        StudyKind::VwapLevels => (study.lines, study.stats) = vwap_levels(inputs, param(0), param(1) == 1, spec.number(2)),
        StudyKind::Vwap => (study.lines, study.fills, study.stats) = vwap(candles, spec),
        StudyKind::SwingMap => (study.lines, study.markers, study.stats) = swing_map(candles, param(0), param(1)),
        StudyKind::OpenInterest => {
            let usd = param(1) == 1;
            let (mut bars, closes) = open_interest_bars(candles, inputs);
            if usd {
                open_interest_usd(&mut bars, &closes);
            }
            let line = param(2) == 1;
            let pick = |k: usize| -> Series { bars.iter().map(|b| b.map(|b| b[k])).collect() };
            let hidden = |key: &'static str, label: &'static str, values: Series| StudyLine { style: LineStyle::None, badge: false, ..StudyLine::line(key, label, values) };
            // Drawn as candles, the closes are the fourth line and carry the colour the first would.
            let close = StudyLine { style: if line { LineStyle::Solid } else { LineStyle::None }, color: (!line).then_some(LINE_PALETTE[0]), width: 1.5, ..StudyLine::line("close", if usd { "OI $" } else { "OI" }, pick(3)) };
            study.lines = if line { vec![close] } else { vec![hidden("open", "O", pick(0)), hidden("high", "H", pick(1)), hidden("low", "L", pick(2)), close] };
            if !line {
                study.candles = bars;
            }
        }
    }
    study
}

/// The feed studies' up and down, the order book's emerald and burnt orange.
const FEED_UP: u32 = 0x00c805d9;
const FEED_DOWN: u32 = 0xfa5000d9;

/// A feed folded into the bars: each bar the samples that start inside it,
/// summed where `sum` (a flow), else the last of them, carried on where none
/// does (a level). Bars before the first sample have none.
pub fn fold_feed(candles: &[Candle], feed: Option<&ExternalFeed>, sum: bool) -> (Series, Series) {
    let n = candles.len();
    let Some(feed) = feed else { return (vec![None; n], vec![None; n]) };
    let len = feed.time.len().min(feed.primary.len());
    let second = |j: usize| feed.secondary.get(j).copied().unwrap_or(0.0);
    let step = bar_length(candles).unwrap_or(HOUR);
    let (mut a, mut b) = (Vec::with_capacity(n), Vec::with_capacity(n));
    let mut j = 0usize;
    let mut last: Option<(f64, f64)> = None;
    for (i, c) in candles.iter().enumerate() {
        let open = c.open_time;
        let end = candles.get(i + 1).map_or(open + step, |d| d.open_time);
        while j < len && feed.time[j] < open {
            last = Some((feed.primary[j], second(j)));
            j += 1;
        }
        let mut acc: Option<(f64, f64)> = None;
        while j < len && feed.time[j] < end {
            let v = (feed.primary[j], second(j));
            if v.0.is_finite() && v.1.is_finite() {
                acc = Some(match acc {
                    Some(p) if sum => (p.0 + v.0, p.1 + v.1),
                    _ => v,
                });
            }
            j += 1;
        }
        let got = if sum { acc } else { acc.or(last) };
        if acc.is_some() {
            last = acc;
        }
        a.push(got.map(|g| g.0));
        b.push(got.map(|g| g.1));
    }
    (a, b)
}

/// Up in the order book's green, down in its orange, bar by bar.
fn signed_colours(values: &Series) -> Vec<u32> {
    values.iter().map(|v| match v {
        Some(v) if *v >= 0.0 => FEED_UP,
        Some(_) => FEED_DOWN,
        None => 0,
    }).collect()
}

fn histogram(key: &'static str, label: &str, values: Series) -> StudyLine {
    let colours = signed_colours(&values);
    StudyLine { kind: LineType::Histogram, bar_rgba: Some(colours), ..StudyLine::line(key, label, values) }
}

/// A CoinGlass series, as Legend draws it: funding, liquidations, taker value
/// and premium as bars up and down, the ratios and CVDs as a line.
fn feed_series(kind: StudyKind, candles: &[Candle], inputs: &StudyInputs<'_>) -> (Vec<StudyLine>, Vec<(&'static str, String)>) {
    let feed = inputs.external.iter().find(|f| f.kind == kind);
    let sum = matches!(
        kind,
        StudyKind::Liq
            | StudyKind::Taker
            | StudyKind::TakerQty
            | StudyKind::TakerCount
            | StudyKind::AggFutTaker
            | StudyKind::AggSpotTaker
            | StudyKind::AggFutVol
            | StudyKind::AggSpotVol
    );
    let (primary, secondary) = fold_feed(candles, feed, sum);
    let mut stats = Vec::new();
    match feed {
        None => stats.push(("Needs", "data from the server's feed".to_string())),
        Some(f) if f.time.is_empty() => stats.push(("Needs", "the feed returned nothing".to_string())),
        Some(f) if !f.fallback.is_empty() => stats.push(("Fallback", f.fallback.clone())),
        Some(_) => {}
    }
    let lines = match kind {
        StudyKind::Funding | StudyKind::Pfr | StudyKind::AvgFr => vec![histogram("funding", "Funding %", primary)],
        StudyKind::Liq | StudyKind::LiqCoin | StudyKind::LiqUm | StudyKind::LiqCm => {
            let longs: Series = primary.iter().map(|v| v.map(|v| -v.abs())).collect();
            let shorts: Series = secondary.iter().map(|v| v.map(f64::abs)).collect();
            let total: f64 = longs.iter().chain(&shorts).flatten().map(|v| v.abs()).sum();
            if total > 0.0 {
                stats.push(("Total", crate::format::plain((total / 1e4).round() / 100.0) + "M"));
            }
            vec![histogram("shorts", "Shorts liquidated", shorts), histogram("longs", "Longs liquidated", longs)]
        }
        StudyKind::Taker => vec![histogram("net", "Taker buy - sell", primary)],
        StudyKind::Premium => vec![histogram("premium", "Premium", primary)],
        StudyKind::LongShort => vec![StudyLine { width: 1.5, ..StudyLine::line("ratio", "L/S Ratio", primary) }],
        StudyKind::FearGreed => vec![StudyLine { width: 1.5, ..StudyLine::line("index", "Fear & Greed", primary) }],
        StudyKind::FutSpot => vec![StudyLine { width: 1.5, ..StudyLine::line("ratio", "Futures/Spot", primary) }],
        StudyKind::FutCvd => vec![StudyLine { width: 1.5, ..StudyLine::line("cvd", "Futures CVD", primary) }],
        StudyKind::SpotCvd => vec![StudyLine { width: 1.5, ..StudyLine::line("cvd", "Spot CVD", primary) }],
        StudyKind::ObDepth | StudyKind::AggSpotDepth | StudyKind::AggFutDepth => vec![
            StudyLine { width: 1.5, ..StudyLine::inked("bid", "Bid", primary, "#00c805") },
            StudyLine { width: 1.5, ..StudyLine::inked("ask", "Ask", secondary, "#fa5000") },
        ],
        StudyKind::ObDepthDelta
        | StudyKind::TakerQty
        | StudyKind::TakerCount
        | StudyKind::AggFutTaker
        | StudyKind::AggSpotTaker
        | StudyKind::AggSpotDepthDelta
        | StudyKind::AggFutDepthDelta => vec![histogram("net", "Delta", primary)],
        StudyKind::AggFutVol | StudyKind::AggSpotVol => vec![histogram("total", "Volume", primary)],
        StudyKind::ObDepthRatio | StudyKind::AggSpotDepthRatio | StudyKind::AggFutDepthRatio => {
            vec![StudyLine { width: 1.5, ..StudyLine::line("ratio", "Ratio", primary) }]
        }
        StudyKind::Whale1 | StudyKind::Whale2 | StudyKind::Whale3 | StudyKind::Whale4 | StudyKind::OiDelta => {
            vec![histogram("whale", "Value", primary)]
        }
        StudyKind::OiUm | StudyKind::OiCm | StudyKind::OiAgg | StudyKind::CmeBtcOi | StudyKind::CmeEthOi
        | StudyKind::OiMc | StudyKind::LsAcc | StudyKind::LsTopPos | StudyKind::LsTopAcc
        | StudyKind::NetLong | StudyKind::NetShort | StudyKind::IndexPrice | StudyKind::Basis
        | StudyKind::MarketCap | StudyKind::PremiumIdx | StudyKind::MarginRate | StudyKind::GrayscaleOi => {
            vec![StudyLine { width: 1.5, ..StudyLine::line("val", "Value", primary) }]
        }
        _ => Vec::new(),
    };
    (lines, stats)
}
const BAND_FILL: &str = "#2196f31a";

/// How long a bar is: the shortest gap among the first few, so a weekend or a
/// listing gap at the start of the window is not taken for one.
fn bar_length(candles: &[Candle]) -> Option<i64> {
    candles.windows(2).take(32).map(|w| w[1].open_time - w[0].open_time).min()
}

/// `a` and `b` in these proportions, bar by bar.
fn mixed(a: &Series, b: &Series, of_a: f64, of_b: f64) -> Series {
    a.iter().zip(b).map(|(x, y)| Some(of_a * (*x)? + of_b * (*y)?)).collect()
}

/// The cloud as it is usually drawn: conversion and base lines at the bar, the
/// two leading spans ahead of it and price behind it by `shift` less one, so the
/// lines run past the last bar.
fn ichimoku(candles: &[Candle], close: &Series, lengths: [usize; 3], shift: usize) -> (Vec<StudyLine>, Vec<StudyFill>) {
    let n = candles.len();
    let highs: Series = candles.iter().map(|c| Some(c.high)).collect();
    let lows: Series = candles.iter().map(|c| Some(c.low)).collect();
    let mid = |len| mixed(&indicators::highest(&highs, len), &indicators::lowest(&lows, len), 0.5, 0.5);
    let (conversion, base, span_b) = (mid(lengths[0]), mid(lengths[1]), mid(lengths[2]));
    let span_a = mixed(&conversion, &base, 0.5, 0.5);
    let moved = shift - 1;
    let ahead = |v: &Series| -> Series {
        let mut out = vec![None; if n == 0 { 0 } else { moved }];
        out.extend_from_slice(v);
        out
    };
    let mut behind = vec![None; n];
    for i in moved..n {
        behind[i - moved] = close[i];
    }
    let unbadged = |line: StudyLine| StudyLine { badge: false, ..line };
    (
        vec![
            StudyLine::inked("conversion", "Conversion", conversion.clone(), LINE_PALETTE[0]),
            StudyLine::inked("base", "Base", base.clone(), LINE_PALETTE[1]),
            unbadged(StudyLine::inked("lagging", "Lagging", behind, LINE_PALETTE[2])),
            unbadged(StudyLine::inked("leadA", "Lead A", ahead(&span_a), LINE_PALETTE[3])),
            unbadged(StudyLine::inked("leadB", "Lead B", ahead(&span_b), LINE_PALETTE[4])),
        ],
        vec![StudyFill { upper: "leadA", lower: "leadB", key: "cloudUp", color: "#43a04733", crossed_key: "cloudDown", crossed_color: "#f4433633", rgba: 0 }],
    )
}

/// Asia, London and New York, each day's box from its first bar to its last,
/// from the high to the low traded in it. Hours as the TPO's sessions keep them,
/// London's and New York's following their summer time. A bar longer than an
/// hour cannot say which session it traded in.
fn sessions(candles: &[Candle]) -> (Vec<StudyBox>, Vec<(&'static str, String)>) {
    if bar_length(candles).unwrap_or(0) > HOUR {
        return (Vec::new(), vec![("Needs", "bars of an hour or less".to_string())]);
    }
    const NAMES: [(&str, &str, &str); 3] = [("asia", "Asia", "#e3cd2a"), ("london", "London", "#c8202e"), ("ny", "New York", "#2f5bd8")];
    let mut boxes: Vec<StudyBox> = Vec::new();
    let mut open: [Option<usize>; 3] = [None; 3];
    let mut hours: [(i64, i64); 3] = [(0, 0); 3];
    let mut today = None;
    for c in candles {
        let day = c.open_time.div_euclid(DAY) * DAY;
        if today != Some(day) {
            today = Some(day);
            hours = [(0, 8 * 60), london(day), new_york(day)];
            open = [None; 3];
        }
        let minute = (c.open_time - day) / MINUTE;
        for (s, &(start, end)) in hours.iter().enumerate() {
            if minute < start || minute >= end {
                continue;
            }
            match open[s] {
                Some(at) => {
                    let b = &mut boxes[at];
                    b.to = c.open_time;
                    b.top = b.top.max(c.high);
                    b.bottom = b.bottom.min(c.low);
                }
                None => {
                    let (key, label, color) = NAMES[s];
                    open[s] = Some(boxes.len());
                    boxes.push(StudyBox { from: c.open_time, to: c.open_time, top: c.high, bottom: c.low, key, label, color });
                }
            }
        }
    }
    (boxes, Vec::new())
}

/// A disc over the bar a full moon falls in, a ring under the bar a new one does.
fn moon_marks(candles: &[Candle]) -> Vec<StudyMarker> {
    let (Some(first), Some(last)) = (candles.first(), candles.last()) else { return Vec::new() };
    let bar = bar_length(candles).unwrap_or(DAY);
    indicators::moon::moon_phases(first.open_time, last.open_time + bar - 1)
        .into_iter()
        .map(|(at, full)| {
            let i = candles.partition_point(|c| c.open_time <= at) - 1;
            let (plot, ink) = if full { ("full", "#f5efc8") } else { ("new", "#9aa0a6") };
            StudyMarker { time: candles[i].open_time, above: full, text: String::new(), tone: Tone::Ink(ink), plot, hollow: !full }
        })
        .collect()
}

fn garch_config(spec: &StudySpec) -> indicators::GarchConfig {
    indicators::GarchConfig {
        mode: indicators::GarchMode::from_index(spec.param(0)),
        mult: spec.number(1),
        risk_usd: spec.number(2),
        alpha: spec.number(3),
        beta: spec.number(4),
        seasonality: spec.param(5) == 1,
    }
}

fn fmt_garch_price(v: f64) -> String {
    if v >= 1000.0 {
        fixed(v, 1)
    } else if v >= 10.0 {
        fixed(v, 2)
    } else if v >= 0.1 {
        fixed(v, 4)
    } else {
        fixed(v, 6)
    }
}

fn fmt_garch_usd(v: f64) -> String {
    if v >= 1_000_000.0 {
        format!("{}M", fixed(v / 1_000_000.0, 2))
    } else if v >= 10_000.0 {
        format!("{}k", fixed(v / 1_000.0, 1))
    } else if v >= 100.0 {
        fixed(v, 0)
    } else {
        fixed(v, 2)
    }
}

fn fmt_garch_units(v: f64) -> String {
    if v >= 100.0 {
        fixed(v, 1)
    } else if v >= 1.0 {
        fixed(v, 2)
    } else if v >= 0.01 {
        fixed(v, 4)
    } else {
        fixed(v, 6)
    }
}

fn garch_bands_study(candles: &[Candle], spec: &StudySpec) -> (Vec<StudyLine>, Vec<StudyFill>, Vec<StudyMarker>, Vec<(&'static str, String)>) {
    let cfg = garch_config(spec);
    let show_shocks = spec.param(6) == 1;
    let out = indicators::garch(candles, cfg);
    let lines = vec![
        StudyLine { width: 1.2, ..StudyLine::inked("upper", "Upper", out.upper, "#5b93ff") },
        StudyLine { pattern: Pattern::Dotted, badge: false, ..StudyLine::inked("basis", "Anchor", out.basis, "#64748b") },
        StudyLine { width: 1.2, ..StudyLine::inked("lower", "Lower", out.lower, "#5b93ff") },
    ];
    let fills = vec![StudyFill::between("upper", "lower", "fill", "#5b93ff1f")];
    let mut markers = Vec::new();
    if show_shocks {
        for i in 1..candles.len() {
            if out.shock[i] {
                let up = candles[i].close >= candles[i - 1].close;
                markers.push(StudyMarker {
                    time: candles[i].open_time,
                    above: up,
                    text: String::new(),
                    tone: Tone::Ink("#ff5a50"),
                    plot: "shock",
                    hollow: false,
                });
            }
        }
    }
    let mut stats = Vec::new();
    if out.sigma_next > 0.0 {
        stats.push(("Regime", format!("{} ({}×)", out.regime.as_str(), fixed(out.regime_ratio, 2))));
        stats.push(("σ", format!("{}%", fixed(out.sigma_next, 2))));
        stats.push(("Stop", format!("{}% (L {} · S {})", fixed(out.stop_pct, 2), fmt_garch_price(out.long_stop), fmt_garch_price(out.short_stop))));
        stats.push(("Size", format!("${} ({} u)", fmt_garch_usd(out.notional_usd), fmt_garch_units(out.units))));
    }
    (lines, fills, markers, stats)
}

fn garch_vol_study(candles: &[Candle], spec: &StudySpec) -> (Vec<StudyLine>, Vec<(&'static str, String)>) {
    let cfg = garch_config(spec);
    let out = indicators::garch(candles, cfg);
    let bar_rgba: Vec<u32> = out
        .shock
        .iter()
        .map(|&is_shock| if is_shock { 0xff5a_50cc } else { 0x6474_8b58 })
        .collect();
    let lines = vec![
        StudyLine {
            kind: LineType::Histogram,
            color: Some("#64748b"),
            badge: false,
            bar_rgba: Some(bar_rgba),
            ..StudyLine::line("ret", "|r| %", out.abs_return)
        },
        StudyLine {
            pattern: Pattern::Dashed,
            width: 1.2,
            ..StudyLine::inked("normal", "σ∞", out.normal, "#ffb400")
        },
        StudyLine {
            width: 1.8,
            ..StudyLine::inked("sigma", "σ", out.sigma, "#5b93ff")
        },
    ];
    let mut stats = Vec::new();
    if out.sigma_next > 0.0 {
        stats.push(("Regime", format!("{} ({}×)", out.regime.as_str(), fixed(out.regime_ratio, 2))));
        stats.push(("σ next", format!("{}%", fixed(out.sigma_next, 2))));
        stats.push(("σ∞", format!("{}%", fixed(out.sigma_long_run, 2))));
        if cfg.mode == indicators::GarchMode::Ewma {
            stats.push(("Model", "EWMA 0.94".to_string()));
        } else {
            stats.push(("α/β", format!("{}/{}", fixed(out.alpha, 2), fixed(out.beta, 2))));
        }
        if let Some(hl) = out.half_life {
            stats.push(("Half-life", format!("{}b", fixed(hl, 1))));
        }
        stats.push(("Stop", format!("{}%", fixed(out.stop_pct, 2))));
        stats.push(("Size", format!("${} ({} u)", fmt_garch_usd(out.notional_usd), fmt_garch_units(out.units))));
        if out.seasonality_applied {
            stats.push(("Session", "UTC norm".to_string()));
        }
    }
    (lines, stats)
}

/// A bar's delta where the exchange reports its market buyers, else none: delta
/// comes only from real buy and sell figures, never from the bar's shape.
fn real_delta(c: &Candle) -> Option<f64> {
    c.taker_buy.filter(|buy| buy.is_finite())?;
    Some(indicators::bar_delta(c.volume, c.taker_buy, c.high, c.low, c.close).0).filter(|delta| delta.is_finite())
}

/// How much of the window has its delta, as the legend says where not all of it does.
fn delta_coverage(known: usize, bars: usize) -> (&'static str, String) {
    ("\u{0394}", format!("{known}/{bars} bars"))
}

/// What market buyers took less what market sellers did, bar by bar or added up.
/// A bar with no taker buys reported has no value, and the legend says how many
/// have one. Added up, only those bars are summed: past a run of bars without
/// one the total goes on from the last it knew, with nothing made up for the gap.
fn volume_delta(candles: &[Candle], cumulative: bool) -> (Vec<StudyLine>, Vec<(&'static str, String)>) {
    let mut known = 0;
    let mut sum = 0.0;
    let values: Series = candles
        .iter()
        .map(|c| {
            let delta = real_delta(c)?;
            known += 1;
            sum += delta;
            (c.volume > 0.0).then_some(if cumulative { sum } else { delta })
        })
        .collect();
    let silent = !candles.is_empty() && candles.iter().all(|c| !(c.volume > 0.0));
    let stats = if silent {
        vec![("Volume", "none in this market".to_string())]
    } else if known < candles.len() {
        vec![delta_coverage(known, candles.len())]
    } else {
        Vec::new()
    };
    let line = if cumulative { StudyLine::line("cvd", "CVD", values) } else { StudyLine { kind: LineType::Histogram, ..StudyLine::line("histogram", "Delta", values) } };
    (vec![line], stats)
}

/// Cumulative volume delta as a candle a bar, `[open, high, low, close]`: from
/// the sum before the bar to the sum after it, started again from 0 as `anchor`
/// turns over (a place in VWAP_ANCHORS; never at None). A bar with no taker buys
/// reported has no candle, and the sum starts from 0 again at the next bar that
/// has them, as what was taken in between is not known. Also how many bars have
/// their delta.
pub fn cvd_bars(candles: &[Candle], anchor: Option<usize>) -> (Vec<Option<[f64; 4]>>, usize) {
    let (mut sum, mut turn, mut broken, mut known) = (0.0f64, None, false, 0);
    let bars = candles
        .iter()
        .map(|c| {
            if let Some(a) = anchor {
                let now = anchor_period(c.open_time, a);
                if turn.is_some_and(|t| t != now) {
                    sum = 0.0;
                }
                turn = Some(now);
            }
            let Some(delta) = real_delta(c) else {
                broken = true;
                return None;
            };
            if broken {
                (sum, broken) = (0.0, false);
            }
            known += 1;
            let open = sum;
            sum += delta;
            Some([open, open.max(sum), open.min(sum), sum])
        })
        .collect();
    (bars, known)
}


/// Cumulative volume delta, as a line or as candles of each bar's move, with an
/// EMA of it where asked. Bars with no taker buys hold nothing ([`cvd_bars`]),
/// the average starts again after them, and the legend says how many have them.
fn cvd(candles: &[Candle], spec: &StudySpec) -> (Vec<StudyLine>, Vec<Option<[f64; 4]>>, Vec<(&'static str, String)>) {
    let anchor = spec.param(0).min(5).checked_sub(1);
    let (as_candles, smooth) = (spec.param(1) == 1, spec.param(2));
    let silent = !candles.is_empty() && candles.iter().all(|c| !(c.volume > 0.0));
    let (mut bars, known) = cvd_bars(candles, anchor);
    if silent {
        bars.fill(None);
    }
    let pick = |k: usize| -> Series { bars.iter().map(|b| b.map(|b| b[k])).collect() };
    let close = pick(3);
    let stats = if silent {
        vec![("Volume", "none in this market".to_string())]
    } else if known == candles.len() {
        vec![("Delta", "taker buys".to_string())]
    } else {
        vec![delta_coverage(known, candles.len())]
    };
    let mut lines = if as_candles {
        let hidden = |key: &'static str, label: &'static str, values: Series| StudyLine { style: LineStyle::None, badge: false, ..StudyLine::line(key, label, values) };
        vec![hidden("open", "O", pick(0)), hidden("high", "H", pick(1)), hidden("low", "L", pick(2)), StudyLine { style: LineStyle::None, color: Some(LINE_PALETTE[0]), ..StudyLine::line("cvd", "CVD", close.clone()) }]
    } else {
        vec![StudyLine { width: 1.5, ..StudyLine::line("cvd", "CVD", close.clone()) }]
    };
    if smooth > 0 {
        lines.push(StudyLine { color: Some(LINE_PALETTE[1]), ..StudyLine::line("ema", format!("EMA {smooth}"), indicators::ema(&close, smooth)) });
    }
    (lines, if as_candles { bars } else { Vec::new() }, stats)
}

/// Fold open interest steps into the chart's bars, the forming one last: each
/// bar is the candle of the steps that start inside it. A bar no step starts in
/// holds the last close flat; bars before the first step have none. In dollars
/// each figure is multiplied by the bar's close.
fn open_interest_bars(candles: &[Candle], inputs: &StudyInputs<'_>) -> (Vec<Option<[f64; 4]>>, Vec<f64>) {
    let steps = inputs.open_interest;
    let mut bars: Vec<(i64, f64)> = candles.iter().map(|c| (c.open_time, c.close)).collect();
    if let Some(live) = inputs.live.filter(|l| bars.last().is_none_or(|b| l.0 > b.0)) {
        bars.push(live);
    }
    let mut out = Vec::with_capacity(bars.len());
    let mut j = 0usize;
    let mut last: Option<f64> = None;
    for (i, &(open, _)) in bars.iter().enumerate() {
        let end = bars.get(i + 1).map_or(i64::MAX, |b| b.0);
        // Steps before this bar carry their close in, without drawing.
        while j < steps.len() && steps[j].0 < open {
            last = Some(steps[j].1[3]);
            j += 1;
        }
        let mut bar: Option<[f64; 4]> = None;
        while j < steps.len() && steps[j].0 < end {
            let s = steps[j].1;
            bar = Some(match bar {
                None => s,
                Some(b) => [b[0], b[1].max(s[1]), b[2].min(s[2]), s[3]],
            });
            j += 1;
        }
        let bar = bar.or_else(|| last.map(|c| [c, c, c, c]));
        if let Some(b) = bar {
            last = Some(b[3]);
        }
        out.push(bar);
    }
    (out, bars.iter().map(|b| b.1).collect())
}

/// The forming bar's open interest worked out again on its own, the bars before
/// it as they were: within one bar a tick moves only that bar's figure — in
/// dollars, by its price. False where the study is not of these bars and this
/// forming one, and is to be worked out whole.
pub fn open_interest_live(spec: &StudySpec, study: &mut ComputedStudy, candles: &[Candle], inputs: &StudyInputs<'_>) -> bool {
    let Some((open, close)) = inputs.live.filter(|l| candles.last().is_none_or(|c| l.0 > c.open_time)) else { return false };
    let n = candles.len() + 1;
    if spec.kind != StudyKind::OpenInterest || study.lines.is_empty() || study.lines.iter().any(|l| l.values.len() != n) || !(study.candles.is_empty() || study.candles.len() == n) {
        return false;
    }
    // The steps that start inside it, else the last close before it, held flat.
    let steps = inputs.open_interest;
    let first = steps.partition_point(|s| s.0 < open);
    let bar = steps[first..].iter().map(|s| s.1).reduce(|b, s| [b[0], b[1].max(s[1]), b[2].min(s[2]), s[3]]).or_else(|| first.checked_sub(1).map(|i| [steps[i].1[3]; 4]));
    let bar = bar.map(|b| if spec.param(1) == 1 { b.map(|v| v * close) } else { b });
    for line in &mut study.lines {
        let k = ["open", "high", "low", "close"].iter().position(|key| *key == line.key).unwrap_or(3);
        line.values[n - 1] = bar.map(|b| b[k]);
    }
    if let Some(last) = study.candles.last_mut() {
        *last = bar;
    }
    true
}

/// The dollar value of the open interest, bar by bar.
fn open_interest_usd(bars: &mut [Option<[f64; 4]>], closes: &[f64]) {
    for (bar, close) in bars.iter_mut().zip(closes) {
        if let Some(b) = bar {
            for v in b.iter_mut() {
                *v *= close;
            }
        }
    }
}

const WEEKLY: &str = "#fffcbc";
const MONTHLY: &str = "#08d48c";
const YEARLY: &str = "#ff9800";
const MONDAY: &str = "#cfcfcf";

/// `2d 4h`, `6h`, `3d` — to the hour.
pub fn format_duration(ms: f64) -> String {
    let total_hours = (ms / HOUR as f64).floor() as i64;
    let (days, hours) = (total_hours.div_euclid(24), total_hours.rem_euclid(24));
    match (days > 0, hours > 0) {
        (true, true) => format!("{days}d {hours}h"),
        (true, false) => format!("{days}d"),
        _ => format!("{hours}h"),
    }
}

/// Weekly / monthly / yearly opens and Monday's range ("Boyen_Clean Historical
/// Key Levels"). The FIRST period in view is partial — its real open is before
/// the data — so a run only starts once a boundary turns over inside the data.
///
/// Levels are read from `days` when the page has them, because a bar longer
/// than a day opens before the week, month or year it belongs to: the week of
/// 29 December opens in the old year, and its open is not the year's open.
fn key_levels(candles: &[Candle], days: &[Candle]) -> (Vec<StudyLine>, Vec<StudySegment>) {
    #[derive(Clone, Copy)]
    struct Run {
        price: f64,
        from: i64,
        to: i64,
    }
    #[derive(Clone, Copy)]
    struct Monday {
        high: f64,
        low: f64,
        week: i64,
        from: i64,
        to: i64,
    }

    let source = if days.is_empty() { candles } else { days };
    let (mut weeks, mut months, mut years) = (Vec::<Run>::new(), Vec::<Run>::new(), Vec::<Run>::new());
    let mut mondays = Vec::<Monday>::new();
    let (mut week, mut month, mut year): (Option<i64>, Option<i64>, Option<i64>) = (None, None, None);

    for c in source {
        let (w, m, y) = (week_index(c.open_time), month_index(c.open_time), year_of(c.open_time));
        let start = Run { price: c.open, from: c.open_time, to: c.open_time };
        for (runs, turned) in [(&mut weeks, week.is_some_and(|p| p != w)), (&mut months, month.is_some_and(|p| p != m)), (&mut years, year.is_some_and(|p| p != y))] {
            if turned {
                runs.push(start);
            }
            if let Some(run) = runs.last_mut() {
                run.to = c.open_time;
            }
        }
        (week, month, year) = (Some(w), Some(m), Some(y));

        if weekday(c.open_time) == 1 && mondays.last().is_none_or(|mon| mon.week != w) {
            mondays.push(Monday { high: c.high, low: c.low, week: w, from: c.open_time, to: c.open_time });
        }
        if let Some(mon) = mondays.last_mut().filter(|mon| mon.week == w) {
            if weekday(c.open_time) == 1 {
                mon.high = mon.high.max(c.high);
                mon.low = mon.low.min(c.low);
            }
            mon.to = c.open_time;
        }
    }

    let mut segments = Vec::new();
    for (runs, key, label, color) in [(&weeks, "wo", "WO", WEEKLY), (&months, "mo", "MO", MONTHLY), (&years, "yo", "YO", YEARLY)] {
        segments.extend(runs.iter().map(|r| StudySegment { from: r.from, to: r.to, price: r.price, key, label, color }));
    }
    // Only the current week's Monday is still a reference.
    let last_week = source.last().map(|c| week_index(c.open_time));
    if let Some(mon) = mondays.last().filter(|mon| last_week == Some(mon.week)) {
        segments.push(StudySegment { from: mon.from, to: mon.to, price: mon.high, key: "monH", label: "Mon H", color: MONDAY });
        segments.push(StudySegment { from: mon.from, to: mon.to, price: mon.low, key: "monL", label: "Mon L", color: MONDAY });
    }

    // What each of the chart's own bars reads: the level in force as it closed,
    // so a bar that straddles the turn already carries the new one.
    let n = candles.len();
    let (mut wo, mut mo, mut yo, mut mon_high, mut mon_low) = (vec![None; n], vec![None; n], vec![None; n], vec![None; n], vec![None; n]);
    let (mut wi, mut mi, mut yi, mut di) = (0, 0, 0, 0);
    let walk = |runs: &[Run], at: &mut usize, t: i64| -> Option<f64> {
        while *at + 1 < runs.len() && runs[*at + 1].from <= t {
            *at += 1;
        }
        runs.get(*at).filter(|r| r.from <= t).map(|r| r.price)
    };
    for (i, c) in candles.iter().enumerate() {
        let end = candles.get(i + 1).map_or(i64::MAX, |next| next.open_time - 1);
        wo[i] = walk(&weeks, &mut wi, end);
        mo[i] = walk(&months, &mut mi, end);
        yo[i] = walk(&years, &mut yi, end);
        while di + 1 < mondays.len() && mondays[di + 1].from <= end {
            di += 1;
        }
        // A bar reads Monday's range only while it is in Monday's own week.
        if let Some(mon) = mondays.get(di).filter(|mon| mon.from <= end && mon.week == week_index(c.open_time)) {
            (mon_high[i], mon_low[i]) = (Some(mon.high), Some(mon.low));
        }
    }

    let hidden = |key: &'static str, label: &'static str, values: Series, color: &'static str| StudyLine { style: LineStyle::None, color: Some(color), ..StudyLine::line(key, label, values) };
    (
        vec![hidden("wo", "WO", wo, WEEKLY), hidden("mo", "MO", mo, MONTHLY), hidden("yo", "YO", yo, YEARLY), hidden("monH", "Mon H", mon_high, MONDAY), hidden("monL", "Mon L", mon_low, MONDAY)],
        segments,
    )
}

/// Which session, week, month, year or quarter a time falls in.
pub fn anchor_period(t: i64, anchor: usize) -> i64 {
    match anchor {
        0 => t.div_euclid(DAY),
        1 => week_index(t),
        2 => month_index(t),
        3 => year_of(t),
        _ => month_index(t).div_euclid(3),
    }
}

/// What a VWAP's `source` averages of a bar, from `[open, high, low, close, volume]`:
/// (H+L+C)/3 first, as the usual VWAP, then the open, high, low and close,
/// (H+L)/2, (O+H+L+C)/4, (H+L+C+C)/4, and the volume itself.
fn source_price(source: usize, [o, h, l, c, v]: [f64; 5]) -> f64 {
    match source {
        8 => v,
        1 => o,
        2 => h,
        3 => l,
        4 => c,
        5 => (h + l) / 2.0,
        6 => (o + h + l + c) / 4.0,
        7 => (h + l + c + c) / 4.0,
        _ => (h + l + c) / 3.0,
    }
}

/// VWAP of hlc3 since `anchor` last turned over, and the volume-weighted
/// deviation of price around it. A period with no volume has neither: never the
/// last price.
fn anchored(candles: &[Candle], anchor: usize) -> (Series, Series) {
    anchored_on(candles, anchor, 0, 0, false)
}

/// The same of `source`, worked out on bars `unit` long folded from these (each
/// bar its own at 0). One of those still forming counts as it stands at each
/// bar in it; `wait` keeps to the figures of the last one closed instead, and
/// to none in a period until its first has.
fn anchored_on(candles: &[Candle], anchor: usize, source: usize, unit: i64, wait: bool) -> (Series, Series) {
    let bucket = |t: i64| match unit {
        0 => t,
        u if u == 7 * DAY => week_index(t),
        u => t.div_euclid(u),
    };
    let bar = bar_length(candles).unwrap_or(0);
    let (mut turn, mut at) = (None, None);
    let (mut volume, mut sum, mut squares) = (0.0f64, 0.0f64, 0.0f64);
    // The longer bar forming: open, high, low, close and volume.
    let mut part = [0.0f64; 5];
    let mut closed = (None, None);
    let mut out = (Vec::with_capacity(candles.len()), Vec::with_capacity(candles.len()));
    for (i, c) in candles.iter().enumerate() {
        let now = anchor_period(c.open_time, anchor);
        if turn != Some(now) {
            turn = Some(now);
            (volume, sum, squares, at, closed) = (0.0, 0.0, 0.0, None, (None, None));
        }
        let b = bucket(c.open_time);
        if at == Some(b) {
            part = [part[0], part[1].max(c.high), part[2].min(c.low), c.close, part[4] + c.volume];
        } else {
            if at.is_some() {
                let x = source_price(source, part);
                volume += part[4];
                sum += x * part[4];
                squares += x * x * part[4];
            }
            at = Some(b);
            part = [c.open, c.high, c.low, c.close, c.volume];
        }
        let x = source_price(source, part);
        let v = volume + part[4];
        let figures = if v > 0.0 {
            let vwap = (sum + x * part[4]) / v;
            (Some(vwap), Some(((squares + x * x * part[4]) / v - vwap * vwap).max(0.0).sqrt()))
        } else {
            (None, None)
        };
        if bucket(candles.get(i + 1).map_or(c.open_time + bar, |n| n.open_time)) != b {
            closed = figures;
        }
        let (m, d) = if wait { closed } else { figures };
        out.0.push(m);
        out.1.push(d);
    }
    out
}

/// Moved `by` bars: to the right, past the newest bar, where above 0; to the left where below.
fn moved(values: Series, by: isize) -> Series {
    let (n, len) = (by.unsigned_abs(), values.len());
    if by >= 0 {
        let mut out = vec![None; if len == 0 { 0 } else { n }];
        out.extend(values);
        out
    } else {
        let mut out: Series = values.into_iter().skip(n).collect();
        out.resize(len, None);
        out
    }
}

/// VWAP since the session, week, month and year opened ("Boyen_Multiple Anchor
/// VWAP"). The session line is empty unless bars are intraday — measured from
/// the data, so it stays right for folded timeframes no label covers.
fn anchored_vwap(candles: &[Candle]) -> Vec<StudyLine> {
    let intraday = bar_length(candles).is_some_and(|bar| bar < DAY);
    let colored = |key, label, anchor, color, width| StudyLine { color: Some(color), width, ..StudyLine::line(key, label, anchored(candles, anchor).0) };
    let mut session = colored("session", "Session", 0, "#2962ff", 1.0);
    if !intraday {
        session.values.fill(None);
    }
    vec![session, colored("weekly", "Weekly", 1, "#ffa726", 2.0), colored("monthly", "Monthly", 2, "#e040fb", 2.0), colored("yearly", "Yearly", 3, "#e8e8e8", 2.0)]
}

/// The standard VWAP: dotted, with bands at standard deviations of price around
/// it (or at percents of it), shaded, the first of them read as the value area
/// (about two thirds of the volume). Each period's last VWAP, VAH and VAL are
/// carried into the next and labelled at the right. Sessions are UTC days, as
/// the exchanges' daily bars are.
///
/// It draws nothing where it could not be right, and says why: an anchor no longer
/// than a bar starts again on every bar, a market with no volume has no VWAP, and
/// a period whose start the chart does not hold is an average of its later bars.
/// Nor where asked not to, on daily bars and longer.
fn vwap(candles: &[Candle], spec: &StudySpec) -> (Vec<StudyLine>, Vec<StudyFill>, Vec<(&'static str, String)>) {
    let anchor = spec.param(0).min(4);
    let bands = [spec.number(1), spec.number(2), spec.number(3)];
    let (shift, percent) = (spec.number(5) as isize, spec.param(6) == 1);
    let bar = bar_length(candles).unwrap_or(0);
    // A timeframe no longer than the chart's bar is the chart's own.
    let unit = Some(VWAP_TIMEFRAMES[spec.param(8).min(12)].0).filter(|u| *u > bar).unwrap_or(0);
    let fits = bar.max(unit) < [DAY, 7 * DAY, 28 * DAY, 365 * DAY, 89 * DAY][anchor];
    let hidden = spec.param(7) == 1 && bar >= DAY;
    let (mut mid, deviation) = anchored_on(candles, anchor, spec.param(4), unit, spec.param(9) == 1);
    if !fits || hidden {
        mid.fill(None);
    } else if let Some(first) = candles.first().filter(|c| anchor_period(c.open_time - bar, anchor) == anchor_period(c.open_time, anchor)) {
        let partial = anchor_period(first.open_time, anchor);
        let held = candles.iter().take_while(|c| anchor_period(c.open_time, anchor) == partial).count();
        mid[..held].fill(None);
    }
    let stats = if hidden {
        Vec::new()
    } else if !fits {
        vec![("Anchor", "needs shorter bars".to_string())]
    } else if !candles.is_empty() && mid.iter().all(Option::is_none) {
        if candles.iter().any(|c| c.volume > 0.0) {
            vec![("Needs", "bars back to its start: scroll left".to_string())]
        } else {
            vec![("Volume", "none in this market".to_string())]
        }
    } else {
        Vec::new()
    };

    // A band `k` out: deviations, or percents of the VWAP.
    let band = |m: f64, d: f64, k: f64| if percent { m * (1.0 + k / 100.0) } else { m + k * d };
    let style = LineStyle::Anchored(anchor, shift);
    let mut lines = vec![StudyLine { style, pattern: Pattern::Dotted, color: Some("#2962ff"), width: 1.5, ..StudyLine::line("vwap", "VWAP", moved(mid.clone(), shift)) }];
    let mut fills = Vec::new();
    let edges = [("upper1", "lower1", "fill1", "#6b7fb8", "#2962ff12"), ("upper2", "lower2", "fill2", "#5a6da3", "#2962ff0c"), ("upper3", "lower3", "fill3", "#4a5c8f", "#2962ff08")];
    for (multiple, (upper, lower, fill, color, shade)) in bands.into_iter().zip(edges) {
        if multiple > 0.0 {
            for (key, k) in [(upper, multiple), (lower, -multiple)] {
                let values = mid.iter().zip(&deviation).map(|(m, d)| Some(band((*m)?, (*d)?, k))).collect();
                lines.push(StudyLine { style, color: Some(color), badge: false, ..StudyLine::line(key, key, moved(values, shift)) });
            }
            fills.push(StudyFill::between(upper, lower, fill, shade));
        }
    }

    // What each bar's period opened under: the last figures of the one before it.
    let mut before: Option<(f64, f64)> = None;
    let mut held = Vec::with_capacity(candles.len());
    for i in 0..candles.len() {
        if i > 0 && anchor_period(candles[i - 1].open_time, anchor) != anchor_period(candles[i].open_time, anchor) {
            before = mid[i - 1].zip(deviation[i - 1]);
        }
        held.push(before);
    }
    let [high, middle, low] = VWAP_PREVIOUS[anchor];
    let tag = |key, label, k: f64, color| StudyLine { style: LineStyle::Tag, color: Some(color), badge: false, ..StudyLine::line(key, label, held.iter().map(|h| h.map(|(m, d)| band(m, d, k))).collect()) };
    if bands[0] > 0.0 {
        lines.push(tag("prevVah", high, bands[0], "#6b7fb8"));
    }
    lines.push(tag("prevVwap", middle, 0.0, "#5b8cff"));
    if bands[0] > 0.0 {
        lines.push(tag("prevVal", low, -bands[0], "#6b7fb8"));
    }
    (lines, fills, stats)
}

/// Each period's labels, high to low, then the previous period's: `pmVAH` is last month's.
const LEVELS: [(usize, &str, [[&str; 3]; 2]); 5] = [
    (0, "#9aa0a6", [["dVAH", "dVWAP", "dVAL"], ["pdVAH", "pdVWAP", "pdVAL"]]),
    (1, "#d8d29a", [["wVAH", "wVWAP", "wVAL"], ["pwVAH", "pwVWAP", "pwVAL"]]),
    (2, "#5fc79d", [["mVAH", "mVWAP", "mVAL"], ["pmVAH", "pmVWAP", "pmVAL"]]),
    (4, "#b98be0", [["qVAH", "qVWAP", "qVAL"], ["pqVAH", "pqVWAP", "pqVAL"]]),
    (3, "#e0a050", [["yVAH", "yVWAP", "yVAL"], ["pyVAH", "pyVWAP", "pyVAL"]]),
];

/// The VWAP and value area of the day, week, month, quarter and year, and of
/// the one before each, as labels at the right edge and nothing else. Worked
/// out from hourly bars for the day, week and month and from daily bars for the
/// quarter and year, not from the chart's own, so a minute chart has its year's
/// too. A period whose start the bars do not reach has no level.
fn vwap_levels(inputs: &StudyInputs<'_>, periods: usize, previous: bool, band: f64) -> (Vec<StudyLine>, Vec<(&'static str, String)>) {
    let mut lines = Vec::new();
    for (bit, (anchor, color, names)) in LEVELS.into_iter().enumerate() {
        let bars = if anchor >= 3 { inputs.daily } else { inputs.hourly };
        let (Some(first), Some(last)) = (bars.first(), bars.last()) else { continue };
        if periods & (1 << bit) == 0 {
            continue;
        }
        let (mid, deviation) = anchored(bars, anchor);
        let period = |i: usize| anchor_period(bars[i].open_time, anchor);
        // The bars' first period began before them unless a bar ahead of the first would fall in another.
        let partial = anchor_period(first.open_time - bar_length(bars).unwrap_or(0), anchor) == period(0);
        let now = anchor_period(last.open_time, anchor);
        let before = (0..bars.len()).rev().find(|&i| period(i) != now);
        for (at, names) in [(Some(bars.len() - 1), names[0]), (before.filter(|_| previous), names[1])] {
            let Some(i) = at.filter(|&i| !(partial && period(i) == period(0))) else { continue };
            let (Some(m), Some(d)) = (mid[i], deviation[i]) else { continue };
            for (name, k) in names.into_iter().zip([band, 0.0, -band]) {
                lines.push(StudyLine { style: LineStyle::Tag, color: Some(color), badge: false, ..StudyLine::line(name, name, vec![Some(m + k * d)]) });
            }
        }
    }
    let silent = !inputs.hourly.is_empty() && inputs.hourly.iter().chain(inputs.daily).all(|c| c.volume <= 0.0);
    (lines, if silent { vec![("Volume", "none in this market".to_string())] } else { Vec::new() })
}

/// Zigzag of CONFIRMED pivots tagged HH/HL/LH/LL ("Boyen_Range Swing Structure
/// Map"). The original's live, unconfirmed preview is not ported: a tentative
/// swing is a repaint, so the last leg ends `right` bars back.
fn swing_map(candles: &[Candle], left: usize, right: usize) -> (Vec<StudyLine>, Vec<StudyMarker>, Vec<(&'static str, String)>) {
    #[derive(Clone, Copy)]
    struct Point {
        index: usize,
        price: f64,
        high: bool,
        time: i64,
    }
    let n = candles.len();
    let highs: Series = candles.iter().map(|c| Some(c.high)).collect();
    let lows: Series = candles.iter().map(|c| Some(c.low)).collect();
    let mut pivots: Vec<Point> = indicators::pivot_highs(&highs, left, right)
        .into_iter()
        .map(|p| Point { index: p.index, price: p.value, high: true, time: candles[p.index].open_time })
        .chain(indicators::pivot_lows(&lows, left, right).into_iter().map(|p| Point { index: p.index, price: p.value, high: false, time: candles[p.index].open_time }))
        .collect();
    // A bar can be both: its high first.
    crate::sort::heap_sort_by(&mut pivots, |a, b| (a.index, !a.high) < (b.index, !b.high));

    // Two of the same type in a row are one swing seen twice: keep the extreme.
    let mut points: Vec<Point> = Vec::new();
    for p in pivots {
        match points.last_mut() {
            Some(last) if last.high == p.high => {
                if if p.high { p.price > last.price } else { p.price < last.price } {
                    *last = p;
                }
            }
            _ => points.push(p),
        }
    }

    let mut zigzag = vec![None; n];
    let mut markers = Vec::new();
    let (mut up_pct, mut up_dur, mut dn_pct, mut dn_dur) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (i, p) in points.iter().enumerate() {
        zigzag[p.index] = Some(p.price);
        let mut text = points[..i]
            .iter()
            .rev()
            .find(|prev| prev.high == p.high)
            .map_or(if p.high { "H" } else { "L" }, |prev| match (p.high, p.price > prev.price) {
                (true, true) => "HH",
                (true, false) => "LH",
                (false, true) => "HL",
                (false, false) => "LL",
            })
            .to_string();
        if i > 0 {
            let prev = points[i - 1];
            let pct = (p.price - prev.price) / prev.price * 100.0;
            let dur = (p.time - prev.time) as f64;
            text += &format!(" {}{}% {}", if pct >= 0.0 { "+" } else { "" }, fixed(pct, 2), format_duration(dur));
            if p.high {
                up_pct.push(pct);
                up_dur.push(dur);
            } else {
                dn_pct.push(pct);
                dn_dur.push(dur);
            }
            let span = p.index - prev.index;
            for k in 1..span {
                zigzag[prev.index + k] = Some(prev.price + (p.price - prev.price) * k as f64 / span as f64);
            }
        }
        markers.push(StudyMarker { time: p.time, above: p.high, text, tone: if p.high { Tone::Bear } else { Tone::Bull }, plot: "labels", hollow: false });
    }

    let avg = |xs: &[f64]| (!xs.is_empty()).then(|| xs.iter().sum::<f64>() / xs.len() as f64);
    let na = || "n/a".to_string();
    let stats = vec![
        ("Swings", points.len().to_string()),
        ("Avg rise", avg(&up_pct).map_or_else(na, |v| format!("+{}%", fixed(v, 2)))),
        ("Avg rise time", avg(&up_dur).map_or_else(na, format_duration)),
        ("Avg drop", avg(&dn_pct).map_or_else(na, |v| fixed(v, 2) + "%")),
        ("Avg drop time", avg(&dn_dur).map_or_else(na, format_duration)),
    ];
    let line = StudyLine { width: 2.0, ..StudyLine::line("zigzag", "Swings", zigzag) };
    (vec![line], markers, stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::parse_iso;

    fn ids(raw: &str) -> Vec<String> {
        parse_studies(raw, 12).iter().map(StudySpec::id).collect()
    }

    fn series(start: &str, count: usize, step: i64, shape: impl Fn(usize) -> (Option<f64>, Option<f64>, Option<f64>, Option<f64>, Option<f64>)) -> Vec<Candle> {
        let t0 = parse_iso(start).unwrap();
        (0..count)
            .map(|i| {
                let base = 100.0 + i as f64;
                let (o, h, l, c, v) = shape(i);
                Candle { open_time: t0 + i as i64 * step, open: o.unwrap_or(base), high: h.unwrap_or(base + 1.0), low: l.unwrap_or(base - 1.0), close: c.unwrap_or(base), volume: v.unwrap_or(1.0), quote_volume: None, taker_buy: None }
            })
            .collect()
    }

    #[test]
    fn open_interest_folds_steps_into_bars_and_the_forming_one() {
        let hour = 3_600_000;
        let candles = series("2026-09-01", 3, hour, |i| (None, None, None, Some(100.0 * (i + 1) as f64), None));
        let t0 = candles[0].open_time;
        let m = 15 * 60_000;
        // Four 15-minute steps in the first hour, none in the second, one in the third, one in the forming fourth.
        let steps = vec![
            (t0 - m, [9.0, 9.0, 9.0, 9.0]),
            (t0, [10.0, 12.0, 10.0, 11.0]),
            (t0 + m, [11.0, 15.0, 11.0, 14.0]),
            (t0 + 2 * m, [14.0, 14.0, 8.0, 9.0]),
            (t0 + 3 * m, [9.0, 10.0, 9.0, 10.0]),
            (t0 + 2 * hour, [20.0, 21.0, 19.0, 20.0]),
            (t0 + 3 * hour, [30.0, 30.0, 30.0, 30.0]),
        ];
        let inputs = StudyInputs { open_interest: &steps, live: Some((t0 + 3 * hour, 400.0)), ..StudyInputs::default() };
        let study = compute_study_with(&parse_studies("oi", 12)[0], &candles, &inputs);
        assert_eq!(study.candles, vec![Some([10.0, 15.0, 8.0, 10.0]), Some([10.0; 4]), Some([20.0, 21.0, 19.0, 20.0]), Some([30.0; 4])]);
        assert_eq!(line(&study, "close"), &vec![Some(10.0), Some(10.0), Some(20.0), Some(30.0)]);
        assert!(study.label.starts_with("Aggregated OI Coins Candles"));

        // In dollars each bar is multiplied by its close; as a line there are no candles.
        let usd = compute_study_with(&parse_studies("oi:3:1:1", 12)[0], &candles, &inputs);
        assert!(usd.candles.is_empty());
        assert_eq!(line(&usd, "close"), &vec![Some(1000.0), Some(2000.0), Some(6000.0), Some(12_000.0)]);
        assert!(usd.label.contains("USD Line · 2 venues"));
    }

    #[test]
    fn a_tick_in_the_forming_bar_moves_its_open_interest_as_the_whole_would() {
        let hour = 3_600_000;
        let candles = series("2026-09-01", 3, hour, |i| (None, None, None, Some(100.0 * (i + 1) as f64), None));
        let t0 = candles[0].open_time;
        let forming = t0 + 3 * hour;
        let steps = vec![(t0, [10.0, 12.0, 10.0, 11.0]), (t0 + 2 * hour, [20.0, 21.0, 19.0, 20.0]), (forming, [30.0, 33.0, 29.0, 31.0]), (forming + 900_000, [31.0, 35.0, 31.0, 34.0])];
        let quiet = vec![(t0, [10.0, 12.0, 10.0, 11.0]), (t0 + 2 * hour, [20.0, 21.0, 19.0, 20.0])];
        for raw in ["oi", "oi:255:1:0", "oi:255:1:1", "oi:255:0:1"] {
            let spec = &parse_studies(raw, 12)[0];
            for steps in [&steps, &quiet] {
                let before = StudyInputs { open_interest: steps, live: Some((forming, 400.0)), ..StudyInputs::default() };
                let after = StudyInputs { open_interest: steps, live: Some((forming, 415.5)), ..StudyInputs::default() };
                let mut study = compute_study_with(spec, &candles, &before);
                assert!(open_interest_live(spec, &mut study, &candles, &after), "{raw}: the forming bar alone");
                let whole = compute_study_with(spec, &candles, &after);
                assert_eq!(study.candles, whole.candles, "{raw}");
                for (a, b) in study.lines.iter().zip(&whole.lines) {
                    assert_eq!(a.values, b.values, "{raw} {}", a.key);
                }
            }
        }
        // A forming bar not yet in the study: worked out whole.
        let spec = &parse_studies("oi", 12)[0];
        let mut closed = compute_study_with(spec, &candles, &StudyInputs { open_interest: &steps, ..StudyInputs::default() });
        assert!(!open_interest_live(spec, &mut closed, &candles, &StudyInputs { open_interest: &steps, live: Some((forming, 400.0)), ..StudyInputs::default() }));
        assert!(idle_study(spec).lines.is_empty(), "a hidden study holds nothing");
    }

    fn line<'a>(study: &'a ComputedStudy, key: &str) -> &'a Series {
        &study.lines.iter().find(|l| l.key == key).unwrap_or_else(|| panic!("missing line {key}")).values
    }

    #[test]
    fn parsing_is_forgiving_and_exact() {
        assert_eq!(ids("ema:50,notathing:3,rsi:14"), ["ema:50", "rsi:14"]);
        assert_eq!(ids("macd"), ["macd:12:26:9"]);
        assert_eq!(ids("ema:1,ema:50"), ["ema:50"]);
        assert_eq!(ids("rsi:14,rsi:14").len(), 1);
        assert_eq!(parse_studies("stochrsi", 12)[0].label(), "Stoch RSI 14 14 3 3");
        assert_eq!(parse_studies("keylevels", 12)[0].label(), "Key Levels");
    }

    #[test]
    fn a_study_is_index_aligned_and_macd_draws_histogram_first() {
        let candles = series("2026-08-01", 40, DAY, |_| (None, None, None, None, None));
        let out = compute_study(&parse_studies("ema:10", 12)[0], &candles);
        assert_eq!((out.id.as_str(), out.group), ("ema:10", Group::Price));
        assert_eq!(out.lines[0].values.len(), 40);
        assert_eq!(out.lines[0].values[0], None);
        assert!(out.lines[0].values[39].is_some());

        let candles = series("2026-08-01", 61, DAY, |i| (None, None, None, Some(100.0 + (i as f64).sin() * 5.0), None));
        let out = compute_study(&parse_studies("macd", 12)[0], &candles);
        assert_eq!(out.lines.iter().map(|l| l.key).collect::<Vec<_>>(), ["histogram", "macd", "signal"]);
        assert_eq!(out.lines[0].kind, LineType::Histogram);
    }

    #[test]
    fn key_levels_skip_the_partial_first_period() {
        let candles = series("2026-08-03", 21, DAY, |_| (None, None, None, None, None));
        let study = compute_study(&parse_studies("keylevels", 12)[0], &candles);
        let wo = line(&study, "wo");
        assert!(wo[..7].iter().all(Option::is_none));
        assert_eq!(wo[7], Some(candles[7].open));
        assert!(wo[7..14].iter().all(|v| *v == Some(candles[7].open)));
        assert_ne!(wo[14], wo[13]);

        let weekly: Vec<_> = study.segments.iter().filter(|s| s.label == "WO").collect();
        assert!(weekly.len() >= 2);
        for w in weekly.windows(2) {
            assert!(w[1].from > w[0].to - 1);
        }
        assert!(weekly.iter().all(|s| s.to > s.from && s.to - s.from <= 7 * DAY));
        assert!(study.lines.iter().all(|l| l.style == LineStyle::None));
        let mondays: Vec<_> = study.segments.iter().filter(|s| s.label.starts_with("Mon")).collect();
        assert_eq!(mondays.len(), 2);
        assert_eq!(mondays[0].to, candles[20].open_time);

        let spiky = series("2026-08-03", 14, DAY, |i| if i == 1 { (None, Some(9999.0), Some(1.0), None, None) } else { (None, None, None, None, None) });
        let s = compute_study(&parse_studies("keylevels", 12)[0], &spiky);
        let mon_h = line(&s, "monH");
        assert_eq!((mon_h[0], mon_h[1], mon_h[7]), (Some(spiky[0].high), Some(spiky[0].high), Some(spiky[7].high)));
    }

    #[test]
    fn weekly_bars_take_their_levels_from_the_daily_bars_under_them() {
        // Weeks open on Monday, so the week holding 1 January opens in the old
        // year: on a weekly chart the year's open is inside the first bar.
        let days = series("2025-12-29", 14, DAY, |i| (Some(1000.0 + i as f64), None, None, None, None));
        let weeks = series("2025-12-29", 2, 7 * DAY, |i| (Some(days[i * 7].open), None, None, None, None));
        let spec = &parse_studies("keylevels", 12)[0];

        let plain = compute_study_with(spec, &weeks, &StudyInputs::default());
        assert_eq!(line(&plain, "yo")[1], Some(weeks[1].open), "without dailies the year opens a week late, at 5 January");

        let study = compute_study_with(spec, &weeks, &StudyInputs { days: &days, ..StudyInputs::default() });
        let new_year = days[3].open; // 1 January
        assert_eq!(line(&study, "yo")[..], [Some(new_year), Some(new_year)], "both bars trade under the new year's open");
        let yo: Vec<_> = study.segments.iter().filter(|s| s.label == "YO").collect();
        assert_eq!(yo.len(), 1);
        assert_eq!((yo[0].from, yo[0].price), (days[3].open_time, new_year), "the level starts where the year did");

        // Monday's range is one day of the week, not the whole of it.
        let mon: Vec<_> = study.segments.iter().filter(|s| s.label == "Mon H").collect();
        assert_eq!(mon.len(), 1);
        assert_eq!(mon[0].price, days[7].high, "the current week's Monday");
        assert_eq!(line(&study, "monH")[0], Some(days[0].high), "the bar before reads its own week's Monday");
    }

    #[test]
    fn anchored_vwap_weights_and_resets() {
        let flat = series("2026-08-03", 10, DAY, |_| (None, Some(100.0), Some(100.0), Some(100.0), None));
        assert_eq!(line(&compute_study(&parse_studies("avwap", 12)[0], &flat), "weekly")[5], Some(100.0));

        let t0 = parse_iso("2026-08-03").unwrap();
        let heavy = vec![
            Candle { open_time: t0, open: 100.0, high: 100.0, low: 100.0, close: 100.0, volume: 1.0, quote_volume: None, taker_buy: None },
            Candle { open_time: t0 + DAY, open: 200.0, high: 200.0, low: 200.0, close: 200.0, volume: 99.0, quote_volume: None, taker_buy: None },
        ];
        assert!(line(&compute_study(&parse_studies("avwap", 12)[0], &heavy), "weekly")[1].unwrap() > 198.0);

        let daily = compute_study(&parse_studies("avwap", 12)[0], &series("2026-08-03", 10, DAY, |_| (None, None, None, None, None)));
        assert!(line(&daily, "session").iter().all(Option::is_none));
        let hourly = compute_study(&parse_studies("avwap", 12)[0], &series("2026-08-03", 10, HOUR, |_| (None, None, None, None, None)));
        assert!(line(&hourly, "session").iter().any(Option::is_some));

        let two_weeks = series("2026-08-03", 14, DAY, |i| {
            let p = if i < 7 { 100.0 } else { 200.0 };
            (None, Some(p), Some(p), Some(p), None)
        });
        let study = compute_study(&parse_studies("avwap", 12)[0], &two_weeks);
        assert_eq!(line(&study, "weekly")[7], Some(200.0));
        assert!(line(&study, "monthly")[7].unwrap() < 200.0);
    }

    /// `(high, low, close, volume)` bars, an hour apart from a UTC midnight.
    fn hourly(start: &str, bars: &[(f64, f64, f64, f64)]) -> Vec<Candle> {
        let t0 = parse_iso(start).unwrap();
        bars.iter().enumerate().map(|(i, &(high, low, close, volume))| Candle { open_time: t0 + i as i64 * HOUR, open: close, high, low, close, volume, quote_volume: None, taker_buy: None }).collect()
    }

    #[test]
    fn vwap_weights_by_volume_with_bands_at_its_weighted_deviation() {
        let candles = hourly("2026-08-03", &[(100.0, 100.0, 100.0, 1.0), (200.0, 200.0, 200.0, 3.0)]);
        let study = compute_study(&parse_studies("vwap:0:1:2:0", 12)[0], &candles);
        assert_eq!(study.id, "vwap:0:1:2:0");
        assert_eq!(study.label, "VWAP Session ±1 ±2");
        assert_eq!(study.lines.iter().map(|l| l.key).collect::<Vec<_>>(), ["vwap", "upper1", "lower1", "upper2", "lower2", "prevVah", "prevVwap", "prevVal"], "a band of 0 is left out");
        assert!(study.lines.iter().filter(|l| l.key != "vwap").all(|l| !l.badge), "only the VWAP itself gets a badge");
        assert_eq!(study.lines[0].pattern, Pattern::Dotted);
        assert_eq!(line(&study, "vwap"), &vec![Some(100.0), Some(175.0)]);
        // One lot 75 under the mean and three lots 25 over it: (75² + 3 × 25²) / 4.
        let deviation = 1875.0f64.sqrt();
        assert_eq!(line(&study, "upper1"), &vec![Some(100.0), Some(175.0 + deviation)]);
        assert_eq!(line(&study, "lower2"), &vec![Some(100.0), Some(175.0 - 2.0 * deviation)]);
        // A shade for each band in use.
        assert_eq!(study.fills.iter().map(|f| (f.upper, f.lower, f.key)).collect::<Vec<_>>(), [("upper1", "lower1", "fill1"), ("upper2", "lower2", "fill2")]);
    }

    fn at_midnight(day: &str, prices: &[f64]) -> Vec<Candle> {
        let t0 = parse_iso(day).unwrap();
        prices.iter().enumerate().map(|(i, &p)| Candle { open_time: t0 + i as i64 * 12 * HOUR, open: p, high: p, low: p, close: p, volume: 1.0, quote_volume: None, taker_buy: None }).collect()
    }

    #[test]
    fn vwap_starts_again_when_its_anchor_turns_over() {
        // Two 12-hour bars a day, a Monday first.
        let candles = at_midnight("2026-08-03", &[100.0, 200.0, 300.0, 500.0]);
        let session = compute_study(&parse_studies("vwap", 12)[0], &candles);
        assert_eq!(session.id, "vwap:0:1:0:0", "the one band on by default");
        assert_eq!(line(&session, "vwap"), &vec![Some(100.0), Some(150.0), Some(300.0), Some(400.0)]);
        assert!(matches!(session.lines[0].style, LineStyle::Anchored(0, 0)));
        let week = compute_study(&parse_studies("vwap:1:1:0:0", 12)[0], &candles);
        assert_eq!(week.label, "VWAP Week ±1");
        assert_eq!(line(&week, "vwap"), &vec![Some(100.0), Some(150.0), Some(200.0), Some(275.0)], "the same week throughout");
    }

    #[test]
    fn vwap_inputs_past_its_bands_are_written_only_where_set() {
        assert_eq!(parse_studies("vwap:0:1:0:0", 12)[0].id(), "vwap:0:1:0:0", "a chart's id from before stays as it was");
        assert_eq!(parse_studies("vwap:0:1:0:0:0:0:0:0:0:1", 12)[0].id(), "vwap:0:1:0:0");
        let spec = &parse_studies("vwap:1:1:2:0:4:-3:1:0:6", 12)[0];
        assert_eq!(spec.id(), "vwap:1:1:2:0:4:-3:1:0:6");
        assert_eq!(spec.label(), "VWAP 1h Week ±1% ±2%");
    }

    #[test]
    fn vwap_reads_its_source_and_bands_in_percent() {
        // Hourly bars with a high 10 over the close and a low 10 under it.
        let mut candles = hourly("2026-08-03", &[(110.0, 90.0, 100.0, 1.0), (210.0, 190.0, 200.0, 1.0)]);
        candles[1].open = 150.0;
        let high = compute_study(&parse_studies("vwap:0:1:0:0:2", 12)[0], &candles);
        assert_eq!(line(&high, "vwap"), &vec![Some(110.0), Some(160.0)]);
        let ohlc = compute_study(&parse_studies("vwap:0:1:0:0:6", 12)[0], &candles);
        assert_eq!(line(&ohlc, "vwap"), &vec![Some(100.0), Some(143.75)], "(150 + 210 + 190 + 200) / 4 is 187.5");
        let percent = compute_study(&parse_studies("vwap:0:2:0:0:4:0:1", 12)[0], &candles);
        let near = |got: &Series, want: [f64; 2]| got.iter().zip(want).all(|(g, w)| (g.unwrap() - w).abs() < 1e-9);
        assert!(near(line(&percent, "upper1"), [102.0, 153.0]), "2% over the VWAP of the closes");
        assert!(near(line(&percent, "lower1"), [98.0, 147.0]));
        // Volume averaged by itself: (1 × 1 + 1 × 1) / 2, in a pane of its own, as it is no price.
        let volume = compute_study(&parse_studies("vwap:0:1:0:0:8", 12)[0], &candles);
        assert_eq!(line(&volume, "vwap"), &vec![Some(1.0), Some(1.0)]);
        assert_eq!((volume.group, volume.label.as_str()), (Group::Volume, "VWAP Session ±1 · Volume"));
        let heavy = hourly("2026-08-03", &[(110.0, 90.0, 100.0, 1.0), (210.0, 190.0, 200.0, 3.0)]);
        assert_eq!(line(&compute_study(&parse_studies("vwap:0:1:0:0:8", 12)[0], &heavy), "vwap"), &vec![Some(1.0), Some(2.5)], "(1 × 1 + 3 × 3) / 4");
        assert_eq!(high.group, Group::Price);
    }

    #[test]
    fn vwap_moves_by_its_offset_and_hides_on_daily_bars_when_asked() {
        let candles = at_midnight("2026-08-03", &[100.0, 200.0, 300.0, 500.0]);
        let right = compute_study(&parse_studies("vwap:0:1:0:0:0:2", 12)[0], &candles);
        assert_eq!(line(&right, "vwap"), &vec![None, None, Some(100.0), Some(150.0), Some(300.0), Some(400.0)], "two bars on, past the newest");
        assert!(matches!(right.lines[0].style, LineStyle::Anchored(0, 2)));
        let left = compute_study(&parse_studies("vwap:1:1:0:0:0:-1", 12)[0], &candles);
        assert_eq!(line(&left, "vwap"), &vec![Some(150.0), Some(200.0), Some(275.0), None]);
        let daily: Vec<Candle> = (0..4).map(|i| Candle { open_time: parse_iso("2026-08-03").unwrap() + i * DAY, ..candles[0].clone() }).collect();
        let shown = compute_study(&parse_studies("vwap:1", 12)[0], &daily);
        assert!(line(&shown, "vwap").iter().all(Option::is_some));
        let hidden = compute_study(&parse_studies("vwap:1:1:0:0:0:0:0:1", 12)[0], &daily);
        assert!(hidden.lines.iter().all(|l| l.values.iter().all(Option::is_none)) && hidden.stats.is_empty());
        assert_eq!(line(&compute_study(&parse_studies("vwap:0:1:0:0:0:0:0:1", 12)[0], &candles), "vwap")[0], Some(100.0), "shorter bars are drawn");
    }

    #[test]
    fn vwap_on_a_longer_timeframe_counts_its_bars_as_they_close_or_as_they_stand() {
        // Four hourly bars from midnight, closing at 100, 200, 300 and 400, worked out on 2-hour bars.
        let candles = hourly("2026-08-03", &[(100.0, 100.0, 100.0, 1.0), (200.0, 200.0, 200.0, 1.0), (300.0, 300.0, 300.0, 1.0), (400.0, 400.0, 400.0, 1.0)]);
        // Each 2-hour bar is a high of the later, a low of the earlier and the later's close: (200 + 100 + 200) / 3 = 166.67 on two lots.
        let standing = compute_study(&parse_studies("vwap:0:1:0:0:0:0:0:0:7:0", 12)[0], &candles);
        let v = line(&standing, "vwap");
        assert_eq!(v[0], Some(100.0), "the first 2-hour bar as it stands after one hour");
        assert!((v[1].unwrap() - 500.0 / 3.0).abs() < 1e-9);
        // Then 166.67 on two lots and (400 + 300 + 400) / 3 = 366.67 on two.
        assert!((v[3].unwrap() - 800.0 / 3.0).abs() < 1e-9);
        let waiting = compute_study(&parse_studies("vwap:0:1:0:0:0:0:0:0:7", 12)[0], &candles);
        let w = line(&waiting, "vwap");
        assert_eq!(w[0], None, "nothing until the first 2-hour bar closes");
        assert_eq!((w[1], w[2]), (v[1], v[1]), "held through the next one forming");
        assert_eq!(w[3], v[3]);
        // A timeframe no longer than the chart's bar is the chart's own.
        let own = compute_study(&parse_studies("vwap:0:1:0:0:0:0:0:0:1", 12)[0], &candles);
        assert_eq!(line(&own, "vwap"), line(&compute_study(&parse_studies("vwap", 12)[0], &candles), "vwap"));
    }

    #[test]
    fn vwap_levels_label_each_period_and_the_one_before_from_their_own_bars() {
        // Hourly bars from the first of September to the middle of October: September at 100, October at 200.
        let flat = |i: usize, september: usize| {
            let price = if i < september { 100.0 } else { 200.0 };
            (Some(price), Some(price), Some(price), Some(price), None)
        };
        let hourly = series("2026-09-01", 44 * 24, HOUR, |i| flat(i, 30 * 24));
        // Daily bars from the start of 2025 to the same day: 2025 at 100, 2026 at 200.
        let daily = series("2025-01-01", 365 + 286, DAY, |i| flat(i, 365));
        let inputs = StudyInputs { hourly: &hourly, daily: &daily, ..StudyInputs::default() };
        let spec = &parse_studies("vwaplevels", 12)[0];
        assert_eq!((spec.id(), spec.label()), ("vwaplevels:30:1:1".to_string(), "VWAP Levels".to_string()));
        let study = compute_study_with(spec, &[], &inputs);
        let level = |key: &str| study.lines.iter().find(|l| l.key == key).map(|l| l.values[0].unwrap());
        assert_eq!((level("mVWAP"), level("pmVWAP"), level("wVWAP"), level("pwVWAP")), (Some(200.0), Some(100.0), Some(200.0), Some(200.0)));
        assert_eq!((level("yVWAP"), level("pyVWAP"), level("qVWAP"), level("pqVWAP")), (Some(200.0), Some(100.0), Some(200.0), Some(200.0)));
        assert_eq!(level("dVWAP"), None, "the day is off unless asked for");
        assert!(study.lines.iter().all(|l| l.style == LineStyle::Tag && l.label == l.key));

        // Bars from the middle of September hold no whole September: no last month, this one still.
        let late = &hourly[14 * 24..];
        let study = compute_study_with(&parse_studies("vwaplevels:4:1:1", 12)[0], &[], &StudyInputs { hourly: late, ..StudyInputs::default() });
        assert_eq!(study.lines.iter().map(|l| l.key).collect::<Vec<_>>(), ["mVAH", "mVWAP", "mVAL"]);

        // The value area is a band of standard deviations: bars of equal volume taking turns at 100 and 200.
        let swing = series("2026-10-12", 48, HOUR, |i| {
            let price = if i % 2 == 0 { 100.0 } else { 200.0 };
            (Some(price), Some(price), Some(price), Some(price), None)
        });
        let study = compute_study_with(&parse_studies("vwaplevels:1:0:2", 12)[0], &[], &StudyInputs { hourly: &swing, ..StudyInputs::default() });
        let level = |key: &str| study.lines.iter().find(|l| l.key == key).and_then(|l| l.values[0]);
        assert_eq!((level("dVAH"), level("dVWAP"), level("dVAL"), level("pdVWAP")), (Some(250.0), Some(150.0), Some(50.0), None));

        let silent = series("2026-10-12", 48, HOUR, |_| (None, None, None, None, Some(0.0)));
        let study = compute_study_with(spec, &[], &StudyInputs { hourly: &silent, ..StudyInputs::default() });
        assert!(study.lines.is_empty() && study.stats == [("Volume", "none in this market".to_string())]);
    }

    #[test]
    fn each_period_opens_under_the_last_figures_of_the_one_before() {
        let candles = at_midnight("2026-08-03", &[100.0, 200.0, 300.0, 500.0, 700.0]);
        let study = compute_study(&parse_studies("vwap", 12)[0], &candles);
        let prev = line(&study, "prevVwap");
        assert_eq!(prev[..2], [None, None], "the first period has none before it");
        assert_eq!(prev[2..4], [Some(150.0), Some(150.0)], "Monday's last VWAP, through Tuesday");
        assert_eq!(prev[4], Some(400.0), "Tuesday's, on Wednesday");
        // Monday's two bars of 100 and 200: 50 either side.
        assert_eq!(line(&study, "prevVah")[2], Some(200.0));
        assert_eq!(line(&study, "prevVal")[2], Some(100.0));
        let tags: Vec<_> = study.lines.iter().filter(|l| l.style == LineStyle::Tag).map(|l| l.label.as_str()).collect();
        assert_eq!(tags, ["pDVAH", "pDVWAP", "pDVAL"]);
        let month = compute_study(&parse_studies("vwap:2:1:0:0", 12)[0], &[]);
        assert_eq!(month.lines.iter().filter(|l| l.style == LineStyle::Tag).map(|l| l.label.as_str()).collect::<Vec<_>>(), ["pMVAH", "pMVWAP", "pMVAL"]);
        // No value area, no value area levels.
        let bare = compute_study(&parse_studies("vwap:0:0:0:0", 12)[0], &candles);
        assert_eq!(bare.lines.iter().map(|l| l.key).collect::<Vec<_>>(), ["vwap", "prevVwap"]);
        assert!(bare.fills.is_empty());
    }

    #[test]
    fn a_quarter_turns_with_the_calendar() {
        let t0 = parse_iso("2026-09-30").unwrap();
        let candles: Vec<Candle> = (0..4).map(|i| Candle { open_time: t0 + i * DAY, open: 100.0, high: 100.0, low: 100.0, close: 100.0 + i as f64, volume: 1.0, quote_volume: None, taker_buy: None }).collect();
        let study = compute_study(&parse_studies("vwap:4:1:0:0", 12)[0], &candles);
        assert_eq!(study.label, "VWAP Quarter ±1");
        assert_eq!(line(&study, "vwap")[0], None, "September's quarter began before these bars");
        assert!(line(&study, "vwap")[1].is_some(), "October begins one");
        assert_eq!(anchor_period(parse_iso("2026-10-01").unwrap(), 4), anchor_period(parse_iso("2026-12-31").unwrap(), 4));
        assert_ne!(anchor_period(parse_iso("2026-09-30").unwrap(), 4), anchor_period(parse_iso("2026-10-01").unwrap(), 4));
    }

    #[test]
    fn a_period_whose_start_the_chart_does_not_hold_is_left_out() {
        // From Tuesday: this week's average would be of its later bars alone.
        let candles = at_midnight("2026-08-04", &[100.0, 200.0, 300.0, 500.0]);
        let week = compute_study(&parse_studies("vwap:1:1:0:0", 12)[0], &candles);
        assert!(line(&week, "vwap").iter().all(Option::is_none));
        assert_eq!(week.stats[0].0, "Needs", "and says to scroll back");
        // From noon: that day is left out, the next is whole.
        let t0 = parse_iso("2026-08-03").unwrap() + 12 * HOUR;
        let noon: Vec<Candle> = (0..3).map(|i| Candle { open_time: t0 + i * 12 * HOUR, open: 100.0, high: 100.0, low: 100.0, close: 100.0, volume: 1.0, quote_volume: None, taker_buy: None }).collect();
        let day = compute_study(&parse_studies("vwap", 12)[0], &noon);
        assert_eq!(line(&day, "vwap"), &vec![None, Some(100.0), Some(100.0)]);
        assert_eq!(line(&day, "prevVwap"), &vec![None, None, None], "nothing to carry from a day left out");
    }

    #[test]
    fn a_gap_at_the_start_is_not_taken_for_the_bars_length() {
        let mut bars = series("2026-08-03", 30, HOUR, |_| (None, None, None, None, None));
        bars[0].open_time -= 3 * DAY;
        let vwap = compute_study(&parse_studies("vwap", 12)[0], &bars);
        assert!(line(&vwap, "vwap").iter().any(Option::is_some) && vwap.stats.is_empty());
        assert!(!compute_study(&parse_studies("sessions", 12)[0], &bars).boxes.is_empty());
    }

    #[test]
    fn vwap_says_why_it_draws_nothing() {
        let days = series("2026-08-03", 5, DAY, |_| (None, None, None, None, None));
        let study = compute_study(&parse_studies("vwap", 12)[0], &days);
        assert!(line(&study, "vwap").iter().all(Option::is_none), "a session is no longer than a daily bar");
        assert_eq!(study.stats[0].0, "Anchor");
        let weekly = compute_study(&parse_studies("vwap:1:1:0:0", 12)[0], &days);
        assert!(line(&weekly, "vwap").iter().all(Option::is_some) && weekly.stats.is_empty(), "a week folds daily bars");

        let silent = series("2026-08-03", 5, HOUR, |_| (None, None, None, None, Some(0.0)));
        let study = compute_study(&parse_studies("vwap", 12)[0], &silent);
        assert!(line(&study, "vwap").iter().all(Option::is_none), "never the last price");
        assert_eq!(study.stats[0].0, "Volume");
        assert!(compute_study(&parse_studies("vwap", 12)[0], &[]).stats.is_empty(), "no bars yet is not a complaint");
    }

    #[test]
    fn keltner_is_an_ema_with_bands_at_multiples_of_atr() {
        let candles = series("2026-08-01", 60, DAY, |i| (None, Some(101.0 + i as f64), Some(99.0 + i as f64), Some(100.0 + i as f64), None));
        let study = compute_study(&parse_studies("keltner:20:2.5:10", 12)[0], &candles);
        assert_eq!(study.id, "keltner:20:2.5:10");
        assert_eq!(study.label, "KC 20 2.5 10");
        let close: Series = candles.iter().map(|c| Some(c.close)).collect();
        let (basis, atr) = (indicators::ema(&close, 20), indicators::atr(&candles, 10));
        assert_eq!(line(&study, "basis")[59], basis[59]);
        assert_eq!(line(&study, "upper")[59], Some(basis[59].unwrap() + 2.5 * atr[59].unwrap()));
        assert_eq!(line(&study, "lower")[59], Some(basis[59].unwrap() - 2.5 * atr[59].unwrap()));
        assert_eq!((study.fills[0].upper, study.fills[0].lower, study.fills[0].key), ("upper", "lower", "fill"));
        assert_eq!(parse_studies("keltner", 12)[0].id(), "keltner:20:2:10");
    }

    #[test]
    fn the_ichimoku_cloud_runs_ahead_of_the_bars_and_price_behind_them() {
        let candles = series("2026-08-01", 120, DAY, |i| (None, Some(110.0 + i as f64), Some(90.0 + i as f64), Some(100.0 + i as f64), None));
        let study = compute_study(&parse_studies("ichimoku", 12)[0], &candles);
        assert_eq!(study.id, "ichimoku:9:26:52:26");
        let (conversion, base, a, b, lag) = (line(&study, "conversion"), line(&study, "base"), line(&study, "leadA"), line(&study, "leadB"), line(&study, "lagging"));
        assert_eq!(conversion.len(), 120);
        // The mid of the last nine highs and lows.
        assert_eq!(conversion[119], Some(((110.0 + 119.0) + (90.0 + 111.0)) / 2.0));
        assert_eq!(base[119], Some(((110.0 + 119.0) + (90.0 + 94.0)) / 2.0));
        // Displacement 26 moves it 25 bars, as the usual displacement does.
        assert_eq!(a.len(), 145, "past the last bar");
        assert_eq!(a[144], Some((conversion[119].unwrap() + base[119].unwrap()) / 2.0));
        assert_eq!(b[144], Some(((110.0 + 119.0) + (90.0 + 68.0)) / 2.0));
        assert_eq!(lag[94], Some(candles[119].close), "today's close, 25 bars back");
        assert_eq!(lag.len(), 120);
        assert_eq!(lag[95], None);
        assert!(study.lines.iter().filter(|l| l.badge).all(|l| l.key == "conversion" || l.key == "base"), "no axis badge for a value in the future");
        assert_eq!(study.fills[0].crossed_key, "cloudDown");
        let few = compute_study(&parse_studies("ichimoku", 12)[0], &[]);
        assert!(few.lines.iter().all(|l| l.values.is_empty()), "no bars, no lines");
    }

    #[test]
    fn sessions_box_each_day_from_first_bar_to_last_and_high_to_low() {
        let spiky = |i: usize| if i == 9 { (None, Some(999.0), Some(1.0), None, None) } else { (None, None, None, None, None) };
        // Midnight UTC on a summer weekday, 48 hours.
        let candles = series("2026-07-15", 48, HOUR, spiky);
        let study = compute_study(&parse_studies("sessions", 12)[0], &candles);
        assert_eq!(study.boxes.len(), 6, "three a day");
        let t0 = candles[0].open_time;
        let asia = &study.boxes[0];
        assert_eq!((asia.key, asia.from, asia.to), ("asia", t0, t0 + 7 * HOUR), "midnight to 08:00");
        let london = study.boxes.iter().find(|b| b.key == "london").unwrap();
        assert_eq!((london.from, london.to), (t0 + 7 * HOUR, t0 + 15 * HOUR), "07:00 to 15:30 in summer, in hourly bars");
        assert_eq!((london.top, london.bottom), (999.0, 1.0), "holds the spike at 09:00");
        let ny = study.boxes.iter().find(|b| b.key == "ny").unwrap();
        assert_eq!(ny.from, t0 + 14 * HOUR, "13:30 falls in the 14:00 bar's hour");
        let daily = compute_study(&parse_studies("sessions", 12)[0], &series("2026-07-15", 10, DAY, |_| (None, None, None, None, None)));
        assert!(daily.boxes.is_empty());
        assert_eq!(daily.stats[0].0, "Needs", "says why it draws nothing");
    }

    #[test]
    fn moon_phases_mark_the_bar_they_fall_in() {
        let candles = series("2024-04-01", 30, DAY, |_| (None, None, None, None, None));
        let study = compute_study(&parse_studies("moon", 12)[0], &candles);
        let new = study.markers.iter().find(|m| m.plot == "new").unwrap();
        assert_eq!(new.time, parse_iso("2024-04-08").unwrap());
        assert!(!new.above && new.hollow);
        let full = study.markers.iter().find(|m| m.plot == "full").unwrap();
        assert_eq!(full.time, parse_iso("2024-04-23").unwrap());
        assert!(full.above && !full.hollow);
        assert!(compute_study(&parse_studies("moon", 12)[0], &[]).markers.is_empty());
    }

    #[test]
    fn a_lone_line_starts_in_the_first_palette_colour_and_a_band_pairs_its_edges() {
        let t0 = parse_iso("2026-08-03").unwrap();
        let bars: Vec<Candle> = (0..80).map(|i| Candle { open_time: t0 + i * HOUR, open: 100.0, high: 102.0 + (i % 5) as f64, low: 98.0, close: 100.0 + (i % 7) as f64, volume: 10.0, quote_volume: None, taker_buy: Some(5.0) }).collect();
        let colors = |spec: &str| -> Vec<(&'static str, Option<&'static str>)> { compute_study(&parse_studies(spec, 12)[0], &bars).lines.iter().map(|l| (l.key, l.color)).collect() };
        // No colour of its own: the chart gives the first indicator slot, whatever the study's place.
        assert_eq!(colors("ema:20"), [("ema", None)]);
        assert_eq!(colors("rsi:14"), [("rsi", None)]);
        assert_eq!(colors("cvd:0:0:0"), [("cvd", None)]);
        // CVD with its average: the line first, the average the next colour.
        assert_eq!(colors("cvd:0:0:10"), [("cvd", None), ("ema", Some(LINE_PALETTE[1]))]);
        // A band: the middle the first colour, the upper and lower one other.
        assert_eq!(colors("bb:20:2"), [("upper", Some(LINE_PALETTE[1])), ("basis", Some(LINE_PALETTE[0])), ("lower", Some(LINE_PALETTE[1]))]);
        let kc = colors("keltner:20:2:10");
        assert_eq!((kc[0].1, kc[1].1, kc[2].1), (Some(LINE_PALETTE[1]), Some(LINE_PALETTE[0]), Some(LINE_PALETTE[1])));
        // MACD: the histogram has no line colour; MACD takes the first, the signal the next.
        assert_eq!(colors("macd:12:26:9"), [("histogram", None), ("macd", Some(LINE_PALETTE[0])), ("signal", Some(LINE_PALETTE[1]))]);
        assert_eq!(colors("stochrsi:14:14:3:3"), [("k", None), ("d", None)]);
        // The VWAP's own line stays blue.
        assert_eq!(colors("vwap:0:0:0:0")[0], ("vwap", Some("#2962ff")));
        // Its bands keep their own blues, one step darker each, not the palette's other hues.
        let bands = colors("vwap:0:1:2:3");
        assert_eq!(bands.iter().find(|l| l.0 == "upper1").map(|l| l.1), Some(Some("#6b7fb8")));
        assert_eq!(bands.iter().find(|l| l.0 == "lower1").map(|l| l.1), Some(Some("#6b7fb8")));
        assert_eq!(bands.iter().find(|l| l.0 == "upper2").map(|l| l.1), Some(Some("#5a6da3")));
        assert_eq!(bands.iter().find(|l| l.0 == "lower3").map(|l| l.1), Some(Some("#4a5c8f")));
    }

    #[test]
    fn volume_delta_reads_the_exchanges_buyers_and_says_when_it_cannot() {
        let t0 = parse_iso("2026-08-03").unwrap();
        let bar = |i: i64, close: f64, volume: f64, taker_buy: Option<f64>| Candle { open_time: t0 + i * HOUR, open: 100.0, high: 110.0, low: 90.0, close, volume, quote_volume: None, taker_buy };
        let exact = [bar(0, 100.0, 10.0, Some(7.0)), bar(1, 100.0, 10.0, Some(2.0))];
        let study = compute_study(&parse_studies("volumedelta", 12)[0], &exact);
        assert_eq!(study.label, "Vol Delta");
        assert_eq!(study.group, Group::Delta);
        assert_eq!(line(&study, "histogram"), &vec![Some(4.0), Some(-6.0)]);
        assert_eq!(study.lines[0].kind, LineType::Histogram);
        assert!(study.stats.is_empty(), "the real thing");
        let cumulative = compute_study(&parse_studies("volumedelta:1", 12)[0], &exact);
        assert_eq!(cumulative.label, "CVD");
        assert_eq!(line(&cumulative, "cvd"), &vec![Some(4.0), Some(-2.0)]);

        // No buyers reported: no value, whatever shape the bar is.
        let bare = [bar(0, 110.0, 10.0, None), bar(1, 100.0, 10.0, None), bar(2, 90.0, 10.0, Some(f64::NAN))];
        for id in ["volumedelta", "volumedelta:1"] {
            let study = compute_study(&parse_studies(id, 12)[0], &bare);
            assert_eq!(study.lines[0].values, vec![None; 3], "{id}");
            assert_eq!(study.stats, vec![("\u{0394}", "0/3 bars".to_string())], "{id}");
        }

        // Some reported: values on those alone, and the total goes on from what it knew.
        let mixed = [bar(0, 100.0, 10.0, Some(7.0)), bar(1, 110.0, 10.0, None), bar(2, 90.0, 10.0, None), bar(3, 100.0, 10.0, Some(8.0))];
        let study = compute_study(&parse_studies("volumedelta", 12)[0], &mixed);
        assert_eq!(line(&study, "histogram"), &vec![Some(4.0), None, None, Some(6.0)]);
        assert_eq!(study.stats, vec![("\u{0394}", "2/4 bars".to_string())]);
        let study = compute_study(&parse_studies("volumedelta:1", 12)[0], &mixed);
        assert_eq!(line(&study, "cvd"), &vec![Some(4.0), None, None, Some(10.0)]);

        let silent = [bar(0, 100.0, 0.0, None)];
        let study = compute_study(&parse_studies("volumedelta", 12)[0], &silent);
        assert_eq!(line(&study, "histogram"), &vec![None]);
        assert_eq!(study.stats[0].0, "Volume");
    }

    #[test]
    fn cvd_adds_up_the_buyers_and_starts_again_at_its_anchor() {
        // Hourly bars from 22:00 to 01:00: a UTC day turns over between the second and third.
        let t0 = parse_iso("2026-08-03T22:00:00Z").unwrap();
        let bar = |i: i64, close: f64, taker_buy: Option<f64>| Candle { open_time: t0 + i * HOUR, open: 100.0, high: 110.0, low: 90.0, close, volume: 10.0, quote_volume: None, taker_buy };
        let exact = [bar(0, 100.0, Some(7.0)), bar(1, 100.0, Some(2.0)), bar(2, 100.0, Some(8.0)), bar(3, 100.0, Some(5.0))];
        let study = compute_study(&parse_studies("cvd", 12)[0], &exact);
        assert_eq!((study.id.as_str(), study.label.as_str(), study.group), ("cvd:0:0:0", "CVD", Group::Cvd));
        assert_eq!(line(&study, "cvd"), &vec![Some(4.0), Some(-2.0), Some(4.0), Some(4.0)], "a running sum of 4, -6, 6, 0");
        assert!(study.candles.is_empty(), "a line has no candles");
        assert_eq!(study.stats, vec![("Delta", "taker buys".to_string())]);

        let session = compute_study(&parse_studies("cvd:1", 12)[0], &exact);
        assert_eq!(session.label, "CVD Session");
        assert_eq!(line(&session, "cvd"), &vec![Some(4.0), Some(-2.0), Some(6.0), Some(6.0)], "from 0 again at midnight");
        let weekly = compute_study(&parse_studies("cvd:2", 12)[0], &exact);
        assert_eq!(line(&weekly, "cvd"), line(&study, "cvd"), "a Monday to Tuesday night is one week");

        // Each bar a candle from the sum before it to the sum after.
        let candles = compute_study(&parse_studies("cvd:1:1", 12)[0], &exact);
        assert_eq!(candles.candles, vec![Some([0.0, 4.0, 0.0, 4.0]), Some([4.0, 4.0, -2.0, -2.0]), Some([0.0, 6.0, 0.0, 6.0]), Some([6.0, 6.0, 6.0, 6.0])]);
        assert_eq!(candles.lines.iter().map(|l| l.key).collect::<Vec<_>>(), ["open", "high", "low", "cvd"]);
        assert!(candles.lines.iter().all(|l| l.style == LineStyle::None), "the candles are drawn, not the lines");

        let smoothed = compute_study(&parse_studies("cvd:0:0:2", 12)[0], &exact);
        assert_eq!(smoothed.label, "CVD · EMA 2");
        assert_eq!(line(&smoothed, "ema"), &indicators::ema(line(&smoothed, "cvd"), 2));
    }

    #[test]
    fn cvd_holds_nothing_where_buyers_are_not_reported_and_starts_again_after() {
        let t0 = parse_iso("2026-08-03T22:00:00Z").unwrap();
        let bar = |i: i64, volume: f64, taker_buy: Option<f64>| Candle { open_time: t0 + i * HOUR, open: 100.0, high: 110.0, low: 90.0, close: 110.0, volume, quote_volume: None, taker_buy };

        // A venue that reports none: no CVD at all.
        let bare = [bar(0, 10.0, None), bar(1, 10.0, None), bar(2, 10.0, None)];
        let study = compute_study(&parse_studies("cvd:0:1:2", 12)[0], &bare);
        assert!(study.lines.iter().all(|l| l.values.iter().all(Option::is_none)));
        assert_eq!(study.candles, vec![None; 3]);
        assert_eq!(study.stats, vec![("\u{0394}", "0/3 bars".to_string())]);

        // Known from the second bar, then a gap: the sum starts from 0 again after it.
        let gapped = [bar(0, 10.0, None), bar(1, 10.0, Some(7.0)), bar(2, 10.0, Some(8.0)), bar(3, 10.0, None), bar(4, 10.0, Some(2.0)), bar(5, 10.0, Some(9.0))];
        let study = compute_study(&parse_studies("cvd:0:1", 12)[0], &gapped);
        assert_eq!(line(&study, "cvd"), &vec![None, Some(4.0), Some(10.0), None, Some(-6.0), Some(2.0)]);
        assert_eq!(study.candles[4], Some([0.0, 0.0, -6.0, -6.0]));
        assert_eq!(study.stats, vec![("\u{0394}", "4/6 bars".to_string())]);
        // The average starts again with it.
        let smoothed = compute_study(&parse_studies("cvd:0:0:2", 12)[0], &gapped);
        assert_eq!(line(&smoothed, "ema"), &vec![None, None, Some(7.0), None, None, Some(-2.0)]);

        // The anchor still resets: midnight falls between the second and third bar.
        let day = [bar(0, 10.0, Some(7.0)), bar(1, 10.0, Some(8.0)), bar(2, 10.0, Some(9.0)), bar(3, 10.0, None), bar(4, 10.0, Some(6.0))];
        assert_eq!(line(&compute_study(&parse_studies("cvd:1", 12)[0], &day), "cvd"), &vec![Some(4.0), Some(10.0), Some(8.0), None, Some(2.0)]);

        // The forming bar without its buyers leaves the closed bars as they were.
        let forming = [bar(0, 10.0, Some(7.0)), bar(1, 4.0, None)];
        assert_eq!(line(&compute_study(&parse_studies("cvd", 12)[0], &forming), "cvd"), &vec![Some(4.0), None]);

        // A bar with no trades holds the sum; a market with none has no CVD.
        let quiet = [bar(0, 10.0, Some(10.0)), bar(1, 0.0, Some(0.0))];
        assert_eq!(line(&compute_study(&parse_studies("cvd", 12)[0], &quiet), "cvd"), &vec![Some(10.0), Some(10.0)]);
        let silent = [bar(0, 0.0, None)];
        let study = compute_study(&parse_studies("cvd:0:1", 12)[0], &silent);
        assert_eq!((line(&study, "cvd"), study.candles.clone()), (&vec![None], vec![None]));
        assert_eq!(study.stats[0].0, "Volume");
        assert!(compute_study(&parse_studies("cvd", 12)[0], &[]).lines[0].values.is_empty());
    }

    #[test]
    fn a_multiplier_keeps_its_tenths_and_a_length_stays_whole() {
        assert_eq!(ids("bb:20:2.5"), ["bb:20:2.5"]);
        assert_eq!(ids("bb:20:0.3"), ["bb:20:0.3"], "not 0.30000000000000004");
        assert_eq!(ids("ema:50.4"), ["ema:50"]);
        assert_eq!(ids("bb"), ["bb:20:2"], "older ids read as they did");
        assert_eq!(parse_studies("bb:20:2.5", 12)[0].label(), "BB 20 2.5");
        assert_eq!(ids("bb:20:11,vwap:9"), Vec::<String>::new(), "out of range is dropped");
        assert_eq!(ids("oi:255:1:0"), ["oi:255:1:0"]);
    }

    #[test]
    fn swing_map_tags_confirmed_turns() {
        let mut prices = Vec::new();
        for leg in 0..4 {
            for _ in 0..10 {
                let last = prices.last().copied().unwrap_or(100.0);
                prices.push(if leg % 2 == 0 { last + 2.0 } else { last - 2.0 });
            }
        }
        let t0 = parse_iso("2026-08-03").unwrap();
        let candles: Vec<Candle> = prices
            .iter()
            .enumerate()
            .map(|(i, &p)| Candle { open_time: t0 + i as i64 * DAY, open: p, high: p + 0.5, low: p - 0.5, close: p, volume: 1.0, quote_volume: None, taker_buy: None })
            .collect();
        let study = compute_study(&parse_studies("swingmap:3:3", 12)[0], &candles);
        assert!(study.markers.len() >= 2);
        assert!(study.markers.iter().all(|m| ["HH", "HL", "LH", "LL", "H", "L"].contains(&m.text.split(' ').next().unwrap())));
        assert!(study.markers.iter().any(|m| m.above) && study.markers.iter().any(|m| !m.above));

        let zig = line(&study, "zigzag");
        let first = zig.iter().position(Option::is_some).unwrap();
        let last = zig.iter().rposition(Option::is_some).unwrap();
        assert!(zig[first..=last].iter().all(Option::is_some));
        assert_eq!(study.stats.iter().map(|s| s.0).collect::<Vec<_>>(), ["Swings", "Avg rise", "Avg rise time", "Avg drop", "Avg drop time"]);
        let last_marker = study.markers.last().unwrap();
        let idx = candles.iter().position(|c| c.open_time == last_marker.time).unwrap();
        assert!(idx <= candles.len() - 1 - 3);
    }

    #[test]
    fn durations_read_to_the_hour() {
        assert_eq!(format_duration((2 * DAY + 4 * HOUR) as f64), "2d 4h");
        assert_eq!(format_duration((3 * DAY) as f64), "3d");
        assert_eq!(format_duration((6 * HOUR + 59 * 60_000) as f64), "6h");
    }

    #[test]
    fn visible_profile_label_uses_row_ticks_auto_or_manual() {
        assert_eq!(parse_studies("vpvr:200:70:14:0", 12)[0].label(), "VPVR Auto");
        assert_eq!(parse_studies("vpvr:200:70:14:0:3:3:1:3", 12)[0].label(), "VPVR 3t");
    }
}

#[cfg(test)]
mod feed_tests {
    use super::*;

    fn bars(n: usize) -> Vec<Candle> {
        (0..n).map(|i| Candle { open_time: i as i64 * HOUR, open: 1.0, high: 1.0, low: 1.0, close: 1.0, volume: 1.0, quote_volume: None, taker_buy: None }).collect()
    }

    #[test]
    fn a_level_carries_on_and_a_flow_sums_inside_its_bar() {
        let feed = ExternalFeed { kind: StudyKind::Liq, time: vec![HOUR, HOUR + 10, 3 * HOUR], primary: vec![1.0, 2.0, 5.0], secondary: vec![0.5, 0.5, 1.0], fallback: String::new() };
        let (a, b) = fold_feed(&bars(4), Some(&feed), true);
        assert_eq!(a, vec![None, Some(3.0), None, Some(5.0)]);
        assert_eq!(b, vec![None, Some(1.0), None, Some(1.0)]);
        let (a, _) = fold_feed(&bars(4), Some(&feed), false);
        assert_eq!(a, vec![None, Some(2.0), Some(2.0), Some(5.0)], "a level holds until the next");
    }

    #[test]
    fn liquidations_put_longs_below_zero_and_say_when_nothing_came() {
        let feed = ExternalFeed { kind: StudyKind::Liq, time: vec![0], primary: vec![4.0], secondary: vec![3.0], fallback: String::new() };
        let spec = StudySpec { kind: StudyKind::Liq, params: vec![] };
        let inputs = StudyInputs { external: std::slice::from_ref(&feed), ..StudyInputs::default() };
        let s = compute_study_with(&spec, &bars(2), &inputs);
        assert_eq!(s.group, Group::Feed(1));
        assert_eq!(s.lines[0].values[0], Some(3.0));
        assert_eq!(s.lines[1].values[0], Some(-4.0));
        let none = compute_study_with(&spec, &bars(2), &StudyInputs::default());
        assert!(none.stats.iter().any(|(k, _)| *k == "Needs"));
        assert!(!s.stats.iter().any(|(k, _)| *k == "Fallback"), "the main source's series says nothing about where it came from");
        // a stand-in is drawn, and the legend says where it came from
        let funding = ExternalFeed { kind: StudyKind::Funding, time: vec![0], primary: vec![0.01], secondary: vec![], fallback: "Binance funding rate".to_string() };
        let spec = StudySpec { kind: StudyKind::Funding, params: vec![] };
        let inputs = StudyInputs { external: std::slice::from_ref(&funding), ..StudyInputs::default() };
        let stood_in = compute_study_with(&spec, &bars(2), &inputs);
        assert_eq!(stood_in.stats, vec![("Fallback", "Binance funding rate".to_string())]);
        assert_eq!(stood_in.lines[0].values[0], Some(0.01));
        // nothing from either source says so, and draws nothing
        let empty = ExternalFeed { kind: StudyKind::Funding, time: vec![], primary: vec![], secondary: vec![], fallback: String::new() };
        let inputs = StudyInputs { external: std::slice::from_ref(&empty), ..StudyInputs::default() };
        let nothing = compute_study_with(&spec, &bars(2), &inputs);
        assert_eq!(nothing.stats, vec![("Needs", "the feed returned nothing".to_string())]);
        assert_eq!(definition("liqheat").map(|d| d.kind), Some(StudyKind::LiqHeat));
        // a chart saved before the rename still opens: its ids read as the new ones, parameters and all
        assert_eq!(definition("cgliqheat").map(|d| d.kind), Some(StudyKind::LiqHeat));
        let saved = parse_studies("cgbookheat:0:80:10:1,cgtaker,cgfutcvd,oi", 10);
        assert_eq!(saved.iter().map(|s| s.kind).collect::<Vec<_>>(), vec![StudyKind::BookHeat, StudyKind::Taker, StudyKind::FutCvd, StudyKind::OpenInterest]);
        assert_eq!(feed_pane_index("fd3"), Some(3));
        assert_eq!(feed_pane_index("cg3"), Some(3), "a pane named as an earlier chart saved it");
        assert_eq!(feed_pane_index("fd99"), None);
        for (old, new) in LEGACY_IDS {
            assert_eq!(definition(old).map(|d| d.kind.as_str()), Some(new), "{old}");
        }
        assert_eq!(StudyKind::Funding.feed_kind(), Some("funding"));
    }

    #[test]
    fn heatmap_amounts_are_written_only_where_set() {
        // Ids charts saved before the amounts existed still name the same study.
        for old in ["liqheat:1:85:0:1:1:70:0:0:0:0:1:1:1:0", "bookheat:0:100:7:1:1:3:21:0:0:0:0:0:1:1:1:0"] {
            let spec = &parse_studies(old, 1)[0];
            let amounts = if old.starts_with("liqheat") { 14 } else { 18 };
            assert_eq!(&spec.params[amounts..amounts + 2], &[0.0, 0.0], "{old}");
            assert_eq!(spec.id(), old);
        }
        for set in ["liqheat:1:85:0:1:1:70:0:0:0:0:1:1:1:0:1840000:16580000", "bookheat:0:100:7:1:1:3:21:0:0:0:0:0:1:1:1:0:0:0:12.5:40.25"] {
            assert_eq!(parse_studies(set, 1)[0].id(), set);
        }
    }

    #[test]
    fn the_book_heatmap_s_side_and_depth_inputs_are_written_only_where_set() {
        // An id that leaves the depth curve out reads it as off: both sides, the live tape on, not extended, gamma 1.0.
        let old = "bookheat:0:100:7:1:1:3:21:0:0:0:0:0:1:1:1:0";
        let spec = &parse_studies(old, 1)[0];
        assert_eq!(&spec.params[20..], &[0.0, 0.0, 1.0, 0.0, 1.0]);
        assert_eq!(spec.id(), old);
        // A bare id is the same heatmap, written with its sixteen always-written inputs.
        let bare = &parse_studies("bookheat", 1)[0];
        assert_eq!(&bare.params[20..], &[0.0, 0.0, 1.0, 0.0, 1.0]);
        assert_eq!(bare.id().split(':').count(), 1 + 16, "{}", bare.id());
        assert_eq!(parse_studies(&bare.id(), 1)[0], *bare);
        // An explicit 0 at input 21 is the default, so the id is written without it, and reads the same.
        let zero = "bookheat:0:100:0:1:1:3:20:0:0:0:0:0:1:1:1:0:0:0:0:0:0:0";
        let off = &parse_studies(zero, 1)[0];
        assert_eq!(off.params[21], 0.0);
        assert_eq!(off.id(), "bookheat:0:100:0:1:1:3:20:0:0:0:0:0:1:1:1:0");
        assert_eq!(parse_studies(&off.id(), 1)[0], *off);
        // Switched on, it is written as 1 and survives the round trip.
        let on_id = "bookheat:0:100:0:1:1:3:20:0:0:0:0:0:1:1:1:0:0:0:0:0:0:1";
        let on = &parse_studies(on_id, 1)[0];
        assert_eq!(on.params[21], 1.0);
        assert_eq!(on.id(), on_id);
        assert_eq!(parse_studies(&on.id(), 1)[0], *on);
        // It stays on beside later inputs that are set.
        let set = "bookheat:0:100:0:1:1:3:20:0:0:0:0:0:1:1:1:0:0:0:0:0:2:1";
        assert_eq!(parse_studies(set, 1)[0].id(), set);
        let with_gamma = "bookheat:0:100:0:1:1:3:20:0:0:0:0:0:1:1:1:0:0:0:0:0:0:1:1:0:1.6";
        assert_eq!(parse_studies(with_gamma, 1)[0].id(), with_gamma);
        // Off with a later input set: its 0 is written, so the id keeps the later input.
        let off_gamma = "bookheat:0:100:0:1:1:3:20:0:0:0:0:0:1:1:1:0:0:0:0:0:0:0:1:0:1.6";
        assert_eq!(parse_studies(off_gamma, 1)[0].params[21], 0.0);
        assert_eq!(parse_studies(off_gamma, 1)[0].id(), off_gamma);
    }

    #[test]
    fn legacy_gex_study_string_decodes_combined_two_calls_three_puts() {
        let parsed = parse_studies("gex:0:2:3", 8);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, StudyKind::Gex);
        assert_eq!(parsed[0].params[0..3], [0.0, 2.0, 3.0]);
        assert_eq!(crate::gex::decode_gex_sources(parsed[0].params[0] as u32), (false, false, true));
    }
}
