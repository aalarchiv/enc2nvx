// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which picture files an area needs: levels, names, rectangles.
//!
//! Level L has 2^L world units per pixel; a full file has 4096 x 4096 px.  Files start at
//! multiples of 4096 * 2^L world units and are cut to the area, rounded outward to whole tiles of
//! 256 px.  The name of a file says where its square starts.

use crate::world::{lonlat_to_world_f, world_to_lonlat, UNITS_PER_DEG};

/// Pixels per side of a tile.
pub const TILE: usize = 256;
/// Pixels per side of a full file, and world units per step of the indices in a name.
pub const FULL: i64 = 4096;
/// Files one square may be split into.
pub const PARTS: u32 = 32;
/// Mean size of a tile of a dense picture.
pub const TILE_BYTES: f64 = 22_000.0;
/// WebMercator pictures end at 85.05 degrees.
pub const MAX_LAT: f64 = 85.0;

/// west, south, east, north in degrees
pub type Bbox = [f64; 4];
/// west, south, east, north in world units
pub type World = [f64; 4];

/// A picture file: its name without the extension and the rectangle it covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Photo {
    pub level: u32,
    pub stem: String,
    pub x0: i64,
    pub y0: i64,
    pub x1: i64,
    pub y1: i64,
    pub width: usize,
    pub height: usize,
}

/// A square of the grid, cut to the area: the place its name tells, and the rectangle.
#[derive(Clone, Debug)]
pub struct Square {
    pub ix: i64,
    pub iy: i64,
    pub photo: Photo,
}

/// The name of part `part` of the file whose square starts at (ix, iy), in steps of 4096 world
/// units; None: there is no name for the place.
pub fn stem(ix: i64, iy: i64, level: u32, part: u32) -> Option<String> {
    if !(1..=9).contains(&level) || part >= PARTS {
        return None;
    }
    let last = level + 1;
    if ix.abs() <= 0xFFF && (0..=0xFFF).contains(&iy) && part == 0 {
        let sign = if ix < 0 { '1' } else { '8' };
        return Some(format!("{sign}{:03X}{iy:03X}{last:X}", ix.abs()));
    }
    if ix.abs() > 0x1FFF || iy.abs() > 0x1FFF {
        return None;
    }
    let mut n = u64::from(part) << 26 | ix.unsigned_abs() << 13 | iy.unsigned_abs();
    let mut digits = [0u8; 6];
    for d in digits.iter_mut().rev() {
        *d = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"[(n % 36) as usize];
        n /= 36;
    }
    let sign = [['S', 'U'], ['T', 'V']][usize::from(ix < 0)][usize::from(iy < 0)];
    Some(format!(
        "{sign}{}{last:X}",
        String::from_utf8_lossy(&digits)
    ))
}

/// Checks an area and gives it in world units.
pub fn to_world(b: &Bbox) -> Result<World, String> {
    if b.iter().any(|v| !v.is_finite()) {
        return Err("the area has a value that is not a number".into());
    }
    let [w, s, e, n] = *b;
    if w.abs().max(e.abs()) > 180.0 || s.abs().max(n.abs()) > MAX_LAT {
        return Err(format!(
            "the area leaves -180..180 degrees east or -{MAX_LAT}..{MAX_LAT} degrees north"
        ));
    }
    if w == e || s == n {
        return Err("the area is empty".into());
    }
    if s > n {
        return Err("the area is upside down: the order is west south east north".into());
    }
    if w > e {
        return Err(
            "the western end of the area lies east of the eastern one: the order is west south \
             east north; an area across the date line needs two runs"
                .into(),
        );
    }
    let (x0, y0) = lonlat_to_world_f(w, s);
    let (x1, y1) = lonlat_to_world_f(e, n);
    Ok([x0, y0, x1, y1])
}

/// The tiles (columns from, rows from, columns to, rows to) of a level that the area touches.
fn tile_range(w: &World, level: u32) -> (i64, i64, i64, i64) {
    let t = (TILE << level) as f64;
    let (a, b) = ((w[0] / t).floor() as i64, (w[1] / t).floor() as i64);
    (a, b, (w[2] / t).ceil() as i64, (w[3] / t).ceil() as i64)
}

/// How many tiles the area needs on a level; quick for any area.
pub fn count_tiles(w: &World, level: u32) -> i64 {
    let (c0, r0, c1, r1) = tile_range(w, level);
    (c1 - c0) * (r1 - r0)
}

/// The squares of the area: the coarsest level first, then from south to north, west to east.
pub fn plan(w: &World, levels: &[u32]) -> Result<Vec<Square>, String> {
    let mut levels = levels.to_vec();
    levels.sort_unstable();
    levels.dedup();
    let mut out = Vec::new();
    let n = FULL / TILE as i64;
    for &level in levels.iter().rev() {
        let t = (TILE as i64) << level;
        let (c0, r0, c1, r1) = tile_range(w, level);
        for fr in r0.div_euclid(n)..(r1 + n - 1).div_euclid(n) {
            for fc in c0.div_euclid(n)..(c1 + n - 1).div_euclid(n) {
                let (a, b) = (c0.max(fc * n), r0.max(fr * n));
                let (c, d) = (c1.min(fc * n + n), r1.min(fr * n + n));
                let (ix, iy) = (fc << level, fr << level);
                let name = stem(ix, iy, level, 0);
                out.push(Square {
                    ix,
                    iy,
                    photo: Photo {
                        level,
                        stem: name.ok_or("no picture file can be named for a place so far out")?,
                        x0: a * t,
                        y0: b * t,
                        x1: c * t,
                        y1: d * t,
                        width: (c - a) as usize * TILE,
                        height: (d - b) as usize * TILE,
                    },
                });
            }
        }
    }
    Ok(out)
}

/// The levels of the text `3` or `1-4`.
pub fn parse_levels(text: &str) -> Option<Vec<u32>> {
    let digit = |s: &str| match s.as_bytes() {
        [d @ b'1'..=b'9'] => Some(u32::from(d - b'0')),
        _ => None,
    };
    let (a, b) = match text.split_once('-') {
        Some((a, b)) => (digit(a)?, digit(b)?),
        None => (digit(text)?, digit(text)?),
    };
    (a <= b).then(|| (a..=b).collect())
}

/// The zoom of a WebMercator source (tiles of 256 px) whose pixels are about as large as those of
/// the level, within `zooms`; None: even the finest one would be enlarged more than twofold.
pub fn zoom_for(level: u32, zooms: (u32, u32)) -> Option<u32> {
    let z = (18 - level).max(zooms.0).min(zooms.1);
    let units = UNITS_PER_DEG * 360.0 / (256u64 << z) as f64;
    (units / f64::from(1u32 << level) <= 2.0).then_some(z)
}

/// World x -> pixel of the WebMercator world of a zoom.
pub fn merc_x(mx: f64, zoom: u32) -> f64 {
    (mx / UNITS_PER_DEG / 360.0 + 0.5) * (256u64 << zoom) as f64
}

/// Latitude in degrees -> pixel of the WebMercator world of a zoom, from the north.
pub fn merc_lat(lat: f64, zoom: u32) -> f64 {
    let y = lat.to_radians().tan().asinh() / (2.0 * std::f64::consts::PI);
    (0.5 - y) * (256u64 << zoom) as f64
}

/// World y -> pixel of the WebMercator world of a zoom, from the north.  The two y axes are up to
/// tens of kilometres apart, so the way leads through the latitude.
pub fn merc_y(my: f64, zoom: u32) -> f64 {
    merc_lat(world_to_lonlat(0.0, my).1, zoom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(stem(-0xD05, 0x450, 4, 0).unwrap(), "1D054505");
        assert_eq!(stem(0x128, 0x6E0, 3, 0).unwrap(), "81286E04");
        let mut seen = std::collections::HashSet::new();
        for part in [0, 1, 31] {
            for ix in [-0x1FFF, -0x1000, -1, 0, 1, 0x1000, 0x1FFF] {
                for iy in [-0x1FFF, -1, 0, 1, 0xFFF, 0x1000] {
                    let s = stem(ix, iy, 4, part).unwrap();
                    assert!(s.len() == 8 && seen.insert(s), "{ix} {iy} {part}");
                }
            }
        }
        assert_eq!(stem(0x2000, 0, 4, 0), None);
    }

    #[test]
    fn a_plan_covers_the_area_once() {
        for b in [
            [10.9, 54.35, 11.1, 54.45],
            [174.7, -36.9, 174.9, -36.8],
            [-0.05, -0.05, 0.05, 0.05],
            [-122.5, 37.7, -121.9, 37.9],
        ] {
            let w = to_world(&b).unwrap();
            for level in 1..=9 {
                let p = plan(&w, &[level]).unwrap();
                let (mut area, mut ext) = (0, [i64::MAX, i64::MAX, i64::MIN, i64::MIN]);
                for s in p.iter().map(|q| &q.photo) {
                    assert_eq!(s.x1 - s.x0, (s.width as i64) << level);
                    assert!(s.width <= 4096 && s.height <= 4096 && s.width % TILE == 0);
                    area += (s.x1 - s.x0) * (s.y1 - s.y0);
                    ext = [
                        ext[0].min(s.x0),
                        ext[1].min(s.y0),
                        ext[2].max(s.x1),
                        ext[3].max(s.y1),
                    ];
                }
                assert_eq!(area, (ext[2] - ext[0]) * (ext[3] - ext[1]), "{b:?} {level}");
                assert!(ext[0] as f64 <= w[0] && ext[1] as f64 <= w[1]);
                assert!(ext[2] as f64 >= w[2] && ext[3] as f64 >= w[3]);
                let tiles: usize = p.iter().map(|q| q.photo.width * q.photo.height).sum();
                assert_eq!(count_tiles(&w, level) as usize, tiles / TILE / TILE);
            }
        }
    }

    #[test]
    fn bad_areas_and_levels() {
        for b in [
            [11.0, 54.0, 10.0, 55.0],
            [10.0, 55.0, 11.0, 54.0],
            [10.0, 54.0, 10.0, 55.0],
            [10.0, 54.0, 11.0, 86.0],
            [f64::NAN, 54.0, 11.0, 55.0],
        ] {
            assert!(to_world(&b).is_err(), "{b:?}");
        }
        assert_eq!(parse_levels("2-4"), Some(vec![2, 3, 4]));
        assert_eq!(parse_levels("9"), Some(vec![9]));
        for t in ["", "0", "4-2", "1-10", "a", "1-"] {
            assert_eq!(parse_levels(t), None, "{t}");
        }
        assert_eq!(zoom_for(2, (0, 14)), None);
        assert_eq!(zoom_for(3, (0, 14)), Some(14));
        assert_eq!(zoom_for(9, (12, 17)), Some(12));
    }
}
