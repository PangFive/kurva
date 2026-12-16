//! Alert rules on the built-in indicators: `rsi:14/rsi crossing_down 30`.
//!
//! Ported from upstream (AGPL, `crates/core/src/rules.rs` at 7dbb316). The one
//! engine the browser (crates/rules-wasm) and the local server both weigh
//! rules with, so the two cannot disagree.
//!
//! A rule is one to four rows joined by `&` (all of them) or `|` (any of them).
//! A row weighs one line (a study's, by its id and line key, or a bar field)
//! against a number, another line, a channel or a multiple of its own average,
//! or looks for a divergence between the line and price. It is weighed on the
//! very lines the chart draws (`compute_study_with`).
//!
//! Only the studies worked out of the candles alone are read ([`allowed`]): the
//! rest need data a rule is not handed, and would weigh an empty line. A line
//! that looks ahead of its bar is refused too.
//!
//! Weigh CLOSED bars only, oldest first, and the same number of them on every
//! side ([`EVAL_BARS`]): an EMA, a VWAP or a running delta reads from the first
//! bar it is given.
//!
//! The text is the key: `to_text` writes it normalised (studies by their full
//! id, numbers plainly, rows in order), so two equal rules are one string.
//!
//! ```text
//! ema:21/ema crossing_up ema:50/ema
//! rsi:14/rsi exiting 30..70
//! volume greater 2x20                      twice the average of the 20 bars before
//! close moving_up:12 5                     up 5% within 12 bars
//! macd:12:26:9/histogram rising 3          higher on each of the last 3 bars
//! rsi:14/rsi bull_div 5:5:60               pivots 5 left, 5 right, at most 60 bars apart
//! rsi:14/rsi less 30 & volume greater 2x20
//! ```
//!
//! A row is weighed on every bar: `greater` holds on each bar the line is above,
//! and how often that is told is the alert's trigger, not the rule's.
//!
//! A rule's crosses use upstream's tolerance of 1e-9 (two lines that close are
//! touching), where `indicators::cross_over` and Frost are strict: see [`crosses`].
//!
//! `parse` reads what upstream reads (less what cannot be weighed); [`Rule::check_alert`]
//! is the further question of whether it makes a good alert: a total with no reset,
//! or a line that can never hold what the rule needs in a window of its timeframe,
//! is refused there; one that is only silent for part of each period is let through
//! as [`Partial`] ([`Rule::alert_check`]).
//!
//! A plain price level, watched tick by tick rather than bar by bar, is
//! [`price::PriceAlert`].

pub mod catalog;
pub mod price;

use crate::format::{parse_number, plain};
use crate::indicators::{ema, pivot_highs, pivot_lows, sma, Pivot, Series};
use crate::sort::insertion_sort_by;
use crate::time::utc;
use crate::timeframe::Interval;
use crate::studies::{anchor_period, compute_study_with, definition, parse_studies, ComputedStudy, StudyInputs, StudyKind, StudySpec};
use crate::Candle;

pub const MAX_ROWS: usize = 4;
/// Bars a window may reach back: an average, a move, a rise, the span between two pivots.
pub const MAX_BARS: usize = 500;
/// Bars either side of a pivot.
pub const MAX_PIVOT: usize = 50;
/// Closed bars a rule is weighed over: enough for a long average to settle as
/// the chart's has.
///
/// The window is the NEWEST this many bars, wherever they start, and a line
/// that needs more than the window holds has no value in it. A VWAP is the
/// plain case: it starts again at each turn of its anchor, and the first
/// period in the window is cut short and not drawn, so a month needs a window
/// that holds a month's bars to be whole from its first bar (1000 bars of 1h,
/// not of 15m), a year one that holds a year's, a session one that holds a
/// day's (not 1m).
///
/// [`Rule::check_alert`] refuses a rule only when it can NEVER fire at the
/// timeframe it is to be read at: blind in a window that starts on a turn of
/// its anchor (the bars are as long as the anchor, or longer). A rule blind
/// only where the window opens inside a period is let through as `partial`
/// ([`Rule::alert_check`], [`Partial`]): it stays silent while the first period
/// is cut short, and [`Rule::blind`] names the rows in a window that hold
/// nothing, or too little (see [`Row::needs`]), at its newest bars.
pub const EVAL_BARS: usize = 1000;
/// A level is a number below this, so it is written and read back as itself.
pub const MAX_LEVEL: f64 = 1e15;
/// A level is zero or at least this far from it: finer figures are not written
/// out in full ([`plain`]) and would read back as 0.
pub const MIN_LEVEL: f64 = 1e-12;
/// A percent, or a multiple of an average, is at least this.
pub const MIN_SHARE: f64 = 1e-9;

/// The studies a rule may read: those worked out of the candles alone. A new
/// study is not readable until it is named here.
pub fn allowed(kind: StudyKind) -> bool {
    matches!(
        kind,
        StudyKind::Ema
            | StudyKind::Sma
            | StudyKind::Bb
            | StudyKind::Keltner
            | StudyKind::Ichimoku
            | StudyKind::Rsi
            | StudyKind::StochRsi
            | StudyKind::Macd
            | StudyKind::Atr
            | StudyKind::VolumeDelta
            | StudyKind::Cvd
            | StudyKind::Vwap
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Open,
    High,
    Low,
    Close,
    Volume,
    /// Turnover in the quote asset: a fixed amount means the same on every coin,
    /// which one in the coin's own units does not.
    Quote,
}

const FIELDS: [(Field, &str); 6] = [(Field::Open, "open"), (Field::High, "high"), (Field::Low, "low"), (Field::Close, "close"), (Field::Volume, "volume"), (Field::Quote, "quote")];

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Field(Field),
    /// A study's line: `ema:50/ema`, `macd:12:26:9/signal`.
    Line(StudySpec, String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Level {
    Value(f64),
    Source(Source),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Level(Level),
    /// Between two bounds, either way round: `30..70`, `bb:20:2/lower..bb:20:2/upper`.
    Channel(Level, Level),
    /// `2x20`: this many times the row's own line averaged over the bars before this
    /// one, so a spike does not raise the average it is measured against.
    Average(f64, usize),
    /// A percent for `moving_up` and `moving_down`.
    Percent(f64),
    /// Bars for `rising` and `falling`.
    Bars(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Divergence {
    /// Bullish reads the lows, bearish the highs.
    pub bullish: bool,
    /// Regular: price makes the new extreme and the line does not. Hidden: the line
    /// makes it and price does not.
    pub hidden: bool,
    pub left: usize,
    pub right: usize,
    /// The most bars between the two pivots compared.
    pub span: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Crossing,
    CrossingUp,
    CrossingDown,
    Greater,
    Less,
    Entering,
    Exiting,
    /// Up (down) by at least the target's percent within this many bars.
    MovingUp(usize),
    MovingDown(usize),
    /// Higher (lower) than the bar before on each of the target's bars.
    Rising,
    Falling,
    /// Pivots of the line against price at the same bars, told on the bar the
    /// second pivot is known: its `right` bars after it.
    Divergence(Divergence),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub source: Source,
    pub op: Op,
    pub target: Option<Target>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    /// Any row firing fires the rule; otherwise every row must.
    pub any: bool,
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleError {
    pub what: &'static str,
    /// The part of the text it is about.
    pub token: String,
}

impl std::fmt::Display for RuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.what, self.token)
    }
}

impl std::error::Error for RuleError {}

fn fail<T>(what: &'static str, token: &str) -> Result<T, RuleError> {
    Err(RuleError { what, token: token.to_string() })
}

/// A whole number of bars, from 1 to `max`.
fn count(s: &str, max: usize) -> Option<usize> {
    let v = parse_number(s)?;
    (v >= 1.0 && v <= max as f64 && v == (v as usize) as f64).then_some(v as usize)
}

/// A level the text writes back as itself: [`MIN_LEVEL`] to [`MAX_LEVEL`], or 0.
/// `-0` is 0 (`v + 0.0` is how a negative zero loses its sign), so `-0` and `0` are one key.
fn number(s: &str) -> Option<f64> {
    parse_number(s).filter(|v| v.is_finite() && v.abs() < MAX_LEVEL && (*v == 0.0 || v.abs() >= MIN_LEVEL)).map(|v| v + 0.0)
}

/// What a study's input is: as given, else the study's own default.
fn input(spec: &StudySpec, i: usize) -> f64 {
    spec.params.get(i).copied().or_else(|| definition(spec.kind.as_str()).and_then(|d| d.params.get(i)).map(|p| p.default)).unwrap_or(0.0)
}

impl Source {
    fn parse(s: &str) -> Result<Self, RuleError> {
        if let Some((f, _)) = FIELDS.iter().find(|(_, name)| *name == s) {
            return Ok(Self::Field(*f));
        }
        let Some((id, key)) = s.split_once('/') else { return fail("not a field or a study's line", s) };
        if id.contains(',') || key.is_empty() {
            return fail("not a study's line", s);
        }
        let Some(spec) = parse_studies(id, 1).pop() else { return fail("not a study, or its inputs are out of range", s) };
        if !allowed(spec.kind) {
            return fail("a rule cannot read this study", s);
        }
        // `parse_studies` drops what follows the last input; a rule does not.
        if id.split(':').count() > definition(spec.kind.as_str()).map_or(0, |d| d.params.len()) + 1 {
            return fail("more inputs than the study has", s);
        }
        // The lagging line holds a later bar's close, and a VWAP moved left holds
        // later bars' figures: the look back would show firings no one could have had.
        if (spec.kind == StudyKind::Ichimoku && key == "lagging") || (spec.kind == StudyKind::Vwap && spec.params.get(5).is_some_and(|offset| *offset < 0.0)) {
            return fail("this line looks ahead of its bar", s);
        }
        // Which lines it has depends on its inputs: worked out over no bars.
        if !compute_study_with(&spec, &[], &StudyInputs::default()).lines.iter().any(|l| l.key == key) {
            return fail("the study has no such line", s);
        }
        Ok(Self::Line(spec, key.to_string()))
    }

    fn text(&self) -> String {
        match self {
            Self::Field(f) => FIELDS.iter().find(|(g, _)| g == f).map_or("", |(_, name)| name).to_string(),
            Self::Line(spec, key) => format!("{}/{key}", spec.id()),
        }
    }

    /// `RSI 14`, `MACD 12 26 9 Signal`, `Close`.
    fn name(&self) -> String {
        match self {
            Self::Field(Field::Quote) => "Quote Volume".into(),
            Self::Field(f) => title_case(FIELDS.iter().find(|(g, _)| g == f).map_or("", |(_, name)| name)),
            // A study of one line is named by the study alone.
            Self::Line(spec, key) if key == spec.kind.as_str() => spec.label(),
            Self::Line(spec, key) => format!("{} {}", spec.label(), match key.as_str() {
                "k" => "%K".into(),
                "d" => "%D".into(),
                other => title_case(other),
            }),
        }
    }

    fn spec(&self) -> Option<&StudySpec> {
        match self {
            Self::Line(spec, _) => Some(spec),
            Self::Field(_) => None,
        }
    }

    /// A line that adds up from the first bar it is given and never starts
    /// again: CVD with no reset, and the volume delta's cumulative view. Its
    /// level is the sum of the window, so it moves with where the window starts.
    fn is_running_total(&self) -> bool {
        matches!(self, Self::Line(spec, _) if (spec.kind == StudyKind::Cvd && input(spec, 0) == 0.0) || (spec.kind == StudyKind::VolumeDelta && input(spec, 0) == 1.0))
    }

    /// The period a line starts again on, and holds nothing in the first of when
    /// the window opens inside it: a VWAP's anchor; `window` for any other line.
    fn period(&self) -> &'static str {
        match self {
            Self::Line(spec, _) if spec.kind == StudyKind::Vwap => ["day", "week", "month", "year", "quarter"][(input(spec, 0) as usize).min(4)],
            _ => "window",
        }
    }
}

fn title_case(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_ascii_uppercase().to_string() + c.as_str())
}

impl Level {
    fn name(&self) -> String {
        match self {
            Self::Value(v) => plain(*v),
            Self::Source(s) => s.name(),
        }
    }

    fn parse(s: &str) -> Result<Self, RuleError> {
        match number(s) {
            Some(v) => Ok(Self::Value(v)),
            // A figure, but not one that is written back as itself.
            None if parse_number(s).is_some() => fail("a level is under 1e15 and, unless 0, at least 1e-12", s),
            None => Source::parse(s).map(Self::Source),
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Value(v) => plain(*v),
            Self::Source(s) => s.text(),
        }
    }
}

impl Op {
    fn parse(s: &str) -> Result<Self, RuleError> {
        let (name, arg) = s.split_once(':').map_or((s, None), |(n, a)| (n, Some(a)));
        let plain_op = |op| if arg.is_none() { Ok(op) } else { fail("takes no number after it", s) };
        let window = |up| match arg.and_then(|a| count(a, MAX_BARS)) {
            Some(n) => Ok(if up { Self::MovingUp(n) } else { Self::MovingDown(n) }),
            None => fail("needs its bars: moving_up:12", s),
        };
        let divergence = |bullish, hidden| Ok(Self::Divergence(Divergence { bullish, hidden, left: 0, right: 0, span: 0 }));
        match name {
            "crossing" => plain_op(Self::Crossing),
            "crossing_up" => plain_op(Self::CrossingUp),
            "crossing_down" => plain_op(Self::CrossingDown),
            "greater" => plain_op(Self::Greater),
            "less" => plain_op(Self::Less),
            "entering" => plain_op(Self::Entering),
            "exiting" => plain_op(Self::Exiting),
            "rising" => plain_op(Self::Rising),
            "falling" => plain_op(Self::Falling),
            "moving_up" => window(true),
            "moving_down" => window(false),
            "bull_div" if arg.is_none() => divergence(true, false),
            "bear_div" if arg.is_none() => divergence(false, false),
            "hidden_bull_div" if arg.is_none() => divergence(true, true),
            "hidden_bear_div" if arg.is_none() => divergence(false, true),
            _ => fail("not a condition", s),
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Crossing => "crossing".into(),
            Self::CrossingUp => "crossing_up".into(),
            Self::CrossingDown => "crossing_down".into(),
            Self::Greater => "greater".into(),
            Self::Less => "less".into(),
            Self::Entering => "entering".into(),
            Self::Exiting => "exiting".into(),
            Self::Rising => "rising".into(),
            Self::Falling => "falling".into(),
            Self::MovingUp(n) => format!("moving_up:{n}"),
            Self::MovingDown(n) => format!("moving_down:{n}"),
            Self::Divergence(d) => format!("{}{}_div", if d.hidden { "hidden_" } else { "" }, if d.bullish { "bull" } else { "bear" }),
        }
    }
}

impl Row {
    fn parse(s: &str) -> Result<Self, RuleError> {
        let mut parts = s.split_whitespace();
        let (Some(source), Some(op), Some(target), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
            return fail("a row is a line, a condition and what it is weighed against", s.trim());
        };
        Self::from_tokens(source, op, target)
    }

    /// A row from its three words: `rsi:14/rsi`, `crossing_down`, `30`.
    pub fn from_tokens(source: &str, op: &str, target: &str) -> Result<Self, RuleError> {
        let row = || format!("{source} {op} {target}");
        let source = Source::parse(source)?;
        let mut op = Op::parse(op)?;
        let target = match &mut op {
            Op::Crossing | Op::CrossingUp | Op::CrossingDown | Op::Greater | Op::Less => {
                if let Some((k, len)) = target.split_once('x').and_then(|(k, len)| Some((number(k)?, count(len, MAX_BARS)?))) {
                    if k < MIN_SHARE {
                        return fail("a multiple of the average is above 0, and at least 1e-9", target);
                    }
                    Some(Target::Average(k, len))
                } else {
                    Some(Target::Level(Level::parse(target)?))
                }
            }
            Op::Entering | Op::Exiting => {
                let Some((lo, hi)) = target.split_once("..") else { return fail("a channel is two bounds: 30..70", target) };
                Some(Target::Channel(Level::parse(lo)?, Level::parse(hi)?))
            }
            Op::MovingUp(_) | Op::MovingDown(_) => match number(target) {
                Some(p) if p >= MIN_SHARE => Some(Target::Percent(p)),
                _ => return fail("a move is a percent above 0, and at least 1e-9", target),
            },
            Op::Rising | Op::Falling => match count(target, MAX_BARS) {
                Some(n) => Some(Target::Bars(n)),
                None => return fail("a rise is a number of bars", target),
            },
            Op::Divergence(d) => {
                let mut nums = target.split(':');
                let (Some(left), Some(right), Some(span), None) = (nums.next().and_then(|v| count(v, MAX_PIVOT)), nums.next().and_then(|v| count(v, MAX_PIVOT)), nums.next().and_then(|v| count(v, MAX_BARS)), nums.next()) else {
                    return fail("a divergence is its pivots' left and right bars and the most bars between two: 5:5:60", target);
                };
                (d.left, d.right, d.span) = (left, right, span);
                None
            }
        };
        if matches!(op, Op::Divergence(_)) && matches!(source, Source::Field(_)) {
            return fail("a divergence is a study's line against price", &row());
        }
        Ok(Self { source, op, target })
    }

    fn text(&self) -> String {
        let [source, op, target] = self.tokens();
        format!("{source} {op} {target}")
    }

    /// The row's three words, written the one way.
    pub fn tokens(&self) -> [String; 3] {
        let target = match (&self.op, &self.target) {
            (Op::Divergence(d), _) => format!("{}:{}:{}", d.left, d.right, d.span),
            (_, Some(Target::Level(l))) => l.text(),
            (_, Some(Target::Channel(a, b))) => format!("{}..{}", a.text(), b.text()),
            (_, Some(Target::Average(k, len))) => format!("{}x{len}", plain(*k)),
            (_, Some(Target::Percent(p))) => plain(*p),
            (_, Some(Target::Bars(n))) => n.to_string(),
            (_, None) => String::new(),
        };
        [self.source.text(), self.op.text(), target]
    }

    /// `RSI 14 Crossing Down 30`, `Volume Greater Than 2× average of 20`.
    pub fn describe(&self) -> String {
        let s = self.source.name();
        let target = |t: &Option<Target>| match t {
            Some(Target::Level(l)) => l.name(),
            Some(Target::Average(k, len)) => format!("{}× average of {len}", plain(*k)),
            Some(Target::Channel(a, b)) => format!("{} – {}", a.name(), b.name()),
            Some(Target::Percent(p)) => format!("{}%", plain(*p)),
            Some(Target::Bars(n)) => format!("{n} bar{}", if *n == 1 { "" } else { "s" }),
            None => String::new(),
        };
        let t = target(&self.target);
        match self.op {
            Op::Crossing => format!("{s} Crossing {t}"),
            Op::CrossingUp => format!("{s} Crossing Up {t}"),
            Op::CrossingDown => format!("{s} Crossing Down {t}"),
            Op::Greater => format!("{s} Greater Than {t}"),
            Op::Less => format!("{s} Less Than {t}"),
            Op::Entering => format!("{s} Entering {t}"),
            Op::Exiting => format!("{s} Exiting {t}"),
            Op::MovingUp(n) => format!("{s} Moving Up {t} in {n} bars"),
            Op::MovingDown(n) => format!("{s} Moving Down {t} in {n} bars"),
            Op::Rising => format!("{s} Rising for {t}"),
            Op::Falling => format!("{s} Falling for {t}"),
            Op::Divergence(d) => format!("{s} {}{} Divergence", if d.hidden { "Hidden " } else { "" }, if d.bullish { "Bullish" } else { "Bearish" }),
        }
    }

    fn sources(&self) -> impl Iterator<Item = &Source> {
        fn level(l: &Level) -> Option<&Source> {
            match l {
                Level::Source(s) => Some(s),
                Level::Value(_) => None,
            }
        }
        let (a, b) = match &self.target {
            Some(Target::Level(l)) => (level(l), None),
            Some(Target::Channel(lo, hi)) => (level(lo), level(hi)),
            _ => (None, None),
        };
        std::iter::once(&self.source).chain(a).chain(b)
    }

    /// The newest bars a line this row reads must hold a value on, for the row to
    /// be weighed at all: `(the row's own line, a line it is weighed against)`.
    /// A level or a channel bound is weighed on the bar and the bar before (a
    /// cross, entering, exiting), or on the bar alone (greater, less); a multiple
    /// of an average needs the bars the average is of before them (a cross needs
    /// one more, for the bar before); a rise or a move needs the bars it runs
    /// over; a divergence at least two pivots and the bars each side of them.
    fn needs(&self) -> (usize, usize) {
        match (&self.op, &self.target) {
            (Op::Greater | Op::Less, Some(Target::Average(_, len))) => (len + 1, 1),
            (Op::Crossing | Op::CrossingUp | Op::CrossingDown, Some(Target::Average(_, len))) => (len + 2, 2),
            (Op::Greater | Op::Less, _) => (1, 1),
            (Op::Crossing | Op::CrossingUp | Op::CrossingDown | Op::Entering | Op::Exiting, _) => (2, 2),
            (Op::MovingUp(len) | Op::MovingDown(len), _) => (len + 1, 1),
            (Op::Rising | Op::Falling, Some(Target::Bars(n))) => (n + 1, 1),
            (Op::Divergence(d), _) => (d.left + d.right + 2, 1),
            _ => (1, 1),
        }
    }

    /// A running total with no reset is read only rising, falling, in
    /// divergence, or against another such line (which starts where it does).
    ///
    /// A cross between two different running totals (CVD against the volume
    /// delta's cumulative view, say) is allowed, but where they cross depends on
    /// where the window starts: each adds up from the first bar it is given, and
    /// the difference between two different quantities is a sum that moves with
    /// that bar. Only two lines of the same quantity (CVD against its own EMA)
    /// shift together with the window start, so their cross does not move.
    fn check_running_totals(&self) -> Result<(), RuleError> {
        let total = |s: &Source| s.is_running_total();
        let other = match (&self.op, &self.target) {
            (Op::Rising | Op::Falling | Op::Divergence(_), _) => return Ok(()),
            (Op::Crossing | Op::CrossingUp | Op::CrossingDown | Op::Greater | Op::Less, Some(Target::Level(Level::Source(t)))) => Some(t),
            _ => None,
        };
        // Every line it reads is a running total, or none is.
        let all_alike = other.is_none_or(|t| total(t) == total(&self.source));
        let any_total = self.sources().any(total);
        if any_total && !(all_alike && other.is_some()) {
            let line = self.sources().find(|s| total(s)).map_or(String::new(), Source::text);
            return fail("a total with no reset adds up from the first bar it is given, so its level moves with where the bars start: give CVD a session or daily reset (rising, falling, a divergence and a cross against another such line need none)", &line);
        }
        Ok(())
    }
}

impl Rule {
    pub fn parse(text: &str) -> Result<Self, RuleError> {
        let (all, any) = (text.contains('&'), text.contains('|'));
        if all && any {
            return fail("a rule is all of its rows (&) or any of them (|), not both", text.trim());
        }
        let rows = text.split(if any { '|' } else { '&' }).map(Row::parse).collect::<Result<Vec<_>, _>>()?;
        if rows.len() > MAX_ROWS {
            return fail("at most 4 rows", text.trim());
        }
        Ok(Self { any: any && rows.len() > 1, rows })
    }

    /// A rule from its rows' words, `[source, op, target]` each.
    pub fn from_rows(rows: &[[&str; 3]], any: bool) -> Result<Self, RuleError> {
        if rows.is_empty() || rows.len() > MAX_ROWS {
            return fail("a rule is 1 to 4 rows", &rows.len().to_string());
        }
        let rows = rows.iter().map(|[source, op, target]| Row::from_tokens(source, op, target)).collect::<Result<Vec<_>, _>>()?;
        Ok(Self { any: any && rows.len() > 1, rows })
    }

    /// The rule written the one way equal rules are: the key it is shared under.
    pub fn to_text(&self) -> String {
        let mut rows: Vec<String> = self.rows.iter().map(Row::text).collect();
        insertion_sort_by(&mut rows, |a, b| a < b);
        rows.dedup();
        let any = self.any && rows.len() > 1;
        rows.join(if any { " | " } else { " & " })
    }

    /// What a reader is told it is: the alert's title.
    pub fn describe(&self) -> String {
        let rows: Vec<String> = self.rows.iter().map(Row::describe).collect();
        rows.join(if self.any { " or " } else { " and " })
    }

    /// The studies it reads, each once.
    pub fn studies(&self) -> Vec<StudySpec> {
        let mut out: Vec<StudySpec> = Vec::new();
        for spec in self.rows.iter().flat_map(Row::sources).filter_map(Source::spec) {
            if !out.contains(spec) {
                out.push(spec.clone());
            }
        }
        out
    }

    /// Its studies worked out over `candles`: what `evaluate` reads, for a caller
    /// that does not hold them already. Delta and CVD lines hold nothing where
    /// the buyers are not reported, nor a total after it ([`drop_estimates`]).
    pub fn compute(&self, candles: &[Candle], inputs: &StudyInputs<'_>) -> Vec<ComputedStudy> {
        self.studies()
            .iter()
            .map(|spec| {
                let mut study = compute_study_with(spec, candles, inputs);
                drop_estimates(&mut study, spec, candles);
                study
            })
            .collect()
    }

    /// Whether it fires, bar by bar, over `candles` and the studies worked out on
    /// them (any studies: those it does not read are passed over). A bar a row
    /// cannot judge yet — its lines still warming up — does not fire.
    pub fn evaluate(&self, candles: &[Candle], studies: &[ComputedStudy]) -> Result<Vec<bool>, RuleError> {
        let mut out: Option<Vec<bool>> = None;
        for row in &self.rows {
            let fired = row.evaluate(candles, studies)?;
            out = Some(match out {
                None => fired,
                Some(acc) => acc.iter().zip(&fired).map(|(a, b)| if self.any { *a || *b } else { *a && *b }).collect(),
            });
        }
        Ok(out.unwrap_or_else(|| vec![false; candles.len()]))
    }

    /// Whether a rule that reads will also be a good ALERT, which a rule that
    /// merely reads is not: the page and the server weigh the newest
    /// [`EVAL_BARS`] bars, so a rule is refused when what it says depends on
    /// where that window starts. Reading (`parse`) stays as upstream's, for the
    /// rules already kept. [`Rule::alert_check`] is the same with what is left
    /// partial told; this one drops it.
    pub fn check_alert(&self, timeframe: Option<Interval>) -> Result<(), RuleError> {
        self.alert_check(timeframe).map(|_| ())
    }

    /// The question of [`Rule::check_alert`], and the answer with what it let
    /// through that is only half there.
    ///
    /// * A running total with no reset (see [`Source::is_running_total`]) may be
    ///   told rising, falling, in divergence, or against another such line; not
    ///   against a level, an average, a channel, a percent or any other line.
    /// * With the timeframe it is read at, a rule is refused only when it can
    ///   NEVER fire: a line it reads holds too little (see [`Row::needs`]) in a
    ///   window that STARTS ON A TURN of the day, week, month, quarter and year
    ///   (UTC; 1 January 2024 is the turn of them all), where a period is whole
    ///   from its first bar. A VWAP whose anchor is no longer than the bar, a long
    ///   average over 1000 bars, are the plain cases.
    /// * Where the window starts a bar after a turn, the first period is cut short
    ///   and a VWAP holds nothing in it (`studies.rs`, `vwap`). A rule that is
    ///   blind there and not at a turn is let through, `partial`: it fires when the
    ///   window is not in that part of the period, and says nothing in it
    ///   (`evaluate` and `preview` say `judgeable: false` then).
    pub fn alert_check(&self, timeframe: Option<Interval>) -> Result<Vec<Partial>, RuleError> {
        for row in &self.rows {
            row.check_running_totals()?;
        }
        let Some(timeframe) = timeframe else { return Ok(Vec::new()) };
        if self.studies().is_empty() {
            return Ok(Vec::new());
        }
        // A window that starts on a turn: blind there, blind for good.
        let candles = window(timeframe, timeframe.align(turn()));
        let studies = self.compute(&candles, &StudyInputs::default());
        if let Some((row, source)) = self.blind(&candles, &studies).into_iter().next() {
            return fail(
                if source.starts_with("vwap:") { "this VWAP anchor needs shorter bars than this timeframe" } else { "this line needs more history than an alert reads at this timeframe" },
                &row,
            );
        }
        // A window that starts a bar after a turn (of the year, then of the third quarter, so a
        // quarter of 92 days): the first period is the longest there is, and cut short.
        let mut partial: Vec<Partial> = Vec::new();
        for base in [turn(), utc(2024, 6, 1)] {
            let candles = window(timeframe, timeframe.end(timeframe.align(base)));
            let studies = self.compute(&candles, &StudyInputs::default());
            for (row, line) in self.blind(&candles, &studies) {
                if !partial.iter().any(|p| p.row == row && p.line == line) {
                    let period = self.rows.iter().flat_map(Row::sources).find(|s| s.text() == line).map_or("window", Source::period);
                    partial.push(Partial { row, line, period });
                }
            }
        }
        Ok(partial)
    }

    /// The rows that read a line that does not hold what the row needs over the
    /// newest `candles` (and the studies worked out on them): `(row, line)` each.
    /// What a row needs is [`Row::needs`], the newest bars each side of a cross,
    /// the bars a rise runs over, and so on; a line that holds none at all
    /// is the plain case. Such a row cannot fire now, and an alert on it would
    /// sit silent. No bars, nothing blind.
    pub fn blind(&self, candles: &[Candle], studies: &[ComputedStudy]) -> Vec<(String, String)> {
        if candles.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for row in &self.rows {
            let (own, other) = row.needs();
            for (i, source) in row.sources().enumerate().filter(|(_, s)| matches!(s, Source::Line(..))) {
                let need = if i == 0 { own } else { other };
                if series(source, candles, studies).is_ok_and(|values| values.iter().rev().take_while(|v| v.is_some()).count() < need) {
                    out.push((row.text(), source.text()));
                }
            }
        }
        out
    }
}

/// Delta comes only from real buy and sell figures (the owner's decision), and
/// the chart's studies hold no value on a bar with no taker buys. A rule asks
/// more of a running total (CVD, the volume delta's cumulative view): it holds
/// none from that bar until it next starts from 0 at its anchor, where the chart
/// draws on from what it knows, as a level weighed against such a total would
/// not mean what the rule says. [`Rule::blind`] then names it and it cannot fire.
fn drop_estimates(study: &mut ComputedStudy, spec: &StudySpec, candles: &[Candle]) {
    // Whether it adds up, and the place in the VWAP anchors it starts again on.
    let (total, anchor) = match spec.kind {
        StudyKind::VolumeDelta => (input(spec, 0) == 1.0, None),
        StudyKind::Cvd => (true, (input(spec, 0) as usize).min(5).checked_sub(1)),
        _ => return,
    };
    let (mut estimated, mut period) = (false, None);
    let unknown: Vec<bool> = candles
        .iter()
        .map(|c| {
            let now = anchor.map(|a| anchor_period(c.open_time, a));
            let carried = total && estimated && now == period;
            estimated = carried || !c.taker_buy.is_some_and(f64::is_finite);
            period = now;
            estimated
        })
        .collect();
    if !unknown.contains(&true) {
        return;
    }
    for line in &mut study.lines {
        for (value, _) in line.values.iter_mut().zip(&unknown).filter(|(_, unknown)| **unknown) {
            *value = None;
        }
    }
    // The CVD's average is made of the total: worked out again from what is left
    // of it, so that no estimate of an earlier period is carried into a later one.
    let Some(sums) = study.lines.iter().find(|l| l.key == "cvd").map(|l| l.values.clone()) else { return };
    for line in study.lines.iter_mut().filter(|l| l.key == "ema") {
        line.values = ema(&sums, input(spec, 2) as usize);
    }
}

/// A rule let through as an alert that holds nothing over a part of each of
/// some period: `row` reads `line`, and the alert is silent while the window is
/// in that part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Partial {
    pub row: String,
    pub line: String,
    /// The period it is cut short in: day, week, month, quarter or year; `window` for a
    /// line that is not anchored to one.
    pub period: &'static str,
}

impl Partial {
    /// Said to the one who sets the alert.
    pub fn reason(&self) -> String {
        format!("this line has no value for part of each {}; the alert stays silent then", self.period)
    }
}

/// The turn of the year: 1 January 2024, a Monday, so also of the quarter, the
/// month, the week and the day. A window that starts here holds each period whole.
fn turn() -> i64 {
    utc(2024, 0, 1)
}

/// [`EVAL_BARS`] bars of `timeframe` from `start`, with volume, so a line that can
/// be worked out is.
fn window(timeframe: Interval, start: i64) -> Vec<Candle> {
    let mut at = start;
    (0..EVAL_BARS)
        .map(|i| {
            let wobble = (i % 7) as f64;
            let c = Candle { open_time: at, open: 100.0 + wobble, high: 103.0 + wobble, low: 98.0 + wobble, close: 101.0 + wobble, volume: 10.0 + wobble, taker_buy: Some(6.0), quote_volume: None };
            at = timeframe.end(at);
            c
        })
        .collect()
}

/// A source's values, one a bar.
fn series(source: &Source, candles: &[Candle], studies: &[ComputedStudy]) -> Result<Series, RuleError> {
    let field = |f: fn(&Candle) -> f64| -> Series { candles.iter().map(|c| Some(f(c))).collect() };
    Ok(match source {
        Source::Field(Field::Open) => field(|c| c.open),
        Source::Field(Field::High) => field(|c| c.high),
        Source::Field(Field::Low) => field(|c| c.low),
        Source::Field(Field::Close) => field(|c| c.close),
        Source::Field(Field::Volume) => field(|c| c.volume),
        Source::Field(Field::Quote) => field(|c| c.quote_volume.unwrap_or(c.volume * c.close)),
        Source::Line(spec, key) => {
            let id = spec.id();
            let Some(study) = studies.iter().find(|s| s.id == id) else { return fail("its study is not worked out", &id) };
            let Some(line) = study.lines.iter().find(|l| l.key == key.as_str()) else { return fail("the study has no such line", &source.text()) };
            // Lines drawn ahead of the bars (the cloud's leading spans) run past the last one.
            let mut values = line.values.clone();
            values.resize(candles.len(), None);
            values
        }
    })
}

fn level(l: &Level, candles: &[Candle], studies: &[ComputedStudy]) -> Result<Series, RuleError> {
    match l {
        Level::Value(v) => Ok(vec![Some(*v); candles.len()]),
        Level::Source(s) => series(s, candles, studies),
    }
}

/// 1 above, -1 below, 0 touching: within a few parts in a billion of each other,
/// so the hair a smoothed line rounds to neither moves nor hides a cross.
fn side(a: f64, b: f64) -> i8 {
    let tolerance = 1e-9 * a.abs().max(b.abs());
    if a - b > tolerance {
        1
    } else if b - a > tolerance {
        -1
    } else {
        0
    }
}

/// The bars `a` crosses `b` on, going up or down: from the other side, or from
/// touching. Upstream's crosses, which treat two lines within 1e-9 of their size as
/// touching ([`side`]); `indicators::cross_over`, which Frost scripts and the chart's
/// own crosses use, is strict. So two lines a hair apart can cross for a rule and not
/// for a Frost script: kept as upstream has it, so the two engines stay alike.
fn crosses(a: &Series, b: &Series, up: bool) -> Vec<bool> {
    let both = |i: usize| a[i].zip(b[i]).map(|(x, y)| side(x, y));
    (0..a.len())
        .map(|i| i > 0 && matches!((both(i - 1), both(i)), (Some(was), Some(is)) if if up { was <= 0 && is > 0 } else { was >= 0 && is < 0 }))
        .collect()
}

/// `a` against `b` bar by bar, where both hold a value.
fn each(a: &Series, b: &Series, f: impl Fn(f64, f64) -> bool) -> Vec<bool> {
    a.iter().zip(b).map(|(x, y)| matches!((x, y), (Some(x), Some(y)) if f(*x, *y))).collect()
}

impl Row {
    fn evaluate(&self, candles: &[Candle], studies: &[ComputedStudy]) -> Result<Vec<bool>, RuleError> {
        let n = candles.len();
        let a = series(&self.source, candles, studies)?;
        let against = |t: &Option<Target>| -> Result<Series, RuleError> {
            match t {
                Some(Target::Level(l)) => level(l, candles, studies),
                Some(Target::Average(k, len)) => {
                    // The average up to the bar before, so this bar's own value is not in it.
                    let avg = sma(&a, *len);
                    Ok((0..n).map(|i| if i == 0 { None } else { avg[i - 1].map(|v| v * k) }).collect())
                }
                _ => Ok(vec![None; n]),
            }
        };
        Ok(match (&self.op, &self.target) {
            (Op::CrossingUp, t) => crosses(&a, &against(t)?, true),
            (Op::CrossingDown, t) => crosses(&a, &against(t)?, false),
            (Op::Crossing, t) => {
                let b = against(t)?;
                crosses(&a, &b, true).into_iter().zip(crosses(&a, &b, false)).map(|(u, d)| u || d).collect()
            }
            (Op::Greater, t) => each(&a, &against(t)?, |x, y| x > y),
            (Op::Less, t) => each(&a, &against(t)?, |x, y| x < y),
            (Op::Entering | Op::Exiting, Some(Target::Channel(lo, hi))) => {
                let (lo, hi) = (level(lo, candles, studies)?, level(hi, candles, studies)?);
                let inside = |i: usize| -> Option<bool> {
                    let (x, p, q) = (a[i]?, lo[i]?, hi[i]?);
                    let (lo, hi) = if p < q { (p, q) } else { (q, p) };
                    Some(x >= lo && x <= hi)
                };
                let entering = self.op == Op::Entering;
                (0..n).map(|i| i > 0 && matches!((inside(i - 1), inside(i)), (Some(was), Some(is)) if was != is && is == entering)).collect()
            }
            (Op::MovingUp(len) | Op::MovingDown(len), Some(Target::Percent(pct))) => {
                let up = matches!(self.op, Op::MovingUp(_));
                (0..n)
                    .map(|i| {
                        let (Some(now), Some(Some(then))) = (a[i], i.checked_sub(*len).map(|j| a[j])) else { return false };
                        let base = if then < 0.0 { -then } else { then };
                        base > 0.0 && (if up { now - then } else { then - now }) / base * 100.0 >= *pct
                    })
                    .collect()
            }
            (Op::Rising | Op::Falling, Some(Target::Bars(bars))) => {
                let up = self.op == Op::Rising;
                (0..n).map(|i| i >= *bars && (i - bars..i).all(|j| matches!((a[j], a[j + 1]), (Some(x), Some(y)) if (up && y > x) || (!up && y < x)))).collect()
            }
            (Op::Divergence(d), _) => divergence(&a, candles, *d),
            _ => vec![false; n],
        })
    }
}

/// Each pivot of the line against the one before it, if near enough, and price at
/// the same two bars: told on the bar the later pivot is known.
fn divergence(line: &Series, candles: &[Candle], d: Divergence) -> Vec<bool> {
    let mut out = vec![false; candles.len()];
    let pivots: Vec<Pivot> = if d.bullish { pivot_lows(line, d.left, d.right) } else { pivot_highs(line, d.left, d.right) };
    let price = |i: usize| if d.bullish { candles[i].low } else { candles[i].high };
    for pair in pivots.windows(2) {
        let (before, now) = (pair[0], pair[1]);
        if now.index - before.index > d.span {
            continue;
        }
        // The line's extreme further on, price's not; or, hidden, the other way round.
        let line_further = if d.bullish { now.value < before.value } else { now.value > before.value };
        let price_further = if d.bullish { price(now.index) < price(before.index) } else { price(now.index) > price(before.index) };
        let price_back = if d.bullish { price(now.index) > price(before.index) } else { price(now.index) < price(before.index) };
        let line_back = if d.bullish { now.value > before.value } else { now.value < before.value };
        let found = if d.hidden { line_further && price_back } else { price_further && line_back };
        if found {
            out[now.confirmed_at] = true;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{candles_from_closes, synthetic_closes};
    use crate::studies::compute_study;
    use crate::format::plain;

    fn fires(text: &str, candles: &[Candle]) -> Vec<bool> {
        let rule = Rule::parse(text).unwrap();
        rule.evaluate(candles, &rule.compute(candles, &StudyInputs::default())).unwrap()
    }

    fn bars_from(closes: &[f64]) -> Vec<Candle> {
        candles_from_closes(closes, 10.0)
    }

    #[test]
    fn writes_equal_rules_the_same() {
        let a = Rule::parse("volume greater 2x20 & rsi:14/rsi  crossing_down 30.0").unwrap();
        let b = Rule::parse("rsi:14/rsi crossing_down 30 & volume greater 2x20").unwrap();
        assert_eq!(a.to_text(), b.to_text());
        assert_eq!(a.to_text(), "rsi:14/rsi crossing_down 30 & volume greater 2x20");
        // Inputs left out are the study's defaults, written in full.
        assert_eq!(Rule::parse("macd/signal crossing 0").unwrap().to_text(), "macd:12:26:9/signal crossing 0");
        assert_eq!(Rule::parse("rsi:14/rsi less 30 | rsi:14/rsi less 30").unwrap().to_text(), "rsi:14/rsi less 30");
        // What it writes reads back as itself.
        for text in ["rsi:14/rsi exiting 30..70", "close moving_up:12 5", "macd:12:26:9/histogram rising 3", "rsi:14/rsi hidden_bear_div 5:3:60", "close entering bb:20:2/lower..bb:20:2/upper", "close greater ema:200/ema | quote greater 1000000"] {
            assert_eq!(Rule::parse(text).unwrap().to_text(), text);
        }
    }

    #[test]
    fn names_itself_as_a_reader_would() {
        let name = |text: &str| Rule::parse(text).unwrap().describe();
        assert_eq!(name("rsi:14/rsi crossing_down 30"), "RSI 14 Crossing Down 30");
        assert_eq!(name("ema:21/ema crossing_up ema:50/ema"), "EMA 21 Crossing Up EMA 50");
        assert_eq!(name("macd/signal crossing 0"), "MACD 12 26 9 Signal Crossing 0");
        assert_eq!(name("stochrsi/k greater 80"), "Stoch RSI 14 14 3 3 %K Greater Than 80");
        assert_eq!(name("volume greater 2x20 & close rising 1"), "Volume Greater Than 2× average of 20 and Close Rising for 1 bar");
        assert_eq!(name("close entering bb:20:2/lower..bb:20:2/upper"), "Close Entering BB 20 2 Lower – BB 20 2 Upper");
        assert_eq!(name("close moving_up:12 5 | quote greater 1000000"), "Close Moving Up 5% in 12 bars or Quote Volume Greater Than 1000000");
        assert_eq!(name("rsi:14/rsi hidden_bull_div 5:5:60"), "RSI 14 Hidden Bullish Divergence");
    }

    #[test]
    fn refuses_what_it_cannot_weigh() {
        for text in [
            "",
            "rsi:14/rsi crossing",
            "rsi:14/rsi crossing 30 extra",
            "price greater 3",
            "rsi:0/rsi less 30",
            "rsi:14/rsi above 30",
            "rsi:14/rsi exiting 30",
            "close moving_up 5",
            "close moving_up:12 -5",
            "close rising 0",
            "close bull_div 5:5:60",
            "rsi:14/rsi bull_div 5:5",
            "rsi:14/rsi bull_div 0:5:60",
            "volume greater 0x20",
            "moon/x greater 1",
            "funding/funding greater 1",
            "vpvr/poc greater 1",
            "keylevels/x greater 1",
            "rsi:14:9/rsi less 30",
            "rsi:14/nope less 30",
            "cvd/ema greater 0",
            "ichimoku/lagging greater 1",
            "vwap:0:1:0:0:0:-5/vwap greater 1",
            "oi/close greater 1",
            "close greater 1 & close less 2 | close less 3",
            "close greater 1 & close greater 2 & close greater 3 & close greater 4 & close greater 5",
        ] {
            assert!(Rule::parse(text).is_err(), "{text:?} was taken");
        }
    }

    #[test]
    fn reads_the_lines_the_chart_draws() {
        let candles = bars_from(&synthetic_closes(300, 100.0));
        let rule = Rule::parse("ema:9/ema crossing_up ema:21/ema").unwrap();
        let got = rule.evaluate(&candles, &rule.compute(&candles, &StudyInputs::default())).unwrap();
        let (fast, slow) = (compute_study(&rule.studies()[0], &candles), compute_study(&rule.studies()[1], &candles));
        let want: Vec<bool> = crate::indicators::cross_over(&fast.lines[0].values, &slow.lines[0].values).into_iter().map(|b| b == Some(true)).collect();
        assert_eq!(got, want);
        assert!(got.iter().any(|b| *b), "the series should cross");
        assert_eq!(rule.studies().len(), 2);
    }

    #[test]
    fn a_missing_line_is_an_error_not_silence() {
        let candles = bars_from(&synthetic_closes(50, 100.0));
        assert_eq!(Rule::parse("rsi:14/nope less 30").unwrap_err().what, "the study has no such line");
        let rule = Rule::parse("rsi:14/rsi less 30").unwrap();
        assert!(rule.evaluate(&candles, &[]).is_err());
    }

    #[test]
    fn crossing_a_number_and_holding_past_it() {
        let candles = bars_from(&[11.0, 12.0, 9.0, 8.0, 11.0]);
        assert_eq!(fires("close crossing_down 10", &candles), [false, false, true, false, false]);
        assert_eq!(fires("close crossing_up 10", &candles), [false, false, false, false, true]);
        assert_eq!(fires("close crossing 10", &candles), [false, false, true, false, true]);
        assert_eq!(fires("close less 10", &candles), [false, false, true, true, false]);
        // As the chart's own crosses: from the level itself, leaving it is a cross.
        assert_eq!(fires("close crossing_up 10", &bars_from(&[12.0, 10.0, 12.0])), [false, false, true]);
    }

    #[test]
    fn rows_join_all_or_any() {
        let candles = bars_from(&[10.0, 12.0, 9.0, 8.0, 11.0]);
        assert_eq!(fires("close less 10 & close less 8.5", &candles), [false, false, false, true, false]);
        assert_eq!(fires("close less 9 | close greater 11", &candles), [false, true, false, true, false]);
    }

    #[test]
    fn channels_either_way_round() {
        let candles = bars_from(&[50.0, 75.0, 60.0, 65.0, 20.0, 40.0]);
        assert_eq!(fires("close exiting 30..70", &candles), [false, true, false, false, true, false]);
        assert_eq!(fires("close entering 70..30", &candles), [false, false, true, false, false, true]);
    }

    #[test]
    fn volume_against_the_average_before_it() {
        let mut candles = bars_from(&[10.0; 8]);
        candles[6].volume = 25.0;
        candles[7].volume = 30.0;
        // Bar 6: 25 against twice 10. Bar 7: the average of bars 2..=6 is 13, twice that 26.
        assert_eq!(fires("volume greater 2x5", &candles), [false, false, false, false, false, false, true, true]);
        // Before five bars there is no average to weigh against.
        assert!(!fires("volume greater 0.5x5", &candles)[4]);
        assert!(fires("volume greater 0.5x5", &candles)[5]);
    }

    #[test]
    fn quote_volume_falls_back_to_price_times_volume() {
        let mut candles = bars_from(&[100.0, 100.0]);
        candles[0].quote_volume = None;
        assert_eq!(fires("quote greater 999", &candles), [true, true]);
        assert_eq!(fires("quote greater 1000", &candles), [false, false]);
    }

    #[test]
    fn moves_and_rises() {
        let candles = bars_from(&[100.0, 101.0, 102.0, 106.0, 105.0, 99.0]);
        assert_eq!(fires("close moving_up:3 5", &candles), [false, false, false, true, false, false]);
        assert_eq!(fires("close moving_down:2 5", &candles), [false, false, false, false, false, true]);
        assert_eq!(fires("close rising 3", &candles), [false, false, false, true, false, false]);
        assert_eq!(fires("close falling 2", &candles), [false, false, false, false, false, true]);
    }

    /// Price makes a lower low while the line makes a higher one: bars 2 and 6 are
    /// the line's lows, 6 known at bar 7 with one bar on the right.
    #[test]
    fn divergence_at_the_bar_the_second_pivot_is_known() {
        let lows = [10.0, 9.0, 8.0, 9.0, 9.5, 8.5, 7.0, 8.0, 9.0];
        let line = [50.0, 40.0, 30.0, 40.0, 45.0, 38.0, 35.0, 42.0, 48.0];
        let candles: Vec<Candle> = lows.iter().enumerate().map(|(i, &l)| Candle { open_time: i as i64, open: l + 1.0, high: l + 2.0, low: l, close: l + 1.0, volume: 1.0, quote_volume: None, taker_buy: None }).collect();
        let study = |values: &[f64]| {
            let spec = parse_studies("rsi:14", 1).pop().unwrap();
            let mut s = compute_study(&spec, &candles);
            s.lines[0].values = values.iter().map(|v| Some(*v)).collect();
            s
        };
        let rule = |text: &str| Rule::parse(text).unwrap().evaluate(&candles, &[study(&line)]).unwrap();
        let at = |v: Vec<bool>| v.iter().enumerate().filter(|(_, b)| **b).map(|(i, _)| i).collect::<Vec<_>>();
        assert_eq!(at(rule("rsi:14/rsi bull_div 1:1:10")), [7]);
        assert_eq!(at(rule("rsi:14/rsi hidden_bull_div 1:1:10")), Vec::<usize>::new());
        // Too far apart to be compared.
        assert_eq!(at(rule("rsi:14/rsi bull_div 1:1:3")), Vec::<usize>::new());
        // The line falling to a lower low while price holds a higher one is the hidden kind.
        let hidden = [50.0, 40.0, 35.0, 40.0, 45.0, 38.0, 30.0, 42.0, 48.0];
        let lows_up: Vec<Candle> = candles.iter().enumerate().map(|(i, c)| Candle { low: if i == 6 { 8.5 } else { c.low }, ..*c }).collect();
        let got = Rule::parse("rsi:14/rsi hidden_bull_div 1:1:10").unwrap().evaluate(&lows_up, &[study(&hidden)]).unwrap();
        assert_eq!(at(got), [7]);
    }

    /// Hourly bars with volume and buyers that vary.
    fn market(n: usize) -> Vec<Candle> {
        let closes = synthetic_closes(n, 100.0);
        closes
            .iter()
            .enumerate()
            .map(|(i, &c)| {
                let open = if i == 0 { c } else { closes[i - 1] };
                let volume = 10.0 + (i % 7) as f64 * 3.0;
                Candle { open_time: i as i64 * crate::time::HOUR, open, high: open.max(c) + 0.7, low: open.min(c) - 0.7, close: c, volume, quote_volume: None, taker_buy: Some(volume * (0.3 + (i % 5) as f64 * 0.1)) }
            })
            .collect()
    }

    /// Every study a rule may read, at its defaults and with the inputs that add lines.
    fn readable() -> Vec<StudySpec> {
        let studies = parse_studies("ema,sma,bb,keltner,ichimoku,rsi,stochrsi,macd,atr,volumedelta,volumedelta:1,cvd,cvd:1:1:5,vwap,vwap:0:1:2:3,vwap:0:1:0:0:0:3:1:0:2:0", 32);
        assert_eq!(studies.len(), 16);
        studies
    }

    #[test]
    fn every_allowed_study_has_lines_a_rule_reads() {
        let candles = market(300);
        let mut kinds = Vec::new();
        for spec in readable() {
            assert!(allowed(spec.kind));
            kinds.push(spec.kind.as_str());
            for line in compute_study(&spec, &candles).lines {
                let text = format!("{}/{} greater -1000000000", spec.id(), line.key);
                match Rule::parse(&text) {
                    Ok(_) => assert!(fires(&text, &candles).iter().any(|b| *b), "{text} never holds"),
                    Err(e) => assert_eq!((spec.kind, line.key, e.what), (StudyKind::Ichimoku, "lagging", "this line looks ahead of its bar")),
                }
            }
        }
        kinds.dedup();
        assert_eq!(kinds, ["ema", "sma", "bb", "keltner", "ichimoku", "rsi", "stochrsi", "macd", "atr", "volumedelta", "cvd", "vwap"]);
        assert_eq!(crate::studies::STUDIES.iter().filter(|d| allowed(d.kind)).count(), 12);
    }

    /// The look back shows what was told live: a bar is weighed the same with the
    /// later bars there or not.
    #[test]
    fn no_line_a_rule_reads_looks_ahead() {
        let candles = market(200);
        let mut rules = Vec::new();
        for spec in readable() {
            for line in compute_study(&spec, &candles).lines {
                let source = format!("{}/{}", spec.id(), line.key);
                if source != "ichimoku:9:26:52:26/lagging" {
                    rules.push(Rule::parse(&format!("close crossing {source}")).unwrap());
                    rules.push(Rule::parse(&format!("{source} rising 2")).unwrap());
                }
            }
        }
        rules.push(Rule::parse("rsi:14/rsi bull_div 3:3:60").unwrap());
        for rule in rules {
            let whole = rule.evaluate(&candles, &rule.compute(&candles, &StudyInputs::default())).unwrap();
            for n in [1, 34, 60, 101, 150, 199] {
                let head = &candles[..n];
                let got = rule.evaluate(head, &rule.compute(head, &StudyInputs::default())).unwrap();
                assert_eq!(got[..], whole[..n], "{} at {n}", rule.to_text());
            }
        }
    }

    #[test]
    fn inputs_at_their_bounds_do_not_break() {
        let candles = market(40);
        for def in crate::studies::STUDIES.iter().filter(|d| allowed(d.kind)) {
            for high in [false, true] {
                let inputs: Vec<String> = def.params.iter().map(|p| plain(if high { p.max } else { p.min })).collect();
                let id = std::iter::once(def.kind.as_str().to_string()).chain(inputs).collect::<Vec<_>>().join(":");
                let Some(spec) = parse_studies(&id, 1).pop() else { panic!("{id} does not read") };
                for bars in [&candles[..0], &candles[..1], &candles[..]] {
                    compute_study(&spec, bars);
                }
            }
        }
    }

    #[test]
    fn a_rule_from_its_rows_words() {
        let rule = Rule::from_rows(&[["volume", "greater", "2x20"], ["rsi/rsi", "crossing_down", "30.0"]], false).unwrap();
        assert_eq!(rule.to_text(), "rsi:14/rsi crossing_down 30 & volume greater 2x20");
        assert_eq!(rule.rows[1].tokens(), ["rsi:14/rsi", "crossing_down", "30"].map(String::from));
        assert!(!Rule::from_rows(&[["close", "greater", "1"]], true).unwrap().any, "one row is all of them");
        assert!(Rule::from_rows(&[], false).is_err());
        assert!(Rule::from_rows(&[["close", "greater", "1"]; 5], false).is_err());
        for bad in [["close greater", "1", ""], ["close", "greater 1", "2"], ["close", "greater", "1 & close less 2"], ["", "greater", "1"]] {
            assert!(Rule::from_rows(&[bad], false).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn three_flat_bars_of_k_do_not_move_its_cross_with_d() {
        let k = 99.944_984_091_595_12;
        let d = k + 1e-13;
        let a = vec![Some(99.9), Some(k), Some(98.17)];
        let b = vec![Some(97.6), Some(d), Some(99.35)];
        assert_eq!(crosses(&a, &b, false), [false, false, true]);
        assert_eq!(crosses(&vec![Some(1.0), Some(2.0)], &vec![Some(1.0), Some(1.0)], true), [false, true]);
    }

    fn alert_at(text: &str, timeframe: &str) -> Result<(), RuleError> {
        Rule::parse(text).unwrap().check_alert(Some(Interval::parse(timeframe).unwrap()))
    }

    fn partial_at(text: &str, timeframe: &str) -> Result<Vec<Partial>, RuleError> {
        Rule::parse(text).unwrap().alert_check(Some(Interval::parse(timeframe).unwrap()))
    }

    const SHORTER: &str = "this VWAP anchor needs shorter bars than this timeframe";
    const HISTORY: &str = "this line needs more history than an alert reads at this timeframe";

    /// 1000 bars hold a month at 1h and not at 15m, a year at 12h and not at 6h:
    /// a window that opens inside the period leaves the first one cut short, and the alert is
    /// told `partial`; a bar as long as the anchor holds nothing in any window, and is refused.
    #[test]
    fn a_vwap_is_refused_only_where_no_window_holds_it_and_partial_where_some_do_not() {
        // (anchor, period, refused at, partial at, whole at)
        let cases: [(&str, &str, &[&str], &[&str], &[&str]); 5] = [
            ("vwap:0", "day", &["1d", "1w", "1M"], &["1m"], &["5m", "15m", "1h", "12h"]),
            ("vwap:1", "week", &["1w", "1M"], &["1m", "5m"], &["15m", "1h", "4h", "1d"]),
            ("vwap:2", "month", &["1M"], &["1m", "5m", "15m"], &["1h", "4h", "12h", "1d", "1w"]),
            ("vwap:3", "year", &[], &["1m", "15m", "1h", "4h", "6h"], &["12h", "1d", "1w", "1M"]),
            ("vwap:4", "quarter", &[], &["1m", "15m", "1h"], &["4h", "1d", "1w", "1M"]),
        ];
        for (anchor, period, refused, partial, whole) in cases {
            let text = format!("close crossing_up {anchor}/vwap");
            let row = format!("close crossing_up {}:1:0:0/vwap", anchor);
            for tf in refused {
                let e = alert_at(&text, tf).expect_err(&format!("{text} at {tf} was taken"));
                assert_eq!((e.what, e.token), (SHORTER, row.clone()), "{text} at {tf}");
            }
            for tf in partial {
                let got = partial_at(&text, tf).unwrap_or_else(|e| panic!("{text} at {tf}: {e}"));
                assert_eq!(got, [Partial { row: row.clone(), line: format!("{}:1:0:0/vwap", anchor), period }], "{text} at {tf}");
                assert_eq!(got[0].reason(), format!("this line has no value for part of each {period}; the alert stays silent then"));
                assert!(alert_at(&text, tf).is_ok(), "{text} at {tf} is taken");
            }
            for tf in whole {
                assert_eq!(partial_at(&text, tf), Ok(Vec::new()), "{text} at {tf}");
            }
        }
        // Said by the row; lines that need no history are neither refused nor partial; without the timeframe nothing is.
        assert_eq!(partial_at("rsi:14/rsi less 30 & close crossing_up vwap:2/vwap", "15m").unwrap()[0].row, "close crossing_up vwap:2:1:0:0/vwap");
        assert_eq!(partial_at("rsi:14/rsi less 30 | close crossing_up ema:200/ema", "1m"), Ok(Vec::new()));
        assert_eq!(Rule::parse("close crossing_up vwap:2/vwap").unwrap().alert_check(None), Ok(Vec::new()));
        // Two partial rows are two entries, one each.
        let two = partial_at("close crossing_up vwap:0/vwap & close crossing_up vwap:2/vwap", "1m").unwrap();
        assert_eq!(two.iter().map(|p| p.period).collect::<Vec<_>>(), ["day", "month"]);
        // One that can never fire stays refused whatever else it holds.
        assert_eq!(partial_at("close crossing_up vwap:0/vwap & close crossing_up vwap:1/vwap", "1w").unwrap_err().what, SHORTER);
    }

    #[test]
    fn where_more_history_cannot_help_it_says_the_bars_are_too_long() {
        // The anchor is no longer than the bar; hide on daily bars and longer; the VWAP's own timeframe is as long as its anchor.
        for (text, tf) in [
            ("close crossing_up vwap:0/vwap", "1d"),
            ("close crossing_up vwap:1/vwap", "1w"),
            ("close crossing_up vwap:2/vwap", "1M"),
            ("close crossing_up vwap:3:1:0:0:0:0:0:1/vwap", "1d"),
            ("close crossing_up vwap:0:1:0:0:0:0:0:0:11/vwap", "1h"),
            ("close crossing_up vwap:1:1:0:0:0:0:0:0:12/vwap", "5m"),
        ] {
            let e = alert_at(text, tf).expect_err(&format!("{text} at {tf} was taken"));
            assert_eq!(e.what, SHORTER, "{text} at {tf}");
        }
        // With bars that fit, the same lines are taken.
        assert!(alert_at("close crossing_up vwap:3:1:0:0:0:0:0:1/vwap", "4h").is_ok());
        assert!(alert_at("close crossing_up vwap:0:1:0:0:0:0:0:0:6/vwap", "1m").is_ok(), "1h bars of a day, read at 1m");
        // Another line the window cannot hold says so in its own words.
        assert_eq!(alert_at("stochrsi:1000:1000:100:100/k greater 50", "1h").unwrap_err().what, HISTORY);
    }

    /// An EMA of 1000 over 1000 bars has one value: nothing to cross, rise or measure a move on.
    #[test]
    fn a_line_with_too_few_values_for_what_the_row_needs_is_refused() {
        // (rule, taken)
        let cases = [
            ("close crossing_up ema:1000/ema", false),
            ("close crossing_up ema:999/ema", true),
            ("ema:1000/ema crossing_down 0", false),
            ("ema:1000/ema greater 0", true),
            ("ema:1000/ema entering 0..1", false),
            ("ema:999/ema exiting 0..1", true),
            ("ema:998/ema rising 2", true),
            ("ema:998/ema rising 3", false),
            ("ema:999/ema falling 2", false),
            ("ema:999/ema moving_up:2 5", false),
            ("ema:998/ema moving_up:2 5", true),
            ("ema:999/ema greater 2x1", true),
            ("ema:1000/ema greater 2x1", false),
            ("ema:998/ema crossing_up 2x1", true),
            ("ema:999/ema crossing_up 2x1", false),
            ("close crossing_up ema:1000/ema | close greater 1", false),
        ];
        for tf in ["1m", "1h", "1d"] {
            for (text, taken) in cases {
                let got = alert_at(text, tf);
                assert_eq!(got.is_ok(), taken, "{text} at {tf}: {got:?}");
                if !taken {
                    let e = got.unwrap_err();
                    assert_eq!(e.what, HISTORY, "{text} at {tf}");
                    assert!(text.starts_with(&e.token) || text.contains(&e.token), "{text}: {}", e.token);
                }
            }
        }
        // Fields hold a value on every bar.
        assert!(alert_at("close rising 500", "1m").is_ok());
    }

    #[test]
    fn a_rule_names_the_lines_that_hold_too_little_at_the_newest_bars() {
        // Five bars: an EMA of 5 holds one value, a cross needs two.
        let rule = Rule::parse("ema:5/ema crossing_up 100").unwrap();
        let (five, six) = (bars_from(&[10.0; 5]), bars_from(&[10.0; 6]));
        assert_eq!(rule.blind(&five, &rule.compute(&five, &StudyInputs::default())), [("ema:5/ema crossing_up 100".to_string(), "ema:5/ema".to_string())]);
        assert!(rule.blind(&six, &rule.compute(&six, &StudyInputs::default())).is_empty());
        // The line it is weighed against is held to the same.
        let against = Rule::parse("close crossing_up ema:5/ema").unwrap();
        assert_eq!(against.blind(&five, &against.compute(&five, &StudyInputs::default())).len(), 1);
        assert!(against.blind(&six, &against.compute(&six, &StudyInputs::default())).is_empty());
        // A rise of 2 needs 3 values, a move of 2 needs 3, an average of 2 needs 3 (4 to cross).
        for (text, short, enough) in [("ema:5/ema rising 2", 6, 7), ("ema:5/ema moving_up:2 5", 6, 7), ("ema:5/ema greater 2x2", 6, 7), ("ema:5/ema crossing_up 2x2", 7, 8)] {
            let rule = Rule::parse(text).unwrap();
            for (n, blind) in [(short, true), (enough, false)] {
                let bars = bars_from(&vec![10.0; n]);
                assert_eq!(!rule.blind(&bars, &rule.compute(&bars, &StudyInputs::default())).is_empty(), blind, "{text} over {n} bars");
            }
        }
    }

    #[test]
    fn a_rule_names_the_lines_that_hold_nothing_over_the_bars_it_is_given() {
        // 1000 bars of 15 minutes from the 2nd of a month: a monthly VWAP holds nothing.
        let step = 15 * crate::time::MINUTE;
        let t0 = crate::time::utc(2024, 0, 2);
        let bars: Vec<Candle> = (0..EVAL_BARS as i64).map(|i| Candle { open_time: t0 + i * step, open: 10.0, high: 11.0, low: 9.0, close: 10.0, volume: 5.0, quote_volume: None, taker_buy: Some(2.0) }).collect();
        let rule = Rule::parse("rsi:14/rsi less 30 | close crossing_up vwap:2/vwap").unwrap();
        let studies = rule.compute(&bars, &StudyInputs::default());
        assert_eq!(rule.blind(&bars, &studies), [("close crossing_up vwap:2:1:0:0/vwap".to_string(), "vwap:2:1:0:0/vwap".to_string())]);
        let session = Rule::parse("close crossing_up vwap:0/vwap").unwrap();
        assert!(session.blind(&bars, &session.compute(&bars, &StudyInputs::default())).is_empty(), "a day holds");
        assert!(rule.blind(&[], &[]).is_empty(), "no bars, nothing blind");
    }

    #[test]
    fn minus_zero_is_zero_in_the_key() {
        for (minus, plain_zero) in [("close greater -0", "close greater 0"), ("close greater -0.0", "close greater 0"), ("close entering -0..5", "close entering 0..5")] {
            let (a, b) = (Rule::parse(minus).unwrap(), Rule::parse(plain_zero).unwrap());
            assert_eq!((a.to_text(), &a), (b.to_text(), &b), "{minus}");
        }
        assert_eq!(Rule::parse("close greater -0").unwrap().to_text(), "close greater 0");
        assert!(matches!(&Rule::parse("close less -0").unwrap().rows[0].target, Some(Target::Level(Level::Value(v))) if v.is_sign_positive()));
    }

    #[test]
    fn a_total_with_no_reset_is_refused_against_a_level() {
        let total = "no reset adds up";
        for text in [
            "cvd/cvd greater 0",
            "cvd/cvd less 1000",
            "cvd/cvd crossing 0",
            "cvd/cvd crossing_up 5000",
            "cvd/cvd entering -100..100",
            "cvd/cvd greater 2x20",
            "cvd/cvd moving_up:5 10",
            "volumedelta:1/cvd greater 0",
            "cvd:0:0:5/ema crossing_down 0",
            "cvd/cvd crossing_up close",
            "close crossing_up cvd/cvd",
            "close entering cvd/cvd..0",
            "cvd:0:1:0/cvd greater 0",
        ] {
            let e = Rule::parse(text).unwrap().check_alert(None).expect_err(&format!("{text} was taken"));
            assert!(e.what.contains(total) && e.what.contains("session or daily reset"), "{text}: {}", e.what);
        }
        for text in [
            "cvd/cvd rising 3",
            "cvd/cvd falling 2",
            "cvd:0:0:5/cvd bull_div 3:3:60",
            "volumedelta:1/cvd hidden_bear_div 3:3:60",
            "cvd:0:0:5/cvd crossing_up cvd:0:0:5/ema",
            "cvd/cvd crossing_down volumedelta:1/cvd",
            // A reset starts from 0 where the period turns: its level is the period's.
            "cvd:1/cvd greater 0",
            "cvd:2:0:5/ema crossing_down 0",
            "volumedelta/histogram greater 0",
            "close crossing_up ema:20/ema",
        ] {
            assert!(Rule::parse(text).unwrap().check_alert(None).is_ok(), "{text}");
        }
        // The same rule is still read (what upstream reads), only not taken as an alert.
        assert!(Rule::parse("cvd/cvd greater 0").is_ok());
    }

    /// `market` with no taker buys on the bars of `gaps`.
    fn gapped(n: usize, gaps: &[usize]) -> Vec<Candle> {
        let mut bars = market(n);
        for &i in gaps {
            bars[i].taker_buy = None;
        }
        bars
    }

    fn values(text: &str, candles: &[Candle]) -> Series {
        let rule = Rule::parse(&format!("{text} greater 0")).unwrap();
        series(&rule.rows[0].source, candles, &rule.compute(candles, &StudyInputs::default())).unwrap()
    }

    fn drawn(text: &str, candles: &[Candle]) -> Series {
        let rule = Rule::parse(&format!("{text} greater 0")).unwrap();
        series(&rule.rows[0].source, candles, &[compute_study(&rule.studies()[0], candles)]).unwrap()
    }

    fn is_blind(text: &str, candles: &[Candle]) -> bool {
        let rule = Rule::parse(text).unwrap();
        !rule.blind(candles, &rule.compute(candles, &StudyInputs::default())).is_empty()
    }

    const DELTA_LINES: [&str; 5] = ["volumedelta/histogram", "volumedelta:1/cvd", "cvd/cvd", "cvd:1:0:5/cvd", "cvd:1:0:5/ema"];

    #[test]
    fn a_rule_weighs_no_estimated_delta() {
        let mut none = market(100);
        none.iter_mut().for_each(|c| c.taker_buy = None);
        for line in DELTA_LINES {
            assert!(drawn(line, &none).iter().all(Option::is_none), "the chart draws no estimate either: {line}");
            assert!(values(line, &none).iter().all(Option::is_none), "{line}");
        }
        for text in ["volumedelta/histogram greater -1000000", "volumedelta:1/cvd rising 1", "cvd/cvd falling 1", "cvd:1/cvd greater -1000000", "close crossing_up cvd:1/cvd"] {
            assert!(is_blind(text, &none), "{text}");
            assert!(!fires(text, &none).contains(&true), "{text}");
        }
        // Bar by bar, only the bar without its buyers is lost; a figure that is not a number is no figure.
        let mut some = gapped(10, &[4]);
        some[7].taker_buy = Some(f64::NAN);
        let fired = fires("volumedelta/histogram greater -1000000", &some);
        assert_eq!(fired, (0..10).map(|i| i != 4 && i != 7).collect::<Vec<_>>());
        assert!(is_blind("volumedelta/histogram greater 0", &gapped(10, &[9])), "the newest bar unknown");
        assert!(!is_blind("volumedelta/histogram greater 0", &some));
        assert!(!is_blind("close greater 0", &none), "bar fields need no buyers");
    }

    #[test]
    fn delta_lines_are_as_drawn_where_every_bar_has_its_buyers() {
        let candles = market(300);
        for line in DELTA_LINES {
            assert_eq!(values(line, &candles), drawn(line, &candles), "{line}");
            assert!(!is_blind(&format!("{line} rising 2"), &candles), "{line}");
        }
    }

    #[test]
    fn a_total_that_never_resets_holds_nothing_from_its_first_unknown_bar() {
        let candles = gapped(100, &[40]);
        for line in ["cvd/cvd", "volumedelta:1/cvd"] {
            let (got, whole) = (values(line, &candles), drawn(line, &candles));
            assert_eq!(got[..40], whole[..40], "{line}");
            assert!(got[40..].iter().all(Option::is_none), "{line}");
            let rising = fires(&format!("{line} rising 1"), &candles);
            assert!(rising[..40].contains(&true) && !rising[40..].contains(&true), "{line}");
            assert!(is_blind(&format!("{line} rising 1"), &candles), "{line}");
        }
    }

    #[test]
    fn a_total_that_resets_is_weighed_again_in_the_next_period() {
        // Hourly bars from a midnight: bar 30 is in the second day, 48 opens the third.
        let candles = gapped(100, &[30]);
        let (got, whole) = (values("cvd:1/cvd", &candles), drawn("cvd:1/cvd", &candles));
        assert_eq!(got[..30], whole[..30]);
        assert!(got[30..48].iter().all(Option::is_none));
        assert_eq!(got[48..], whole[48..]);
        assert!(!is_blind("cvd:1/cvd greater 0", &candles));
        assert!(is_blind("cvd:1/cvd greater 0", &candles[..48]));
        // Its average starts afresh with it: nothing of the day before is carried on.
        let average = values("cvd:1:0:5/ema", &candles);
        assert_eq!(average[..30], drawn("cvd:1:0:5/ema", &candles)[..30]);
        assert!(average[30..52].iter().all(Option::is_none));
        let seed = got[48..=52].iter().map(|v| v.unwrap()).sum::<f64>() / 5.0;
        assert!((average[52].unwrap() - seed).abs() < 1e-9);
        // A day whose first bar is the unknown one is lost whole, and only that day.
        let got = values("cvd:1/cvd", &gapped(100, &[24]));
        assert!(got[24..48].iter().all(Option::is_none) && got[..24].iter().chain(&got[48..]).all(Option::is_some));
    }

    #[test]
    fn unknown_buyers_do_not_change_which_delta_rules_make_an_alert() {
        // Whether a rule makes an alert is a question of its timeframe, not of the data.
        for text in ["volumedelta/histogram greater 0", "cvd:1/cvd greater 0", "cvd/cvd rising 3", "volumedelta:1/cvd falling 2"] {
            assert_eq!(partial_at(text, "1h"), Ok(Vec::new()), "{text}");
        }
    }

    #[test]
    fn levels_that_do_not_write_back_as_themselves_are_refused() {
        for text in [
            "close greater 1e15",
            "close greater -1e15",
            "close greater 1e300",
            "close greater 1e-13",
            "close greater 0.0000000000001",
            "close entering 0..1e20",
            "close moving_up:3 0.0000000001",
            "close moving_up:3 1e-12",
            "close moving_up:3 1e16",
            "volume greater 1e-12x20",
            "volume greater 1e16x20",
        ] {
            assert!(Rule::parse(text).is_err(), "{text:?} was taken");
        }
        assert_eq!(Rule::parse("close greater 1e20").unwrap_err().what, "a level is under 1e15 and, unless 0, at least 1e-12");
        // What stays, and reads back as itself in the key.
        for text in ["close greater 999999999999999", "close greater -999999999999999", "close greater 0.000000000001", "close less 0", "close moving_up:3 0.000000001", "close moving_up:3 99999999999999", "volume greater 0.000000001x20", "close entering -123456789012345.5..123456789012345.5"] {
            let rule = Rule::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
            let again = Rule::parse(&rule.to_text()).unwrap_or_else(|e| panic!("{text} -> {}: {e}", rule.to_text()));
            assert_eq!((again.to_text(), &again), (rule.to_text(), &rule), "{text}");
        }
    }
}
