// Upstream bins/server/src/alert_watch.rs at a36e745 (AGPL-3.0): REARM, rearms and
// fires, verbatim. For rules_parity.rs only.
/// How far back from its level, as a share of it, the price must go before an
/// alert firing every time is armed again: a price wavering on the level does
/// not fire it over and over.
pub const REARM: f64 = 0.002;

/// Whether `cur` has gone far enough back from `level` to arm an alert of
/// `condition` again: below it for one that fires going up, above for one going
/// down, either side for a cross. The page follows the same rule.
pub fn rearms(condition: &str, level: f64, cur: f64) -> bool {
    let band = level.abs() * REARM;
    match condition {
        "greater" | "crossing_up" => cur <= level - band,
        "less" | "crossing_down" => cur >= level + band,
        "crossing" => (cur - level).abs() >= band,
        _ => false,
    }
}

/// Whether a move from `prev` to `cur` meets `condition` at `level`: the rule
/// the page follows. A cross needs a price on each
/// side, so the first price only arms it; reaching the level exactly counts.
pub fn fires(condition: &str, level: f64, prev: Option<f64>, cur: f64) -> bool {
    match condition {
        "greater" => cur > level,
        "less" => cur < level,
        "crossing_up" => prev.is_some_and(|p| p < level) && cur >= level,
        "crossing_down" => prev.is_some_and(|p| p > level) && cur <= level,
        "crossing" => prev.is_some_and(|p| (p < level && cur >= level) || (p > level && cur <= level)),
        _ => false,
    }
}

