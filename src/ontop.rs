// SPDX-License-Identifier: AGPL-3.0-or-later
//! `--on-top`: charts for a card that holds other charts of the same waters.
//!
//! The engine draws every pixel from ONE block: the coarsest one whose zoom band contains the view
//! level; at equal bands the chart with the higher priority, then the chart loaded first.  The
//! priority comes from the folder: one whose name contains MBM ranks above `Navionic/Charts`
//! itself.  A block that wins draws background where it has no data.  The layout therefore
//!
//! * puts the charts into `Navionic/Charts/ENCMBM`, which wins every tie in any load order;
//! * writes blocks of two view levels, [0..1] [2..3] ... [10..11]: other charts' blocks start at an
//!   even level, so at each level these are at least as coarse;
//! * writes only blocks that lie wholly inside the coverage of the new charts, so none blanks
//!   another chart.
//!
//! Around these blocks, and zoomed out too far for one to fit, the other charts stay as they are.

use std::collections::HashSet;

use crate::band::{self, Tile};
use crate::bands::{self, gerr, BandLayout};
use crate::dateline;
use crate::geos::{self, Geom, Geos};
use crate::layout::{Block, LFeature, Plan};
use crate::prepare::PrepareError;
use crate::report::{Report, Status};

/// The folder of the charts below Navionic/Charts.
pub const FOLDER: &str = "ENCMBM";
/// The smallest block of a band, of its nominal span: the engine's setup needs 72 %.
const MIN_FRAC: f64 = 0.75;
/// World units: gaps this small between the cells of the input are none.
const JOIN: f64 = 1.0;

/// The two-level ranges (even, odd) of the view level ranges of a usage band.
fn level_pairs(ranges: &[(i64, i64)]) -> Vec<(i64, i64)> {
    (0..16)
        .step_by(2)
        .filter(|lo| ranges.iter().any(|&(a, b)| a <= lo + 1 && *lo <= b))
        .map(|lo| (lo, lo + 1))
        .collect()
}

/// The area without gaps and slits narrower than twice `JOIN`.
fn joined<'g>(a: &Geom<'g>) -> Result<Geom<'g>, PrepareError> {
    a.buffer(JOIN, true)
        .and_then(|b| b.buffer(-JOIN, true))
        .map_err(gerr)
}

fn rect<'g>(g: &'g Geos, t: Tile) -> Result<Geom<'g>, PrepareError> {
    g.rect(t.0 as f64, t.1 as f64, t.2 as f64, t.3 as f64)
        .map_err(gerr)
}

/// The row of squares of the zoom band ending at `hi` that starts at y, in an area from y0 to y1
/// -> (y, top, the last row).  The last row ends at y1, over the row before it, and may be lower
/// than the others; None when not even that fits.
fn row(y: i64, y0: i64, y1: i64, hi: i64) -> Option<(i64, i64, bool)> {
    let span = band::tile_span(hi);
    if let Some(top) = band::y_for_span(y, span).filter(|&t| t <= y1) {
        return Some((y, top, top == y1));
    }
    band::y_for_span(y0, MIN_FRAC * span / band::TILE_FRAC).filter(|&t| t <= y1)?;
    // the lowest start whose full row still reaches y1
    let (mut a, mut b) = (y0, y1);
    while a < b {
        let m = (a + b).div_euclid(2);
        if band::y_for_span(m, span).is_none_or(|t| t >= y1) {
            b = m;
        } else {
            a = m + 1;
        }
    }
    Some((a, y1, true))
}

/// Squares whose zoom band ends at level `hi`, each wholly inside `cover`, filling it as far as
/// squares of that size do.  They may overlap: every block is complete, so either one draws the
/// same.
fn solid_tiles(g: &Geos, cover: &Geom<'_>, hi: i64) -> Result<Vec<Tile>, PrepareError> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for poly in cover.members().map_err(gerr)? {
        if poly.is_empty().map_err(gerr)? || poly.type_id() != geos::POLYGON {
            continue;
        }
        let (x0, fy0, x1, fy1) = poly.envelope().map_err(gerr)?;
        let (y0, y1) = (fy0.ceil() as i64, fy1.floor() as i64);
        let wide = poly.buffer(1e-3, false).map_err(gerr)?;
        let inside = wide.prepare().map_err(gerr)?;
        let mut next = y0;
        while let Some((y, top, last)) = row(next, y0, y1, hi) {
            let h = top - y;
            let rest = g
                .rect(x0, y as f64, x1, top as f64)
                .and_then(|r| r.difference(&poly))
                .map_err(gerr)?;
            let mut blocked = Vec::new();
            for m in rest.members().map_err(gerr)? {
                if !m.is_empty().map_err(gerr)? && m.area().map_err(gerr)? > 0.0 {
                    let e = m.envelope().map_err(gerr)?;
                    blocked.push((e.0, e.2));
                }
            }
            blocked.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
            blocked.push((x1, x1));
            let mut x = x0;
            for (a, b) in blocked {
                let (from, to) = (x.ceil() as i64, a.floor() as i64);
                let room = a - x >= h as f64 && to - from >= h;
                x = x.max(b);
                if !room {
                    continue;
                }
                // side by side, evenly overlapping
                let n = (((to - from) as f64 / h as f64).ceil() as i64).max(1);
                for k in 0..n {
                    let step = if n == 1 {
                        0
                    } else {
                        (to - from - h) * k / (n - 1)
                    };
                    let t = (from + step, y, from + step + h, top);
                    if inside.contains(&rect(g, t)?).map_err(gerr)? && seen.insert(t) {
                        out.push(t);
                    }
                }
            }
            if last {
                break;
            }
            next = top;
        }
    }
    Ok(out)
}

/// The blocks inside `cover` that meet `region`, for each pair of view levels.
fn plans(
    g: &Geos,
    cover: &Geom<'_>,
    region: &Geom<'_>,
    pairs: &[(i64, i64)],
) -> Result<Vec<Plan>, PrepareError> {
    let pr = region.prepare().map_err(gerr)?;
    let mut out = Vec::new();
    for &(lo, hi) in pairs {
        let a = band::grid_for(hi, lo);
        for t in solid_tiles(g, cover, hi)? {
            if !pr.intersects(&rect(g, t)?).map_err(gerr)? {
                continue;
            }
            let Some(b) = dateline::tile_band(t, a, a) else {
                continue;
            };
            if (b.zmin, b.zmax) != (hi, lo) || !(0..=b.e).contains(&band::view_scale(b.f44, hi)) {
                continue;
            }
            out.push(Plan {
                bbox: t,
                a,
                band: b,
                kind: if lo <= 6 { "detail" } else { "overview" },
            });
        }
    }
    Ok(out)
}

/// The blocks and features of every usage band, the finest first.  `overlays`: the names of the
/// GeoJSON files next to cells of several usage bands; None: all charts are of one scale.
pub(crate) fn plan(
    g: &Geos,
    cells: &[(String, Vec<LFeature>)],
    overlays: Option<&HashSet<String>>,
    overview: i64,
    promote: bool,
    rep: &Report,
) -> Result<Vec<BandLayout>, PrepareError> {
    let (cov, ranges, by_band, extra) = match overlays {
        Some(over) => {
            let (cov, _) = bands::coverage(g, cells, over)?;
            let present: Vec<u8> = cov.iter().map(|(u, _)| *u).collect();
            let (by_band, extra) = bands::split_bands(cells, over)?;
            (cov, bands::level_ranges(&present, overview), by_band, extra)
        }
        None => {
            let all = cells.iter().flat_map(|(_, fs)| fs);
            let all = all.filter(|f| !f.parts.is_empty()).cloned().collect();
            let top = if overview == 0 { 6 } else { overview };
            (
                vec![(0, bands::coverage_of_all(g, cells)?)],
                vec![(0, vec![(0, top)])],
                vec![(0, all)],
                Vec::new(),
            )
        }
    };
    let cov = cov
        .iter()
        .map(|(u, a)| Ok((*u, joined(a)?)))
        .collect::<Result<bands::Coverage, PrepareError>>()?;
    let union_from = |u: u8| {
        let parts: Vec<&Geom> = cov.iter().filter(|c| c.0 >= u).map(|c| &c.1).collect();
        g.union_all(&parts).map_err(gerr)
    };
    let cover = joined(&union_from(0)?)?;
    let mut present: Vec<u8> = cov.iter().map(|c| c.0).collect();
    present.sort_unstable_by(|a, b| b.cmp(a));
    let mut out = Vec::new();
    let mut done = HashSet::new();
    for &u in &present {
        let finer;
        let region = if Some(&u) == present.last() {
            &cover
        } else {
            finer = union_from(u)?;
            &finer
        };
        let mut pairs = Vec::new();
        for (_, r) in ranges.iter().filter(|(k, _)| *k == u) {
            pairs.extend(level_pairs(r).into_iter().filter(|p| done.insert(*p)));
        }
        let plans = plans(g, &cover, region, &pairs)?;
        let shown: Vec<String> = pairs.iter().map(|(a, b)| format!("{a}..{b}")).collect();
        crate::say_err!(
            "[on top] {}levels {}: {} block(s) inside the coverage",
            if overlays.is_some() {
                format!("band {u}, ")
            } else {
                String::new()
            },
            if shown.is_empty() {
                "-".to_string()
            } else {
                shown.join(", ")
            },
            plans.len()
        );
        if plans.is_empty() {
            continue;
        }
        let feats = if overlays.is_some() {
            let boxes = plans
                .iter()
                .map(|p| rect(g, p.bbox))
                .collect::<Result<Vec<_>, _>>()?;
            let refs: Vec<&Geom> = boxes.iter().collect();
            let area = g.union_all(&refs).map_err(gerr)?;
            let lo = promote.then_some(pairs[0].0);
            let (mut f, _) = bands::band_features(g, u, &by_band, &cov, &area, lo, rep)?;
            f.extend(extra.iter().cloned());
            f
        } else {
            by_band[0].1.clone()
        };
        out.push((u, plans, feats));
    }
    if out.is_empty() {
        return Err(PrepareError(
            "--on-top: the coverage of the charts is too small or too narrow for any block \
             (the finest is about 0.9 km square)"
                .into(),
        ));
    }
    Ok(out)
}

/// Mark skipped `other-chart-shown` every feature that no block holds.
pub(crate) fn account_outside(blocks: &[Block], feats: &[&LFeature], rep: &mut Report) {
    let held: HashSet<usize> = blocks
        .iter()
        .flat_map(|b| b.layers.iter().flat_map(|l| &l.feats).map(|&i| &b.feats[i]))
        .filter_map(|f| f.row)
        .collect();
    let mut n = 0;
    for r in feats.iter().filter_map(|f| f.row) {
        if rep.rows[r].status == Status::Written && !held.contains(&r) {
            rep.skip(r, "other-chart-shown", "");
            n += 1;
        }
    }
    if n > 0 {
        rep.warn(
            "other-chart-shown",
            format!(
                "{n} object(s) lie where no block of --on-top fits (at the edge of the coverage, or in a \
                 chart too coarse for its own coverage): the other charts of the card are drawn there"
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_start_at_even_levels() {
        assert_eq!(level_pairs(&[(0, 3)]), vec![(0, 1), (2, 3)]);
        assert_eq!(level_pairs(&[(4, 5), (7, 8)]), vec![(4, 5), (6, 7), (8, 9)]);
        assert_eq!(level_pairs(&[(0, 0)]), vec![(0, 1)]);
    }

    #[test]
    fn squares_stay_inside_and_reach_the_edges() {
        let g = Geos::new();
        // an L of 9 x 9 km at 54.4 deg N without its north-east quarter
        let (x, y, s) = (1_220_000.0, 7_220_000.0, 8_000.0);
        let l = vec![
            (x, y),
            (x + 2.0 * s, y),
            (x + 2.0 * s, y + s),
            (x + s, y + s),
            (x + s, y + 2.0 * s),
            (x, y + 2.0 * s),
            (x, y),
        ];
        let a = g.polygon(&[l]).unwrap();
        let t = solid_tiles(&g, &a, 1).unwrap();
        assert!(!t.is_empty());
        for q in &t {
            assert!(a.contains(&rect(&g, *q).unwrap()).unwrap(), "{q:?}");
        }
        let ends = |f: fn(&Tile) -> i64| (t.iter().map(f).min(), t.iter().map(f).max());
        assert_eq!(ends(|q| q.0).0, Some(x as i64));
        assert_eq!(ends(|q| q.2).1, Some((x + 2.0 * s) as i64));
        assert_eq!(ends(|q| q.1).0, Some(y as i64));
        assert_eq!(ends(|q| q.3).1, Some((y + 2.0 * s) as i64));
        // too coarse a level: no square fits
        assert!(solid_tiles(&g, &a, 9).unwrap().is_empty());
    }
}
