// Upstream crates/core/src/indicators/cross.rs at 785009e (AGPL-3.0), verbatim up to
// its tests. For rules_parity.rs only.
//! `ta.crossover` / `ta.crossunder`. The previous bar must hold the strictly
//! opposite relationship, so two series that touch and separate produce nothing.
//! Two values a rounding apart are taken as touching: three equal bars of %K
//! average to a %D a hair off %K, and that hair must not move or hide a cross.
//! Warm-up yields `None` — "not judgeable" is not "no cross".

pub fn cross_over(a: &[Option<f64>], b: &[Option<f64>]) -> Vec<Option<bool>> {
    detect(a, b, true)
}

pub fn cross_under(a: &[Option<f64>], b: &[Option<f64>]) -> Vec<Option<bool>> {
    detect(a, b, false)
}

fn detect(a: &[Option<f64>], b: &[Option<f64>], up: bool) -> Vec<Option<bool>> {
    let n = a.len().max(b.len());
    let at = |s: &[Option<f64>], i: usize| s.get(i).copied().flatten();
    let mut out = vec![None; n];
    for i in 1..n {
        let (Some(a_now), Some(b_now), Some(a_prev), Some(b_prev)) = (at(a, i), at(b, i), at(a, i - 1), at(b, i - 1)) else {
            continue;
        };
        let (prev, now) = (side(a_prev, b_prev), side(a_now, b_now));
        out[i] = Some(if up { prev <= 0 && now > 0 } else { prev >= 0 && now < 0 });
    }
    out
}

/// 1 above, -1 below, 0 touching: within a few parts in a billion of each other.
fn side(a: f64, b: f64) -> i8 {
    let tol = 1e-9 * a.abs().max(b.abs());
    if a - b > tol {
        1
    } else if b - a > tol {
        -1
    } else {
        0
    }
}

