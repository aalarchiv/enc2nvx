// SPDX-License-Identifier: AGPL-3.0-or-later
//! The zoom band of a chart block as the chart engine derives it from the block's bbox and grid
//! words, and the tile grid every conversion shares.
//!
//! The engine computes a block's band [zmax..zmin] from its north-south span:
//!
//! ```text
//! e    = floor(log2((B << 14) / 512))
//! h    = (y1 - y0) / (B / A)                    block height in world units
//! f40  = span(y0, y0 + h) / 2^(e - e)            north-south span in metres
//! f44  = span(y0, y0 + h) / 2^e
//! zmax = 3 + R(float32(f44 * 16384) / 3704.54)
//! zmin = 3 + R(f40 / 3704.54)
//! R(d) = log2 of d rounded to a power of two with a 1/16 hysteresis
//! span = |lat(y2) - lat(y1)| * 57.29577951308 * 111136.2,
//! lat(y) = atan(tan(2 atan(exp(y / 6378388)) - pi/2) * 1.0067642927)
//! ```
//!
//! Single and double precision as the engine uses them; every step is the reference
//! converter's, so the tiles and bands are the same to the last unit.

use std::collections::HashMap;
use std::sync::Mutex;

const LN2: f64 = std::f64::consts::LN_2;
/// metres per zoom step
pub const LEVEL_M: f64 = 3704.54;
/// span of a tile row as a fraction of the top of its band
pub(crate) const TILE_FRAC: f64 = 0.99;
/// the engine rejects |y| beyond this
const WORLD_Y: i64 = 17_780_959;

/// float32 rounding of a double.
fn f32r(x: f64) -> f64 {
    x as f32 as f64
}

/// double -> int32, rounded half to even; saturates as the engine's conversion does.
fn vct(x: f64) -> i64 {
    if x.abs() < 2f64.powi(31) {
        x.round_ties_even() as i64
    } else {
        0x7fffffff
    }
}

/// North-south span (m) between world y1 and y2, divided by 2^(la - lb); None beyond the world.
pub fn calc_field(y1: i64, y2: i64, la: i64, lb: i64) -> Option<f64> {
    if !((-WORLD_Y..=WORLD_Y).contains(&y1) && (-WORLD_Y..=WORLD_Y).contains(&y2)) {
        return None;
    }
    // 1.570796327: the engine's own rounded pi/2, not the exact constant
    #[allow(clippy::approx_constant)]
    fn lat(y: f64) -> f64 {
        ((2.0 * (y / 6378388.0).exp().atan() - 1.570796327).tan() * 1.0067642927).atan()
    }
    let out = (lat(y2 as f64) - lat(y1 as f64)).abs() * 57.29577951308 * 111136.2
        / 2f64.powi((la - lb) as i32);
    Some(f32r(out))
}

/// log2 of `d` rounded to a power of two: r = 2^ceil(log2(d + 1/16)); r if d - 1/16 >= r/2,
/// else r/2.
fn round_range(d: f64) -> i64 {
    let r = f32r(2f64.powi(((d + 0.0625).ln() / LN2).ceil() as i32));
    let half = f32r(r * 0.5);
    let res = if d - 0.0625 >= half { r } else { half };
    vct(res.ln() / LN2)
}

/// The band the engine computes for a block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub zmin: i64,
    pub zmax: i64,
    pub e: i64,
    pub f40: f64,
    pub f44: f64,
}

/// The band of a block (world-unit bbox, grid words A, B); None where the engine drops the block.
pub fn block_band(x0: i64, y0: i64, x1: i64, y1: i64, a: i64, b: i64) -> Option<Band> {
    if !(x0.abs() < 20_038_301
        && x1.abs() < 20_038_301
        && y0.abs() < 17_780_961
        && y1.abs() < 17_780_961)
    {
        return None;
    }
    let e = vct((((b << 14) as f64 / 512.0).ln() / LN2 + 0.0).floor());
    let h = vct((y1 as f64 - y0 as f64) / ((b << 14) as f64 / (a << 14) as f64));
    let f40 = calc_field(y0, y0 + h, e, e)?;
    let f44 = calc_field(y0, y0 + h, e, 0)?;
    let zmax = 3 + round_range(f32r(f44 * 16384.0) / LEVEL_M);
    let zmin = 3 + round_range(f40 / LEVEL_M);
    Some(Band {
        zmin,
        zmax,
        e,
        f40,
        f44,
    })
}

/// The view zoom exponent the engine computes when it sets a block up for a view of `level`; it
/// uses the block only when this lies in 0..=e.
pub(crate) fn view_scale(f44: f64, level: i64) -> i64 {
    vct(((2f64.powi((level - 3) as i32) * LEVEL_M / f44).ln() / LN2 + 0.5).floor())
}

/// Grid word A = B of a block with the band [zmax..zmin].
pub fn grid_for(zmin: i64, zmax: i64) -> i64 {
    1 << (zmin + 9 - zmax)
}

pub(crate) fn tile_span(zmin: i64) -> f64 {
    TILE_FRAC * 2f64.powi((zmin - 3) as i32) * LEVEL_M
}

/// Smallest y > y0 at which the span from y0 reaches `span`; None when the world ends before.
pub(crate) fn y_for_span(y0: i64, span: f64) -> Option<i64> {
    match calc_field(y0, WORLD_Y, 0, 0) {
        Some(s) if s >= span => {}
        _ => return None,
    }
    let (mut lo, mut hi) = (y0 + 1, WORLD_Y);
    while lo < hi {
        let mid = (lo + hi).div_euclid(2);
        match calc_field(y0, mid, 0, 0) {
            Some(s) if s >= span => hi = mid,
            _ => lo = mid + 1,
        }
    }
    Some(lo)
}

static ROWS: Mutex<Option<HashMap<i64, &'static [i64]>>> = Mutex::new(None);

/// Row boundaries (world y) of the tile grid of band `zmin` from the equator north.
pub fn tile_rows(zmin: i64) -> &'static [i64] {
    let mut g = ROWS.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    if let Some(r) = map.get(&zmin) {
        return r;
    }
    let span = tile_span(zmin);
    let mut bounds = vec![0i64];
    while let Some(y) = y_for_span(*bounds.last().unwrap_or(&0), span) {
        bounds.push(y);
    }
    let leaked: &'static [i64] = Box::leak(bounds.into_boxed_slice());
    map.insert(zmin, leaked);
    leaked
}

/// The row of the tile grid of band `zmin` that holds world y: (index, y_lo, y_hi), the index
/// counted from the equator (0 the first row north of it, -1 the first south of it); None beyond
/// the last row.
pub fn tile_row(zmin: i64, y: i64) -> Option<(i64, i64, i64)> {
    let b = tile_rows(zmin);
    let s = if y >= 0 { 1 } else { -1 };
    // saturating: the poles lie at the ends of i64
    let i = b.partition_point(|&v| v <= y.saturating_mul(s)) as i64 - 1;
    if i + 1 >= b.len() as i64 {
        return None;
    }
    let iu = i as usize;
    if s > 0 {
        Some((i, b[iu], b[iu + 1]))
    } else {
        Some((-i - 1, -b[iu + 1], -b[iu]))
    }
}

/// (y_lo, y_hi) of row `r`.
pub fn row_bounds(zmin: i64, r: i64) -> (i64, i64) {
    let b = tile_rows(zmin);
    if r >= 0 {
        (b[r as usize], b[r as usize + 1])
    } else {
        (-b[(-r) as usize], -b[(-r - 1) as usize])
    }
}

/// A tile (x0, y0, x1, y1).
pub type Tile = (i64, i64, i64, i64);

/// The tiles of the grid of band `zmin` that the extent meets, north -> south, west -> east;
/// None when the extent reaches beyond the rows of the grid.
pub fn tiles_in(x0: f64, y0: f64, x1: f64, y1: f64, zmin: i64) -> Option<Vec<Tile>> {
    let (x0, y0, x1, y1) = (
        x0.floor() as i64,
        y0.floor() as i64,
        x1.ceil() as i64,
        y1.ceil() as i64,
    );
    let south = tile_row(zmin, y0)?;
    let north = tile_row(zmin, y1 - 1)?;
    let mut out = Vec::new();
    let mut k = north.0;
    while k >= south.0 {
        let (ylo, yhi) = row_bounds(zmin, k);
        let h = yhi - ylo;
        for j in x0.div_euclid(h)..=(x1 - 1).div_euclid(h) {
            out.push((j * h, ylo, (j + 1) * h, yhi));
        }
        k -= 1;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detail_tile_band() {
        // a zmin-6 detail tile at 54.4 deg N: grid 0x8000 gives the band [0..6]
        let t = tiles_in(1234302.0, 7230175.0, 1240982.0, 7237829.0, 6).unwrap();
        assert_eq!(t, vec![(1212384, 7208743, 1262900, 7259259)]);
        let b = block_band(t[0].0, t[0].1, t[0].2, t[0].3, 32768, 32768).unwrap();
        assert_eq!((b.zmin, b.zmax), (6, 0));
        assert_eq!(grid_for(6, 0), 32768);
    }

    #[test]
    fn south_rows_mirror_north() {
        let (i, lo, hi) = tile_row(6, -5).unwrap();
        assert_eq!(i, -1);
        assert_eq!((lo, hi), (-tile_rows(6)[1], 0));
        assert_eq!(row_bounds(6, -1), (lo, hi));
    }
}
