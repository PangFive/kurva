//! Parity tests proving `muara_render::wall_tracker` matches the reference
//! order-book wall tracker and row decoder on recorded market columns.

use muara_render::wall_tracker::{BookColumn, WallTracker};
use muara_render::walls::{Side, Wall};
use std::collections::{HashMap, HashSet};

struct Meta {
    step: f64,
    base: f64,
    range: f64,
}

struct FixtureCol {
    t: i64,
    live: bool,
    mid: f64,
    cells: Vec<(f64, f64)>,
}

struct ExpectedState {
    t: i64,
    walls: Vec<Wall>,
}

fn parse_wall_fixture(src: &str) -> (Meta, Vec<FixtureCol>, Vec<ExpectedState>, Vec<ExpectedState>) {
    let mut meta = Meta { step: 0.0, base: 0.0, range: 0.0 };
    let mut cols: Vec<FixtureCol> = Vec::new();
    let mut exp: Vec<ExpectedState> = Vec::new();
    let mut cold: Vec<ExpectedState> = Vec::new();
    let mut target_cold = false;

    for raw in src.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.split_whitespace();
        match it.next().unwrap_or("") {
            "meta" => {
                meta.step = it.next().unwrap().parse().unwrap();
                meta.base = it.next().unwrap().parse().unwrap();
                meta.range = it.next().unwrap().parse().unwrap();
            }
            "col" => {
                let t: i64 = it.next().unwrap().parse().unwrap();
                let live = it.next().unwrap() == "1";
                let mid: f64 = it.next().unwrap().parse().unwrap();
                cols.push(FixtureCol { t, live, mid, cells: Vec::new() });
            }
            "c" => {
                let foot: f64 = it.next().unwrap().parse().unwrap();
                let qty: f64 = it.next().unwrap().parse().unwrap();
                cols.last_mut().unwrap().cells.push((foot, qty));
            }
            "exp" => {
                target_cold = false;
                let t: i64 = it.next().unwrap().parse().unwrap();
                let n: usize = it.next().unwrap().parse().unwrap();
                exp.push(ExpectedState { t, walls: Vec::with_capacity(n) });
            }
            "cold" => {
                target_cold = true;
                let t: i64 = it.next().unwrap().parse().unwrap();
                let n: usize = it.next().unwrap().parse().unwrap();
                cold.push(ExpectedState { t, walls: Vec::with_capacity(n) });
            }
            "w" => {
                let side = match it.next().unwrap() {
                    "bid" => Side::Bid,
                    "ask" => Side::Ask,
                    other => panic!("unexpected side {other}"),
                };
                let price: f64 = it.next().unwrap().parse().unwrap();
                let usd: f64 = it.next().unwrap().parse().unwrap();
                let since: i64 = it.next().unwrap().parse().unwrap();
                let list = if target_cold { &mut cold } else { &mut exp };
                list.last_mut().unwrap().walls.push(Wall { side, price, usd, since });
            }
            other => panic!("unexpected tag {other}"),
        }
    }
    (meta, cols, exp, cold)
}

fn walls_match(actual: &[Wall], expected: &[Wall], max_rel_err: &mut f64) -> bool {
    if actual.len() != expected.len() {
        return false;
    }
    for (a, e) in actual.iter().zip(expected.iter()) {
        if a.side != e.side || (a.price - e.price).abs() > 1e-9 || a.since != e.since {
            return false;
        }
        let rel = (a.usd - e.usd).abs() / e.usd.abs().max(1.0);
        if rel > *max_rel_err {
            *max_rel_err = rel;
        }
        if rel > 1e-6 {
            return false;
        }
    }
    true
}

#[test]
fn wall_parity_full_95_columns_matches_reference_fixture() {
    let src = include_str!("fixtures/wall_parity.txt");
    let (meta, cols, exp, _) = parse_wall_fixture(src);
    assert_eq!(cols.len(), 95);
    assert_eq!(exp.len(), 95);

    let mut tracker = WallTracker::new();
    let mut max_rel_err = 0.0_f64;

    for (idx, (c, e)) in cols.iter().zip(exp.iter()).enumerate() {
        assert_eq!(c.t, e.t);
        // Exercise the USD-feed path (foot * qty -> back to coins) just like Muara's history feed.
        let cells: Vec<(f64, f64)> = c.cells.iter().map(|&(foot, qty)| (foot, (foot * qty) / foot)).collect();
        let col = BookColumn::from_cells(c.t, c.live, c.mid, meta.step, &cells);
        tracker.scan(&col, meta.base, meta.range);
        let got = tracker.current();
        assert!(
            walls_match(&got, &e.walls, &mut max_rel_err),
            "column {idx} (t={}, live={}) diverged:\n  got:      {got:?}\n  expected: {:?}",
            c.t,
            c.live,
            e.walls
        );
    }
    assert!(max_rel_err <= 1e-6, "max_rel_err={max_rel_err}");
}

#[test]
fn wall_parity_cold_start_live_only_35_columns_matches_reference_fixture() {
    let src = include_str!("fixtures/wall_parity.txt");
    let (meta, cols, _, cold) = parse_wall_fixture(src);
    let live_cols: Vec<&FixtureCol> = cols.iter().filter(|c| c.live).collect();
    assert_eq!(live_cols.len(), 35);
    assert_eq!(cold.len(), 35);

    let mut tracker = WallTracker::new();
    let mut counts = Vec::with_capacity(live_cols.len());
    let mut max_rel_err = 0.0_f64;

    for (idx, (c, e)) in live_cols.iter().zip(cold.iter()).enumerate() {
        assert_eq!(c.t, e.t);
        let col = BookColumn::from_cells(c.t, true, c.mid, meta.step, &c.cells);
        tracker.scan(&col, meta.base, meta.range);
        let got = tracker.current();
        counts.push(got.len());
        assert!(
            walls_match(&got, &e.walls, &mut max_rel_err),
            "cold column {idx} (t={}) diverged:\n  got:      {got:?}\n  expected: {:?}",
            c.t,
            e.walls
        );
    }
    assert_eq!(
        counts,
        vec![0, 0, 3, 4, 5, 7, 8, 8, 8, 8, 8, 9, 9, 9, 9, 7, 7, 7, 7, 7, 7, 7, 7, 6, 6, 6, 6, 6, 6, 6, 9, 9, 9, 9, 9]
    );
}

#[test]
fn wall_parity_negative_control_legacy_foot_need2_fails_many_columns() {
    // Reproduces the legacy foot-based, uniform need=2 scanner to prove the fixture catches regressions.
    #[derive(Clone)]
    struct Legacy {
        side: Side,
        price: f64,
        first: i64,
        seen: u32,
        missed: u32,
        usd: f64,
        shown: bool,
    }

    let src = include_str!("fixtures/wall_parity.txt");
    let (meta, cols, exp, _) = parse_wall_fixture(src);
    let mut tracked: HashMap<(Side, i64), Legacy> = HashMap::new();
    let mut differing = 0usize;

    for (c, e) in cols.iter().zip(exp.iter()) {
        let (lo, hi) = (c.mid * (1.0 - meta.range), c.mid * (1.0 + meta.range));
        let in_range: Vec<(i64, f64, f64)> = c
            .cells
            .iter()
            .filter(|&&(p, q)| p >= lo && p <= hi && q > 0.0)
            .map(|&(p, q)| ((p / meta.step).round() as i64, p, p * q))
            .collect();
        let mut near: Vec<f64> = in_range
            .iter()
            .filter(|&&(_, p, _)| (p / c.mid - 1.0).abs() <= 0.01)
            .map(|&(_, _, usd)| usd)
            .collect();
        near.sort_by(f64::total_cmp);
        let med = if near.is_empty() {
            f64::INFINITY
        } else if near.len() % 2 == 1 {
            near[near.len() / 2]
        } else {
            0.5 * (near[near.len() / 2 - 1] + near[near.len() / 2])
        };
        let mut top = [0.0_f64; 4];
        for &(_, _, usd) in &in_range {
            if usd > top[3] {
                let mut i = 3;
                while i > 0 && usd > top[i - 1] {
                    top[i] = top[i - 1];
                    i -= 1;
                }
                top[i] = usd;
            }
        }
        let threshold = meta.base.max((med * 6.0).min(top[3].max(1.5 * med)));
        let mut seen = HashSet::new();
        for &(k, price, usd) in &in_range {
            let side = if price < c.mid { Side::Bid } else { Side::Ask };
            let key = (side, k);
            let exists = tracked.contains_key(&key);
            if !(usd >= threshold || (exists && usd >= 0.6 * threshold)) {
                continue;
            }
            seen.insert(key);
            let w = tracked.entry(key).or_insert(Legacy { side, price, first: c.t, seen: 0, missed: 0, usd: 0.0, shown: false });
            w.seen += 1;
            w.missed = 0;
            w.usd = usd;
            if w.seen >= 2 {
                w.shown = true;
            }
        }
        tracked.retain(|key, w| {
            if seen.contains(key) {
                return true;
            }
            if w.price < lo || w.price > hi {
                return false;
            }
            w.missed += 1;
            w.missed < 2
        });
        let mut got: Vec<Wall> = tracked
            .values()
            .filter(|w| w.shown)
            .map(|w| Wall { side: w.side, price: w.price, usd: w.usd, since: w.first })
            .collect();
        got.sort_by(|a, b| b.usd.total_cmp(&a.usd));
        let mut err = 0.0;
        if !walls_match(&got, &e.walls, &mut err) {
            differing += 1;
        }
    }
    assert!(differing >= 20, "negative control expected >= 20 differing columns, got {differing}");
}

#[test]
fn decode_parity_all_recorded_live_frames_match_reference_fixture() {
    let src = include_str!("fixtures/decode_parity.txt");
    let mut ts_s: i64 = 0;
    let mut bids: Vec<(f64, f64)> = Vec::new();
    let mut asks: Vec<(f64, f64)> = Vec::new();
    let mut checked = 0usize;

    for raw in src.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.split_whitespace();
        match it.next().unwrap_or("") {
            "msg" => {
                ts_s = it.next().unwrap().parse().unwrap();
                bids.clear();
                asks.clear();
            }
            "b" => {
                let p: f64 = it.next().unwrap().parse().unwrap();
                let q: f64 = it.next().unwrap().parse().unwrap();
                bids.push((p, q));
            }
            "a" => {
                let p: f64 = it.next().unwrap().parse().unwrap();
                let q: f64 = it.next().unwrap().parse().unwrap();
                asks.push((p, q));
            }
            "chk" => {
                let exp_t: i64 = it.next().unwrap().parse().unwrap();
                let exp_bb: f64 = it.next().unwrap().parse().unwrap();
                let exp_ba: f64 = it.next().unwrap().parse().unwrap();
                let exp_mid: f64 = it.next().unwrap().parse().unwrap();
                let exp_k0: i64 = it.next().unwrap().parse().unwrap();
                let exp_len: usize = it.next().unwrap().parse().unwrap();
                let exp_nz: usize = it.next().unwrap().parse().unwrap();
                let exp_sum_q: f64 = it.next().unwrap().parse().unwrap();

                let col = BookColumn::decode(ts_s * 1000, &bids, &asks, 10.0, true).expect("valid decode");
                let nz = col.qty.iter().filter(|&&v| v > 0.0).count();
                let sum_q: f64 = col.qty.iter().map(|&v| f64::from(v)).sum();

                assert_eq!(col.t, exp_t, "frame {checked}: t");
                assert_eq!(col.bb, exp_bb, "frame {checked}: bb");
                assert_eq!(col.ba, exp_ba, "frame {checked}: ba");
                assert_eq!(col.mid, exp_mid, "frame {checked}: mid");
                assert_eq!(col.k0, exp_k0, "frame {checked}: k0");
                assert_eq!(col.qty.len(), exp_len, "frame {checked}: len");
                assert_eq!(nz, exp_nz, "frame {checked}: nonzero");
                assert!((sum_q - exp_sum_q).abs() <= 1e-9, "frame {checked}: sum_q {sum_q} vs {exp_sum_q}");
                checked += 1;
            }
            other => panic!("unexpected tag {other}"),
        }
    }
    assert_eq!(checked, 3);
}
