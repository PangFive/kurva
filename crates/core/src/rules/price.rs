//! Price alerts: a level the live price reaches, weighed on each tick.
//!
//! The five conditions, once or every time. One firing every time is armed
//! again once the price has gone back from the level ([`REARM`]), and fires no
//! sooner than [`EVERY_TIME_GAP_MS`] after the last. A cross that lands inside
//! that gap is not lost: it is held ([`PriceState::pending`]) and told at the
//! first tick after the gap, if the price is still beyond the level then. The
//! state is plain fields, for the caller to keep between ticks and across restarts.

/// How far back from its level, as a share of it, the price goes before an
/// alert firing every time is armed again: a price wavering on the level does
/// not fire it over and over.
pub const REARM: f64 = 0.002;
/// Firings of one alert every time are at least this far apart.
pub const EVERY_TIME_GAP_MS: i64 = 60_000;

/// The way a cross went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cross {
    Up,
    Down,
}

impl Cross {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
        }
    }

    /// Whether `cur` is still where the cross left it: at or above the level
    /// for one up, at or below it for one down.
    pub fn holds(self, level: f64, cur: f64) -> bool {
        match self {
            Self::Up => cur >= level,
            Self::Down => cur <= level,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PriceCondition {
    Crossing,
    CrossingUp,
    CrossingDown,
    Greater,
    Less,
}

const CONDITIONS: [(PriceCondition, &str); 5] = [
    (PriceCondition::Crossing, "crossing"),
    (PriceCondition::CrossingUp, "crossing_up"),
    (PriceCondition::CrossingDown, "crossing_down"),
    (PriceCondition::Greater, "greater"),
    (PriceCondition::Less, "less"),
];

impl PriceCondition {
    pub fn parse(s: &str) -> Option<Self> {
        CONDITIONS.iter().find(|(_, name)| *name == s).map(|(c, _)| *c)
    }

    pub fn as_str(self) -> &'static str {
        CONDITIONS.iter().find(|(c, _)| *c == self).map_or("", |(_, name)| name)
    }

    /// Whether a move from `prev` to `cur` fires at `level`. A cross needs a
    /// price on each side, so the first price seen (`prev` none) only arms it;
    /// reaching the level exactly counts.
    pub fn fires(self, level: f64, prev: Option<f64>, cur: f64) -> bool {
        let rose = prev.is_some_and(|p| p < level) && cur >= level;
        let fell = prev.is_some_and(|p| p > level) && cur <= level;
        match self {
            Self::Greater => cur > level,
            Self::Less => cur < level,
            Self::CrossingUp => rose,
            Self::CrossingDown => fell,
            Self::Crossing => rose || fell,
        }
    }

    /// The way a move from `prev` to `cur` crosses `level`, for the conditions
    /// that are crosses (`greater` and `less` are not). Fires exactly when
    /// [`Self::fires`] does, for those.
    pub fn cross(self, level: f64, prev: Option<f64>, cur: f64) -> Option<Cross> {
        if matches!(self, Self::Greater | Self::Less) {
            return None;
        }
        let rose = prev.is_some_and(|p| p < level) && cur >= level;
        let fell = prev.is_some_and(|p| p > level) && cur <= level;
        match self {
            Self::CrossingUp => rose.then_some(Cross::Up),
            Self::CrossingDown => fell.then_some(Cross::Down),
            _ if rose => Some(Cross::Up),
            _ if fell => Some(Cross::Down),
            _ => None,
        }
    }

    /// Whether `cur` has gone far enough back from `level` to arm an alert again:
    /// below it for one that fires going up, above for one going down, either
    /// side for a cross.
    pub fn rearms(self, level: f64, cur: f64) -> bool {
        let band = level.abs() * REARM;
        match self {
            Self::Greater | Self::CrossingUp => cur <= level - band,
            Self::Less | Self::CrossingDown => cur >= level + band,
            Self::Crossing => (cur - level).abs() >= band,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PriceAlert {
    pub condition: PriceCondition,
    pub level: f64,
    /// Every time, rather than once.
    pub repeat: bool,
}

/// What a price alert remembers between ticks. A new or edited alert, and one
/// started again, takes the default.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PriceState {
    /// The last price seen. Clear it when the watch has been away (a restart),
    /// so a cross is not told across the gap.
    pub last: Option<f64>,
    /// Whether it may fire; only one firing every time is ever not.
    pub armed: bool,
    /// When it last fired, epoch milliseconds.
    pub fired_at: Option<i64>,
    /// Fired once and finished.
    pub done: bool,
    /// A cross that landed inside the gap after the last firing, told at the
    /// first tick after it if the price is still beyond the level; dropped when
    /// the price goes back. Only a cross held back by the gap is ever kept, and
    /// only by an alert that fires every time: a once alert drops one it finds
    /// (a state carried over from an every-time alert edited to once).
    ///
    /// It is kept with the rest of the state, so it survives a restart: told
    /// after it, if the price is still beyond the level then. That is meant: the
    /// cross happened, and a restart is no reason to lose it.
    pub pending: Option<Cross>,
}

impl Default for PriceState {
    fn default() -> Self {
        Self { last: None, armed: true, fired_at: None, done: false, pending: None }
    }
}

impl PriceAlert {
    /// One tick at `price`, seen at `now` (epoch milliseconds): whether it fires.
    /// A price that is no price is passed over.
    pub fn step(&self, state: &mut PriceState, price: f64, now: i64) -> bool {
        // Only an every-time alert holds a cross back, so a once alert has none to tell.
        if !self.repeat {
            state.pending = None;
        }
        if state.done || !(price.is_finite() && price > 0.0) {
            return false;
        }
        let prev = state.last.replace(price);
        if !state.armed && self.condition.rearms(self.level, price) {
            state.armed = true;
        }
        // A cross held back stands while the price is still beyond the level.
        if state.pending.is_some_and(|held| !(state.armed && held.holds(self.level, price))) {
            state.pending = None;
        }
        let fires = self.condition.fires(self.level, prev, price);
        if !state.armed || !(fires || state.pending.is_some()) {
            return false;
        }
        // Too soon: not told now, and still armed. A cross is held for the first tick after the gap.
        if self.repeat && state.fired_at.is_some_and(|at| now.saturating_sub(at) < EVERY_TIME_GAP_MS) {
            if let Some(cross) = self.condition.cross(self.level, prev, price) {
                state.pending = Some(cross);
            }
            return false;
        }
        state.pending = None;
        state.fired_at = Some(now);
        if self.repeat {
            state.armed = false;
        } else {
            state.done = true;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::PriceCondition::*;
    use super::*;

    fn alert(condition: PriceCondition, level: f64, repeat: bool) -> PriceAlert {
        PriceAlert { condition, level, repeat }
    }

    /// The cases web/src/lib/alert-rules.test.ts holds the page's `fires` to.
    #[test]
    fn a_cross_needs_a_price_on_each_side_of_the_level() {
        assert!(!Crossing.fires(100.0, None, 101.0), "the first price only arms it");
        assert!(Crossing.fires(100.0, Some(99.0), 100.0), "reaching the level counts");
        assert!(Crossing.fires(100.0, Some(101.0), 99.5), "either way");
        assert!(!Crossing.fires(100.0, Some(101.0), 100.5));
        assert!(!CrossingUp.fires(100.0, Some(101.0), 99.0), "down is not up");
        assert!(CrossingUp.fires(100.0, Some(99.0), 101.0));
        assert!(!CrossingDown.fires(100.0, Some(99.0), 101.0));
        assert!(CrossingDown.fires(100.0, Some(100.2), 100.0));
    }

    #[test]
    fn greater_and_less_fire_on_any_price_past_the_level() {
        assert!(Greater.fires(100.0, None, 100.1) && !Greater.fires(100.0, None, 100.0));
        assert!(Less.fires(100.0, Some(101.0), 99.0) && !Less.fires(100.0, None, 100.0));
    }

    /// The page's `fires` (web/src/lib/alerts.ts, alert-rules.ts), over every
    /// pair of prices about the level.
    #[test]
    fn every_condition_answers_as_the_page_does() {
        let page = |c: &str, level: f64, prev: Option<f64>, cur: f64| match c {
            "greater" => cur > level,
            "less" => cur < level,
            "crossing_up" => prev.is_some_and(|p| p < level && cur >= level),
            "crossing_down" => prev.is_some_and(|p| p > level && cur <= level),
            "crossing" => prev.is_some_and(|p| (p < level && cur >= level) || (p > level && cur <= level)),
            other => panic!("{other}"),
        };
        let prices = [98.0, 99.999, 100.0, 100.001, 102.0];
        for (condition, name) in CONDITIONS {
            assert_eq!((PriceCondition::parse(name), condition.as_str()), (Some(condition), name));
            for prev in prices.map(Some).into_iter().chain([None]) {
                for cur in prices {
                    assert_eq!(condition.fires(100.0, prev, cur), page(name, 100.0, prev, cur), "{name} {prev:?} -> {cur}");
                }
            }
        }
        assert_eq!(PriceCondition::parse("above"), None);
    }

    #[test]
    fn armed_again_once_the_price_has_gone_back() {
        // 0.2% of 50 000 is 100.
        assert!(!CrossingUp.rearms(50_000.0, 49_950.0) && CrossingUp.rearms(50_000.0, 49_900.0), "below, by the band");
        assert!(!Greater.rearms(50_000.0, 50_500.0), "still above: not again");
        assert!(CrossingDown.rearms(50_000.0, 50_100.0) && !Less.rearms(50_000.0, 49_000.0));
        assert!(Crossing.rearms(50_000.0, 49_900.0) && Crossing.rearms(50_000.0, 50_100.0) && !Crossing.rearms(50_000.0, 50_040.0));
    }

    #[test]
    fn once_fires_once() {
        let a = alert(CrossingUp, 100.0, false);
        let mut s = PriceState::default();
        assert!(!a.step(&mut s, 99.0, 0));
        assert!(a.step(&mut s, 101.0, 1));
        assert_eq!((s.done, s.fired_at), (true, Some(1)));
        for (price, now) in [(90.0, 120_000), (110.0, 240_000)] {
            assert!(!a.step(&mut s, price, now));
        }
    }

    #[test]
    fn every_time_waits_for_the_move_back_and_the_gap() {
        let a = alert(Greater, 50_000.0, true);
        let mut s = PriceState::default();
        let t = 1_000_000;
        assert!(a.step(&mut s, 50_010.0, t), "fires");
        // No move back: not again however long it waits.
        assert!(!a.step(&mut s, 50_020.0, t + 600_000));
        // Back by less than 0.2%: still not.
        assert!(!a.step(&mut s, 49_950.0, t + 600_001));
        assert!(!s.armed);
        assert!(!a.step(&mut s, 50_030.0, t + 600_002));

        let mut s = PriceState::default();
        assert!(a.step(&mut s, 50_010.0, t));
        assert!(!a.step(&mut s, 49_900.0, t + 1_000), "the move back arms it, and does not fire it");
        assert!(s.armed);
        assert!(!a.step(&mut s, 50_010.0, t + 30_000), "inside the gap");
        assert!(!a.step(&mut s, 50_010.0, t + EVERY_TIME_GAP_MS - 1));
        assert!(a.step(&mut s, 50_010.0, t + EVERY_TIME_GAP_MS), "after it");
        assert_eq!((s.done, s.armed, s.fired_at), (false, false, Some(t + EVERY_TIME_GAP_MS)));
    }

    #[test]
    fn every_time_crossing_both_ways() {
        let a = alert(Crossing, 100.0, true);
        let mut s = PriceState::default();
        assert!(!a.step(&mut s, 99.0, 0));
        assert!(a.step(&mut s, 100.0, 1));
        // Wavering on the level: nothing, though each tick crosses.
        assert!(!a.step(&mut s, 99.9, 70_000) && !a.step(&mut s, 100.1, 71_000));
        // A move back through the level is itself the next cross.
        assert!(a.step(&mut s, 99.5, 72_000));
    }

    #[test]
    fn what_is_no_price_is_passed_over() {
        let a = alert(Less, 100.0, false);
        let mut s = PriceState::default();
        for bad in [f64::NAN, f64::INFINITY, 0.0, -1.0] {
            assert!(!a.step(&mut s, bad, 0));
        }
        assert_eq!(s, PriceState::default());
    }

    /// The review's trace: a real cross inside the 60 s gap is told after it.
    #[test]
    fn a_cross_inside_the_gap_is_told_when_it_ends_if_the_price_is_still_beyond() {
        let a = alert(CrossingUp, 100.0, true);
        let mut s = PriceState::default();
        assert!(!a.step(&mut s, 99.0, 0));
        assert!(a.step(&mut s, 100.1, 1_000), "fires");
        assert!(!a.step(&mut s, 99.7, 10_000) && s.armed, "back by the band: armed again");
        assert!(!a.step(&mut s, 100.3, 20_000), "a real cross, but inside the gap");
        assert_eq!(s.pending, Some(Cross::Up), "held");
        assert!(!a.step(&mut s, 100.4, 60_999), "the gap is not over");
        assert!(a.step(&mut s, 100.6, 61_000), "the first tick after it: told");
        assert_eq!((s.pending, s.armed, s.fired_at), (None, false, Some(61_000)));
        assert!(!a.step(&mut s, 100.7, 200_000), "once, not again");
    }

    #[test]
    fn a_held_cross_is_dropped_when_the_price_goes_back() {
        let a = alert(CrossingUp, 100.0, true);
        let mut s = PriceState::default();
        a.step(&mut s, 99.0, 0);
        assert!(a.step(&mut s, 100.1, 1_000));
        a.step(&mut s, 99.7, 10_000);
        a.step(&mut s, 100.3, 20_000);
        assert_eq!(s.pending, Some(Cross::Up));
        assert!(!a.step(&mut s, 99.8, 50_000));
        assert_eq!(s.pending, None, "went back: dropped");
        assert!(!a.step(&mut s, 99.9, 61_000), "still short of the level: nothing at the end of the gap");
        // A later cross is a new one, and told.
        assert!(a.step(&mut s, 100.6, 62_000));
    }

    #[test]
    fn a_held_cross_goes_the_way_it_crossed() {
        let a = alert(Crossing, 100.0, true);
        let mut s = PriceState::default();
        a.step(&mut s, 101.0, 0);
        assert!(a.step(&mut s, 99.0, 1_000), "down: fires");
        a.step(&mut s, 99.0, 2_000);
        assert!(!a.step(&mut s, 100.5, 3_000));
        assert_eq!(s.pending, Some(Cross::Up));
        // It rose through the level, so it is told while the price is up, whatever it did in between.
        assert!(a.step(&mut s, 100.2, 61_000));
        let mut s = PriceState::default();
        a.step(&mut s, 101.0, 0);
        assert!(a.step(&mut s, 99.0, 1_000));
        a.step(&mut s, 100.5, 3_000);
        assert_eq!(s.pending, Some(Cross::Up));
        // Back below: the held up is gone, and what is told is the fall, a cross of its own.
        assert!(a.step(&mut s, 99.5, 61_000));
        assert_eq!(s.pending, None);
    }

    #[test]
    fn greater_and_less_hold_nothing_back() {
        let a = alert(Greater, 50_000.0, true);
        let mut s = PriceState::default();
        assert!(a.step(&mut s, 50_010.0, 0));
        a.step(&mut s, 49_900.0, 1_000);
        assert!(!a.step(&mut s, 50_010.0, 30_000));
        assert_eq!(s.pending, None, "it is told when the gap is over, by the price alone");
        assert!(a.step(&mut s, 50_010.0, EVERY_TIME_GAP_MS));
    }

    /// A once alert whose state came from an every-time alert (edited to once) holds a
    /// cross: it must not fire on it, only on a cross of its own.
    #[test]
    fn a_once_alert_drops_a_cross_held_by_an_every_time_state() {
        let a = alert(CrossingUp, 100.0, false);
        let mut s = PriceState { last: None, armed: true, fired_at: Some(0), done: false, pending: Some(Cross::Up) };
        assert!(!a.step(&mut s, 100.4, 61_000), "no cross seen: nothing to tell");
        assert_eq!(s.pending, None);
        assert!(!a.step(&mut s, 100.5, 62_000));
        assert!(!s.done);
        // A cross of its own is still told.
        a.step(&mut s, 99.0, 63_000);
        assert!(a.step(&mut s, 101.0, 64_000));
        assert!(s.done);
        // A restart keeps a held cross of an every-time alert, which is told after it.
        let every = alert(CrossingUp, 100.0, true);
        let mut s = PriceState { last: None, armed: true, fired_at: Some(0), done: false, pending: Some(Cross::Up) };
        assert!(every.step(&mut s, 100.4, 61_000), "still beyond the level: told");
    }

    #[test]
    fn a_once_alert_holds_nothing() {
        let a = alert(CrossingUp, 100.0, false);
        let mut s = PriceState::default();
        a.step(&mut s, 99.0, 0);
        assert!(a.step(&mut s, 101.0, 1));
        assert_eq!(s.pending, None);
    }
}
