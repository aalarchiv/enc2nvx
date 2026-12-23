// SPDX-License-Identifier: AGPL-3.0-or-later
//! Charts at the date line.
//!
//! World x runs from -HALF to HALF and ends at 180 degrees.  A tile that reaches across it is
//! stored with wrapped corners, x1 < x0, and everything in it with an absolute x (points,
//! soundings, labels) lies in -HALF..HALF, too.
//!
//! The layout itself (tiles, cutting, usage bands) works in an unwrapped frame, where x runs on
//! past 180 degrees:
//!
//! * [`frame`] moves the data only when a tile that holds data would pass 180 degrees; every other
//!   input keeps its coordinates.  The world is then cut at the widest longitude gap of the data
//!   instead of at 180 degrees: all parts west of the cut move one turn east.
//! * Data all around the globe has no gap wide enough: the tiles of both ends overlap there.
//!   Copies of the parts near the cut, one turn on, keep the tiles of both ends complete.
//! * [`wrap`] brings a coordinate back when it is stored.

use std::sync::Arc;

use crate::band::{self, Band, Tile};
use crate::layout::{NamedCells, Part, Plan};

/// 360 degrees in world units.
pub const TURN: i64 = 40_076_600;
/// 180 degrees: the engine drops block corners beyond.
pub const HALF: i64 = TURN / 2;
const TURN_F: f64 = TURN as f64;
const HALF_F: f64 = HALF as f64;

/// The stored form of an unwrapped x: -HALF..HALF (both ends stay as they are).
pub fn wrap(mut x: i64) -> i64 {
    while x > HALF {
        x -= TURN;
    }
    while x < -HALF {
        x += TURN;
    }
    x
}

/// The engine's band of a tile of the unwrapped frame.
pub fn tile_band(t: Tile, a: i64, b: i64) -> Option<Band> {
    band::block_band(wrap(t.0), t.1, wrap(t.2), t.3, a, b)
}

/// True when the block is stored with x1 < x0.
pub fn wraps(t: Tile) -> bool {
    wrap(t.2) < wrap(t.0)
}

/// The data extent as the header holds it: the whole world where it crosses 180 degrees (the min /
/// max of the stored coordinates).
pub fn stored_extent(e: Tile) -> Tile {
    let (x0, y0, x1, y1) = e;
    if x0 >= -HALF && x1 <= HALF {
        e
    } else if wrap(x0) < wrap(x1) && x1 - x0 < TURN {
        (wrap(x0), y0, wrap(x1), y1)
    } else {
        (-HALF, y0, HALF, y1)
    }
}

/// The turn that brings an x beyond 180 degrees (GeoJSON 181.5) to its own side.
fn home(x: f64) -> f64 {
    let mut k = 0.0;
    while x + k > HALF_F {
        k -= TURN_F;
    }
    while x + k < -HALF_F {
        k += TURN_F;
    }
    k
}

fn shifted(p: &Part, k: f64) -> Part {
    if k == 0.0 {
        p.clone()
    } else {
        Arc::new(p.iter().map(|&(x, y)| (x + k, y)).collect())
    }
}

fn x_range(p: &Part) -> (f64, f64) {
    p.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |r, q| {
        (r.0.min(q.0), r.1.max(q.0))
    })
}

/// Does a tile of the bands `zmins` that holds a piece of the part pass 180 degrees?
fn passes(p: &Part, lo: f64, hi: f64, zmins: &[i64]) -> bool {
    let (y0, y1) = p.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |r, q| {
        (r.0.min(q.1), r.1.max(q.1))
    });
    let (x0, y0) = (lo.floor() as i64, y0.floor() as i64);
    let x1 = (hi.ceil() as i64 - 1).max(x0);
    let y1 = (y1.ceil() as i64 - 1).max(y0);
    zmins.iter().any(|&z| {
        // beyond the rows: the planner says so
        let (Some(south), Some(north)) = (band::tile_row(z, y0), band::tile_row(z, y1)) else {
            return false;
        };
        // the widest row is one of the two
        [south, north].iter().any(|r| {
            let h = r.2 - r.1;
            x0.div_euclid(h) * h < -HALF || (x1.div_euclid(h) + 1) * h > HALF
        })
    })
}

/// What [`frame`] did: the x of the cut, None when the coordinates are unchanged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame(Option<i64>);

impl Frame {
    /// The tiles without those a whole turn beyond the others (only copies lie there).
    pub fn keep(&self, mut plans: Vec<Plan>) -> Vec<Plan> {
        if let Frame(Some(start)) = self {
            plans.retain(|p| p.bbox.2 > *start && p.bbox.0 < start + TURN);
        }
        plans
    }
}

/// Bring the cells into the frame of the layout.  `zmins`: the coarsest view level of every kind of
/// block of the card.
pub fn frame(cells: &mut NamedCells, zmins: &[i64]) -> Frame {
    let parts = || {
        cells
            .iter()
            .flat_map(|(_, fs)| fs.iter())
            .flat_map(|f| f.parts.iter())
    };
    let ys = parts()
        .flat_map(|p| p.iter())
        .fold((f64::INFINITY, f64::NEG_INFINITY), |r, q| {
            (r.0.min(q.1), r.1.max(q.1))
        });
    if ys.0 > ys.1 {
        return Frame(None);
    }
    let width = zmins
        .iter()
        .flat_map(|&z| [ys.0, ys.1].map(|y| band::tile_row(z, y.floor() as i64)))
        .flatten()
        .map(|r| r.2 - r.1)
        .max()
        .unwrap_or(0) as f64;
    let near = |lo: f64, hi: f64| lo < width - HALF_F || hi > HALF_F - width;
    if !parts().any(|p| {
        let (lo, hi) = x_range(p);
        near(lo, hi) && passes(p, lo, hi, zmins)
    }) {
        return Frame(None);
    }
    let mut spans: Vec<(f64, f64)> = parts()
        .map(|p| {
            let (lo, hi) = x_range(p);
            (lo + home(lo), hi + home(lo))
        })
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut end = spans.iter().fold(f64::NEG_INFINITY, |m, s| m.max(s.1)) - TURN_F;
    let (mut start, mut best) = (spans[0].0, 0.0);
    for &(lo, hi) in &spans {
        if lo - end > best {
            (start, best) = (lo, lo - end);
        }
        end = end.max(hi);
    }
    // no gap a tile fits into: copies at the cut
    let around = best < width;
    for (_, fs) in cells.iter_mut() {
        let mut new = Vec::with_capacity(fs.len());
        for mut f in std::mem::take(fs) {
            let (mut own, mut east, mut west) = (Vec::new(), Vec::new(), Vec::new());
            for p in &f.parts {
                let (lo, hi) = x_range(p);
                let mut k = home(lo);
                if lo + k < start {
                    k += TURN_F;
                }
                own.push(shifted(p, k));
                if around && lo + k <= start + width {
                    east.push(shifted(p, k + TURN_F));
                }
                if around && hi + k >= start + TURN_F - width {
                    west.push(shifted(p, k - TURN_F));
                }
            }
            let copies: Vec<_> = [east, west]
                .into_iter()
                .filter(|ps| !ps.is_empty())
                .map(|ps| f.with_parts(ps))
                .collect();
            f.parts = own;
            new.push(f);
            new.extend(copies);
        }
        *fs = new;
    }
    Frame(Some(start.floor() as i64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feature::Prim;
    use crate::layout::LFeature;

    fn cells(xs: &[(i64, i64)]) -> NamedCells {
        let f = |&(a, b): &(i64, i64)| LFeature {
            cls: "COALNE".into(),
            prim: Prim::Line,
            parts: vec![Arc::new(vec![(a as f64, 5.0), (b as f64, 9.0)])],
            attrs: Vec::new(),
            row: None,
        };
        vec![("T".into(), xs.iter().map(f).collect())]
    }

    fn ranges(c: &NamedCells) -> Vec<(i64, i64)> {
        c[0].1
            .iter()
            .map(|f| x_range(&f.parts[0]))
            .map(|r| (r.0 as i64, r.1 as i64))
            .collect()
    }

    #[test]
    fn corners_wrap_and_the_ends_stay() {
        assert_eq!((wrap(HALF), wrap(-HALF)), (HALF, -HALF));
        assert_eq!((wrap(HALF + 1), wrap(-HALF - 1)), (1 - HALF, HALF - 1));
        assert!(wraps((HALF - 10, 0, HALF + 10, 20)));
        assert!(!wraps((HALF + 10, 0, HALF + 30, 20)));
        assert_eq!(
            stored_extent((HALF - 5, 0, HALF + 5, 9)),
            (-HALF, 0, HALF, 9)
        );
        assert_eq!(
            stored_extent((HALF + 5, 0, HALF + 9, 9)),
            (5 - HALF, 0, 9 - HALF, 9)
        );
    }

    #[test]
    fn data_off_the_date_line_keeps_its_place() {
        let mut c = cells(&[(100, 200), (-9_000_000, -8_000_000)]);
        assert_eq!(frame(&mut c, &[6, 11]), Frame(None));
        assert_eq!(ranges(&c), vec![(100, 200), (-9_000_000, -8_000_000)]);
    }

    #[test]
    fn both_sides_meet_in_one_frame() {
        let mut c = cells(&[(5 - HALF, 90 - HALF), (HALF - 90, HALF - 5)]);
        assert_ne!(frame(&mut c, &[6]), Frame(None));
        assert_eq!(
            ranges(&c),
            vec![(HALF + 5, HALF + 90), (HALF - 90, HALF - 5)]
        );
        // one side only: nothing moves
        let mut c = cells(&[(5 - HALF, 90 - HALF)]);
        assert_ne!(frame(&mut c, &[6]), Frame(None));
        assert_eq!(ranges(&c), vec![(5 - HALF, 90 - HALF)]);
    }

    #[test]
    fn data_around_the_globe_is_copied_at_the_cut() {
        let mut c = cells(&[(-HALF, 0), (0, HALF)]);
        frame(&mut c, &[6]);
        assert_eq!(
            ranges(&c),
            vec![(-HALF, 0), (HALF, TURN), (0, HALF), (-TURN, -HALF)]
        );
    }
}
