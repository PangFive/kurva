//! Shared Value Area calculation for all profiles (VPVR, FRVP, Session TPO,
//! TPO volume profile, footprint bars, and session profiles).
//!
//! Rule: start at the point of control (POC) and expand one row at a time toward
//! the immediate neighbour with more weight until the enclosed weight is at
//! least `share` of the total (e.g. `0.7` for 70%). Equal neighbours expand
//! upward.

/// Return the index of the heaviest row, breaking ties toward the middle of the
/// slice (used by TPO and session TPO profiles). Returns `0` for an empty slice.
pub fn poc_centered(weights: &[f64]) -> usize {
    if weights.is_empty() {
        return 0;
    }
    let mid = (weights.len() as f64 - 1.0) / 2.0;
    let mut poc = 0;
    let mut best = f64::NEG_INFINITY;
    for (i, &w) in weights.iter().enumerate() {
        let w = if w.is_finite() { w } else { 0.0 };
        if w > best || (w == best && (i as f64 - mid).abs() < (poc as f64 - mid).abs()) {
            best = w;
            poc = i;
        }
    }
    poc
}

/// Expand a value area from `poc` one row at a time toward the immediate
/// neighbour with more weight until at least `share` (`0.0..=1.0`, e.g. `0.7`
/// for 70%) of total positive weight is enclosed. Ties expand upward.
///
/// Returns `(low_index, high_index)` inclusive.
pub fn value_area(weights: &[f64], poc: usize, share: f64) -> (usize, usize) {
    let n = weights.len();
    if n == 0 {
        return (0, 0);
    }
    let poc = poc.min(n - 1);
    let share = if share.is_finite() { share.clamp(0.0, 1.0) } else { 0.7 };
    let weight = |i: usize| {
        let w = weights[i];
        if w.is_finite() && w > 0.0 { w } else { 0.0 }
    };
    let total: f64 = (0..n).map(weight).sum();
    if !(total > 0.0) {
        return (poc, poc);
    }
    let target = total * share;
    let eps = total * 1e-12;
    let (mut lo, mut hi) = (poc, poc);
    let mut acc = weight(poc);

    while acc + eps < target && (lo > 0 || hi + 1 < n) {
        let below = if lo > 0 { weight(lo - 1) } else { -1.0 };
        let above = if hi + 1 < n { weight(hi + 1) } else { -1.0 };
        if above >= below && hi + 1 < n {
            hi += 1;
            acc += above;
        } else if lo > 0 {
            lo -= 1;
            acc += below;
        } else {
            break;
        }
    }
    (lo, hi)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_rule_on_25_40_25_10_reaches_at_least_70_percent() {
        // Total = 100, target = 70, POC = index 1 (40).
        // Step 1: below = 25 (idx 0), above = 25 (idx 2) -> tie goes up to idx 2 -> acc = 65 (< 70).
        // Step 2: below = 25 (idx 0), above = 10 (idx 3) -> heavier side is below (idx 0) -> acc = 90 (>= 70).
        let rows = [25.0, 40.0, 25.0, 10.0];
        let poc = poc_centered(&rows);
        assert_eq!(poc, 1);
        assert_eq!(value_area(&rows, poc, 0.7), (0, 2));
    }

    #[test]
    fn expands_toward_heavier_side_until_at_least_target_and_handles_edge_cases() {
        // Total = 20, target = 14: POC 6 (idx 2) -> 5 (idx 1) = 11 -> 4 (idx 3) = 15 >= 14.
        assert_eq!(value_area(&[1.0, 5.0, 6.0, 4.0, 4.0], 2, 0.7), (1, 3));
        // Exact target on POC alone needs no expansion.
        assert_eq!(value_area(&[15.0, 70.0, 15.0], 1, 0.7), (1, 1));
        // Ties go upward.
        assert_eq!(value_area(&[10.0, 20.0, 10.0], 1, 0.7), (1, 2));
        // Full 100% covers all rows.
        assert_eq!(value_area(&[3.0, 3.0, 3.0], 1, 1.0), (0, 2));
        // Degenerate inputs.
        assert_eq!(value_area(&[], 0, 0.7), (0, 0));
        assert_eq!(value_area(&[0.0, 0.0, 0.0], 1, 0.7), (1, 1));
        assert_eq!(poc_centered(&[5.0, 5.0, 5.0, 5.0]), 1);
        assert_eq!(value_area(&[5.0, 5.0, 5.0, 5.0], 1, 0.7), (1, 3));
    }
}
