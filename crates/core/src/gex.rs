//! Options GEX (Gamma Exposure) solver & level formatting shared across
//! `local-server`, `tradoor-render`, and `tradoor-wasm`.

/// Default Muara GEX colours (Decision 12:17): Call orange, Flip teal, Put light teal.
pub const DEFAULT_CALL_COLOR: u32 = 0xf97316;
pub const DEFAULT_FLIP_COLOR: u32 = 0x14b8a6;
pub const DEFAULT_PUT_COLOR: u32 = 0x2dd4bf;

/// Rank opacity decay from rank 1..5 (matching Muara `gex-levels.js`).
pub const RANK_ALPHA: [f32; 5] = [1.0, 0.8, 0.65, 0.55, 0.5];

/// Decodes GEX `source` param into `(derive, deribit, combined)` while keeping
/// legacy `0` = Gabungan, `1` = Derive, `2` = Deribit compatible.
pub fn decode_gex_sources(code: u32) -> (bool, bool, bool) {
    match code {
        0 => (false, false, true),
        1 => (true, false, false),
        2 => (false, true, false),
        3 => (true, true, false),
        4 => (true, false, true),
        5 => (false, true, true),
        6 => (true, true, true),
        _ => (false, false, false),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GexRenderOptions {
    pub show_call: bool,
    pub show_flip: bool,
    pub show_put: bool,
    pub short_labels: bool,
    pub merge_same_price: bool,
    pub max_dist_pct: f64,
}

impl Default for GexRenderOptions {
    fn default() -> Self {
        Self {
            show_call: true,
            show_flip: true,
            show_put: true,
            short_labels: false,
            merge_same_price: true,
            max_dist_pct: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GexKind {
    Call,
    Put,
    Flip,
}

impl GexKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Call => "call",
            Self::Put => "put",
            Self::Flip => "flip",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GexLevel {
    pub kind: GexKind,
    pub rank: usize,
    pub price: f64,
    pub gex: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MergedGexLine {
    pub kind: GexKind,
    pub rank: usize,
    pub price: f64,
    pub label: String,
    pub source_tag: String,
    /// 0 = solid (flip / merged), 1 = dotted (deribit), 2 = dashed (derive)
    pub line_style: u8,
    pub alpha: f32,
}

/// Solves top Call Walls (positive net GEX desc, >= 5% of top call) and
/// Put Walls (negative net GEX asc, >= 5% of top put magnitude).
pub fn solve_gex_walls(
    strikes: &[f64],
    net_gex: &[f64],
    call_count: usize,
    put_count: usize,
) -> Vec<GexLevel> {
    let n = strikes.len().min(net_gex.len());
    if n == 0 {
        return Vec::new();
    }
    let mut calls: Vec<(f64, f64)> = Vec::new();
    let mut puts: Vec<(f64, f64)> = Vec::new();
    for i in 0..n {
        let s = strikes[i];
        let g = net_gex[i];
        if !s.is_finite() || !g.is_finite() {
            continue;
        }
        if g > 0.0 {
            calls.push((s, g));
        } else if g < 0.0 {
            puts.push((s, g));
        }
    }
    calls.sort_by(|a, b| b.1.total_cmp(&a.1));
    puts.sort_by(|a, b| a.1.total_cmp(&b.1));

    let call_min = calls.first().map(|x| x.1 * 0.05).unwrap_or(0.0);
    let put_min = puts.first().map(|x| x.1.abs() * 0.05).unwrap_or(0.0);

    let mut out = Vec::new();
    for (idx, &(strike, gex)) in calls
        .iter()
        .filter(|x| x.1 >= call_min)
        .take(call_count)
        .enumerate()
    {
        out.push(GexLevel {
            kind: GexKind::Call,
            rank: idx + 1,
            price: strike,
            gex,
        });
    }
    for (idx, &(strike, gex)) in puts
        .iter()
        .filter(|x| x.1.abs() >= put_min)
        .take(put_count)
        .enumerate()
    {
        out.push(GexLevel {
            kind: GexKind::Put,
            rank: idx + 1,
            price: strike,
            gex,
        });
    }
    out
}

pub fn rank_alpha(rank: usize) -> f32 {
    if rank == 0 {
        1.0
    } else {
        RANK_ALPHA.get(rank - 1).copied().unwrap_or(0.5)
    }
}

/// Merges levels from multiple venues at matching prices into clean non-overlapping labels.
pub fn merge_gex_levels(
    items: &[(GexLevel, String, u8)],
    short_labels: bool,
    merge_same_price: bool,
) -> Vec<MergedGexLine> {
    if items.is_empty() {
        return Vec::new();
    }
    if !merge_same_price {
        return items
            .iter()
            .map(|(lvl, src, style)| {
                let head = match (lvl.kind, short_labels) {
                    (GexKind::Flip, true) => "FLIP".to_string(),
                    (GexKind::Flip, false) => "GEX Flip".to_string(),
                    (GexKind::Call, true) => format!("CW{}", lvl.rank),
                    (GexKind::Call, false) => format!("Call Wall {}", lvl.rank),
                    (GexKind::Put, true) => format!("PW{}", lvl.rank),
                    (GexKind::Put, false) => format!("Put Wall {}", lvl.rank),
                };
                MergedGexLine {
                    kind: lvl.kind,
                    rank: lvl.rank,
                    price: lvl.price,
                    label: format!("{head} · {src}"),
                    source_tag: src.clone(),
                    line_style: *style,
                    alpha: if lvl.kind == GexKind::Flip {
                        1.0
                    } else {
                        rank_alpha(lvl.rank)
                    },
                }
            })
            .collect();
    }

    let mut groups: Vec<Vec<&(GexLevel, String, u8)>> = Vec::new();
    for item in items {
        let p = item.0.price;
        if let Some(g) = groups.iter_mut().find(|grp| {
            let gp = grp[0].0.price;
            (gp - p).abs() <= gp.abs().max(1.0) * 1e-6
        }) {
            g.push(item);
        } else {
            groups.push(vec![item]);
        }
    }

    let mut merged = Vec::with_capacity(groups.len());
    for mut g in groups {
        g.sort_by_key(|x| if x.0.kind == GexKind::Flip { 0 } else { x.0.rank });
        let lead = &g[0].0;
        let mut srcs: Vec<String> = Vec::new();
        for (_, s, _) in &g {
            if !srcs.contains(s) {
                srcs.push(s.clone());
            }
        }
        let src_joined = srcs.join(" + ");
        let style = if g.len() > 1 { 0 } else { g[0].2 };
        let head = match (lead.kind, short_labels) {
            (GexKind::Flip, true) => "FLIP".to_string(),
            (GexKind::Flip, false) => "GEX Flip".to_string(),
            (GexKind::Call, true) => format!("CW{}", lead.rank),
            (GexKind::Call, false) => format!("Call Wall {}", lead.rank),
            (GexKind::Put, true) => format!("PW{}", lead.rank),
            (GexKind::Put, false) => format!("Put Wall {}", lead.rank),
        };
        merged.push(MergedGexLine {
            kind: lead.kind,
            rank: lead.rank,
            price: lead.price,
            label: format!("{head} · {src_joined}"),
            source_tag: src_joined,
            line_style: style,
            alpha: if lead.kind == GexKind::Flip {
                1.0
            } else {
                rank_alpha(lead.rank)
            },
        });
    }
    merged
}

/// Filters raw GEX levels by visibility toggles and optional percentage distance
/// from `spot`, then merges matching prices if requested.
pub fn filter_and_merge_gex(
    items: &[(GexLevel, String, u8)],
    spot: Option<f64>,
    opts: GexRenderOptions,
) -> Vec<MergedGexLine> {
    let filtered: Vec<(GexLevel, String, u8)> = items
        .iter()
        .filter(|(lvl, _, _)| match lvl.kind {
            GexKind::Call => opts.show_call,
            GexKind::Flip => opts.show_flip,
            GexKind::Put => opts.show_put,
        })
        .filter(|(lvl, _, _)| {
            if opts.max_dist_pct > 0.0 {
                if let Some(sp) = spot.filter(|s| s.is_finite() && *s > 0.0) {
                    return ((lvl.price / sp) - 1.0).abs() * 100.0 <= opts.max_dist_pct;
                }
            }
            true
        })
        .cloned()
        .collect();
    merge_gex_levels(&filtered, opts.short_labels, opts.merge_same_price)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gex_walls_filter_below_five_percent_and_rank_desc() {
        let strikes = [55000.0, 58000.0, 60000.0, 62000.0, 65000.0, 70000.0];
        let gex = [-1_000_000.0, -40_000.0, -500_000.0, 2_000_000.0, 80_000.0, 900_000.0];
        let out = solve_gex_walls(&strikes, &gex, 2, 3);
        // -40_000 is < 5% of 1_000_000 (-50_000), 80_000 is < 5% of 2_000_000 (100_000).
        assert_eq!(out.len(), 4);
        assert_eq!(out[0].kind, GexKind::Call);
        assert_eq!(out[0].price, 62000.0);
        assert_eq!(out[1].price, 70000.0);
        assert_eq!(out[2].kind, GexKind::Put);
        assert_eq!(out[2].price, 55000.0);
        assert_eq!(out[3].price, 60000.0);
    }

    #[test]
    fn merge_same_price_prefers_flip_and_joins_sources() {
        let items = vec![
            (
                GexLevel { kind: GexKind::Call, rank: 1, price: 65000.0, gex: 100.0 },
                "DRV".into(),
                2,
            ),
            (
                GexLevel { kind: GexKind::Flip, rank: 1, price: 65000.0, gex: 0.0 },
                "DBT".into(),
                0,
            ),
        ];
        let lines = merge_gex_levels(&items, true, true);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].kind, GexKind::Flip);
        assert_eq!(lines[0].label, "FLIP · DBT + DRV");
        assert_eq!(lines[0].line_style, 0);
    }

    #[test]
    fn filter_respects_show_toggles_distance_and_two_source_styles() {
        let items = vec![
            (GexLevel { kind: GexKind::Call, rank: 1, price: 62000.0, gex: 10.0 }, "Derive".into(), 2),
            (GexLevel { kind: GexKind::Put, rank: 1, price: 58000.0, gex: -10.0 }, "Deribit".into(), 1),
            (GexLevel { kind: GexKind::Flip, rank: 1, price: 60000.0, gex: 0.0 }, "Derive".into(), 2),
            (GexLevel { kind: GexKind::Call, rank: 2, price: 80000.0, gex: 5.0 }, "Deribit".into(), 1),
        ];
        let out = filter_and_merge_gex(
            &items,
            Some(60000.0),
            GexRenderOptions {
                show_call: true,
                show_flip: false,
                show_put: true,
                short_labels: true,
                merge_same_price: true,
                max_dist_pct: 10.0,
            },
        );
        assert_eq!(out.len(), 2, "flip hidden and 80k (>10% from 60k) filtered out");
        assert_eq!(out[0].line_style, 2, "Derive keeps dashed style 2");
        assert_eq!(out[1].line_style, 1, "Deribit keeps dotted style 1");
        assert_eq!(decode_gex_sources(0), (false, false, true));
        assert_eq!(decode_gex_sources(3), (true, true, false));
        assert_eq!(decode_gex_sources(7), (false, false, false));
    }

    #[test]
    fn solve_gex_walls_empty_input_does_not_panic_and_merge_separates_distinct_prices_and_decays_alpha() {
        assert!(solve_gex_walls(&[], &[], 2, 3).is_empty());
        assert!(rank_alpha(1) > rank_alpha(2) && rank_alpha(2) > rank_alpha(3));
        let items = vec![
            (GexLevel { kind: GexKind::Call, rank: 1, price: 65000.0, gex: 100.0 }, "Derive".into(), 2),
            (GexLevel { kind: GexKind::Put, rank: 2, price: 58000.0, gex: -50.0 }, "Deribit".into(), 1),
        ];
        let merged = merge_gex_levels(&items, false, true);
        assert_eq!(merged.len(), 2, "distinct prices remain separate");
        assert!(merged[0].alpha > merged[1].alpha);
    }
}
