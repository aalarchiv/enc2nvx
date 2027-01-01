// SPDX-License-Identifier: AGPL-3.0-or-later
//! The pictures of a layer from WebMercator tiles.
//!
//! A pixel of a picture is a square of world units, a pixel of the source one of WebMercator.  In
//! x the two differ by a constant factor, in y the way leads through the latitude, row by row.
//! Within one tile of 256 px both are straight to 0.001 px, so tile by tile is resampled: with a
//! Hamming filter when it gets smaller, linearly when it gets larger.
//!
//! A plotter has no transparent colour: it draws every pixel of a picture file and the chart only
//! beside the files.  So a file is a rectangle with imagery in every pixel; a square of the plan
//! is cut to its imagery, and becomes several files when that is no rectangle.

use crate::photogrid::{merc_x, merc_y, stem, Photo, Square, World, PARTS, TILE};
use crate::tiles::Window;

/// Above this level a picture ends at the area: whole tiles would reach far beyond it.
const WHOLE_TILES: u32 = 4;
/// Pixels: rectangles are first looked for in blocks of this size.
const BLOCK: usize = 32;
/// Fraction bits of the filter weights.
const BITS: u32 = 22;

/// The weights of a filter for one axis: for each pixel the first source pixel and its weights.
/// `smaller`: Hamming, otherwise linear.
fn weights(size: usize, from: f64, to: f64, n: usize, smaller: bool) -> Vec<(usize, Vec<i32>)> {
    let (from, to) = (from as f32, to as f32);
    let scale = f64::from(to - from) / n as f64;
    let stretch = scale.max(1.0);
    let filter = |x: f64| {
        let x = x.abs();
        if x >= 1.0 {
            0.0
        } else if !smaller {
            1.0 - x
        } else if x == 0.0 {
            1.0
        } else {
            let x = x * std::f64::consts::PI;
            x.sin() / x * (0.54 + 0.46 * x.cos())
        }
    };
    (0..n)
        .map(|k| {
            let center = f64::from(from) + (k as f64 + 0.5) * scale;
            let a = ((center - stretch + 0.5) as i64).max(0) as usize;
            let b = ((center + stretch + 0.5) as i64).clamp(0, size as i64) as usize;
            let w: Vec<f64> = (a..b)
                .map(|x| filter((x as f64 - center + 0.5) / stretch))
                .collect();
            let sum: f64 = w.iter().sum();
            let sum = if sum == 0.0 { 1.0 } else { sum };
            let unit = f64::from(1u32 << BITS);
            (
                a,
                w.iter().map(|v| (v / sum * unit).round() as i32).collect(),
            )
        })
        .collect()
}

/// A picture of `w` columns (4 bytes per pixel, colours multiplied by alpha) -> one tile.
fn resample(px: &[u8], w: usize, x: &[(usize, Vec<i32>)], y: &[(usize, Vec<i32>)]) -> Vec<u8> {
    let half = 1i32 << (BITS - 1);
    let clip = |v: i32| (v >> BITS).clamp(0, 255) as u8;
    let h = px.len() / 4 / w;
    let n = x.len();
    let mut mid = vec![0u8; 4 * n * h];
    for (src, dst) in px.chunks_exact(4 * w).zip(mid.chunks_exact_mut(4 * n)) {
        for ((at, k), d) in x.iter().zip(dst.chunks_exact_mut(4)) {
            let mut s = [half; 4];
            for (p, k) in src[4 * at..].chunks_exact(4).zip(k) {
                for c in 0..4 {
                    s[c] += i32::from(p[c]) * k;
                }
            }
            d.copy_from_slice(&s.map(clip));
        }
    }
    let mut out = vec![0u8; 4 * n * y.len()];
    let mut sum = vec![0i32; 4 * n];
    for ((at, k), dst) in y.iter().zip(out.chunks_exact_mut(4 * n)) {
        sum.fill(half);
        for (row, k) in mid[4 * n * at..].chunks_exact(4 * n).zip(k) {
            for (s, p) in sum.iter_mut().zip(row) {
                *s += i32::from(*p) * k;
            }
        }
        for (d, s) in dst.iter_mut().zip(&sum) {
            *d = clip(*s);
        }
    }
    out
}

fn premultiply(px: &mut [u8]) {
    for p in px.chunks_exact_mut(4).filter(|p| p[3] != 255) {
        for c in 0..3 {
            let v = u32::from(p[c]) * u32::from(p[3]) + 128;
            p[c] = (((v >> 8) + v) >> 8) as u8;
        }
    }
}

fn unmultiply(px: &mut [u8]) {
    for p in px.chunks_exact_mut(4).filter(|p| p[3] != 255 && p[3] != 0) {
        for c in 0..3 {
            p[c] = (255 * u32::from(p[c]) / u32::from(p[3])).min(255) as u8;
        }
    }
}

/// A yes or no for every pixel.
struct Mask {
    w: usize,
    h: usize,
    on: Vec<bool>,
}

impl Mask {
    fn all(&self, x0: usize, y0: usize, x1: usize, y1: usize) -> bool {
        (y0..y1).all(|y| self.on[y * self.w + x0..y * self.w + x1].iter().all(|v| *v))
    }

    fn clear(&mut self, r: Rect) {
        for y in r.1..r.3 {
            self.on[y * self.w + r.0..y * self.w + r.2].fill(false);
        }
    }

    fn count(&self) -> usize {
        self.on.iter().filter(|v| **v).count()
    }
}

/// left, top, right, bottom in pixels
type Rect = (usize, usize, usize, usize);

/// (area, x, y, width, height) of the largest rectangle that is on.
fn largest(m: &Mask) -> (usize, usize, usize, usize, usize) {
    let mut best = (0, 0, 0, 0, 0);
    let mut high = vec![0usize; m.w + 1];
    let mut stack: Vec<(usize, usize)> = Vec::new();
    for y in 0..m.h {
        for (h, on) in high.iter_mut().zip(&m.on[y * m.w..(y + 1) * m.w]) {
            *h = if *on { *h + 1 } else { 0 };
        }
        stack.clear();
        for (x, &h) in high.iter().enumerate() {
            let mut left = x;
            while let Some(&(at, k)) = stack.last().filter(|s| s.1 >= h) {
                stack.pop();
                left = at;
                if k * (x - left) > best.0 {
                    best = (k * (x - left), left, y + 1 - k, x - left, k);
                }
            }
            stack.push((left, h));
        }
    }
    best
}

/// Rectangles that do not overlap and have imagery in every pixel, the largest first.  Imagery
/// that is one rectangle gives exactly that; along other outlines a narrow rim can be left out.
fn covered_rects(have: &Mask) -> Vec<Rect> {
    let row_on = |y: usize| have.on[y * have.w..(y + 1) * have.w].iter().any(|v| *v);
    let col_on = |x: usize| (0..have.h).any(|y| have.on[y * have.w + x]);
    let (Some(oy), Some(ox)) = (
        (0..have.h).find(|y| row_on(*y)),
        (0..have.w).find(|x| col_on(*x)),
    ) else {
        return Vec::new();
    };
    let ey = (0..have.h).rfind(|y| row_on(*y)).map_or(0, |y| y + 1);
    let ex = (0..have.w).rfind(|x| col_on(*x)).map_or(0, |x| x + 1);
    if have.all(ox, oy, ex, ey) {
        return vec![(ox, oy, ex, ey)];
    }
    let mut free = Mask {
        w: have.w,
        h: have.h,
        on: have.on.clone(),
    };
    let mut out = Vec::new();
    let mut block = BLOCK;
    while out.len() < PARTS as usize {
        let (h, w) = ((ey - oy) / block, (ex - ox) / block);
        if h == 0 || w == 0 {
            break; // imagery narrower than a block
        }
        let mut b = Mask {
            w,
            h,
            on: Vec::with_capacity(w * h),
        };
        for y in 0..h {
            for x in 0..w {
                let (x, y) = (ox + x * block, oy + y * block);
                b.on.push(free.all(x, y, x + block, y + block));
            }
        }
        let (area, x, y, w, h) = largest(&b);
        if area == 0 {
            if block <= BLOCK / 4 {
                break;
            }
            block /= 2; // once more along the outline, with smaller blocks
            continue;
        }
        let (mut x0, mut y0) = (ox + x * block, oy + y * block);
        let (mut x1, mut y1) = (x0 + w * block, y0 + h * block);
        for _ in 0..block {
            // to the pixel, one row or column on every side in turn
            let before = (x0, y0, x1, y1);
            x0 -= usize::from(x0 > 0 && free.all(x0 - 1, y0, x0, y1));
            x1 += usize::from(x1 < free.w && free.all(x1, y0, x1 + 1, y1));
            y0 -= usize::from(y0 > 0 && free.all(x0, y0 - 1, x1, y0));
            y1 += usize::from(y1 < free.h && free.all(x0, y1, x1, y1 + 1));
            if before == (x0, y0, x1, y1) {
                break;
            }
        }
        out.push((x0, y0, x1, y1));
        free.clear((x0, y0, x1, y1));
    }
    out
}

/// Keeps a file: its name without the extension, its bytes.
pub type Save<'a> = dyn FnMut(&str, &[u8]) -> Result<(), String> + 'a;

/// What became of a square of the plan.
#[derive(Default)]
pub struct Made {
    /// the files that were written
    pub photos: Vec<Photo>,
    pub tiles: usize,
    pub bytes: u64,
    /// pixels inside the area, and those of them in a file
    pub wanted: usize,
    pub covered: usize,
}

/// Makes the files of one square from the zoom `zoom` of a source; without any imagery there is
/// none.  `name` gives the names of the parts in turn, `save` takes a name and the bytes.
pub fn make(
    q: &Square,
    area: &World,
    zoom: u32,
    src: &mut Window,
    taken: &dyn Fn(&str) -> bool,
    save: &mut Save,
) -> Result<Made, String> {
    let p = &q.photo;
    let (w, h, s) = (p.width, p.height, 1i64 << p.level);
    let ex: Vec<f64> = (0..=w as i64)
        .map(|k| merc_x((p.x0 + k * s) as f64, zoom))
        .collect();
    let ey: Vec<f64> = (0..=h as i64)
        .map(|k| merc_y((p.y1 - k * s) as f64, zoom))
        .collect();
    let mut rgb = vec![0u8; 3 * w * h];
    let mut have = Mask {
        w,
        h,
        on: vec![false; w * h],
    };
    for row in (0..h).step_by(TILE) {
        for col in (0..w).step_by(TILE) {
            let (x0, x1, y0, y1) = (ex[col], ex[col + TILE], ey[row], ey[row + TILE]);
            // the filter reaches over the rim
            let k = ((x1 - x0) / TILE as f64).max(1.0).ceil() as i64 + 1;
            let win = (
                x0.floor() as i64 - k,
                y0.floor() as i64 - k,
                x1.ceil() as i64 + k,
                y1.ceil() as i64 + k,
            );
            let Some(mut px) = src.read(zoom, win)? else {
                continue;
            };
            premultiply(&mut px);
            let (sw, sh) = ((win.2 - win.0) as usize, (win.3 - win.1) as usize);
            let (ax, ay) = (win.0 as f64, win.1 as f64);
            // the same filter for both axes
            let smaller = x1 - x0 > TILE as f64;
            let fx = weights(sw, x0 - ax, x1 - ax, TILE, smaller);
            let fy = weights(sh, y0 - ay, y1 - ay, TILE, smaller);
            let mut tile = resample(&px, sw, &fx, &fy);
            unmultiply(&mut tile);
            for (y, line) in tile.chunks_exact(4 * TILE).enumerate() {
                let at = (row + y) * w + col;
                for (x, v) in line.chunks_exact(4).enumerate() {
                    rgb[3 * (at + x)..3 * (at + x) + 3].copy_from_slice(&v[..3]);
                    have.on[at + x] = v[3] >= 128;
                }
            }
        }
    }
    let (px0, py1, sf) = (p.x0 as f64, p.y1 as f64, s as f64);
    if p.level > WHOLE_TILES {
        for y in 0..h {
            let my = py1 - (y as f64 + 0.5) * sf;
            for x in 0..w {
                let mx = px0 + (x as f64 + 0.5) * sf;
                have.on[y * w + x] &= my > area[1] && my < area[3] && mx > area[0] && mx < area[2];
            }
        }
    }
    let mut made = Made::default();
    let mut rest = Mask {
        w,
        h,
        on: vec![true; w * h],
    };
    let mut part = 0;
    for r in covered_rects(&have) {
        let name = loop {
            let n = (part < PARTS)
                .then(|| stem(q.ix, q.iy, p.level, part))
                .flatten();
            part += 1;
            match n {
                Some(n) if taken(&n) => {}
                Some(n) => break Some(n),
                None => break None,
            }
        };
        let Some(name) = name else {
            break; // all names of this square are in use: the rest counts as a gap
        };
        let (rw, rh) = (r.2 - r.0, r.3 - r.1);
        let mut cut = Vec::with_capacity(3 * rw * rh);
        for y in r.1..r.3 {
            cut.extend_from_slice(&rgb[3 * (y * w + r.0)..3 * (y * w + r.2)]);
        }
        let file = crate::photofile::picture(&cut, rw, rh);
        save(&name, &file)?;
        made.tiles += rw.div_ceil(TILE) * rh.div_ceil(TILE);
        made.bytes += file.len() as u64;
        made.photos.push(Photo {
            level: p.level,
            stem: name,
            x0: p.x0 + r.0 as i64 * s,
            x1: p.x0 + r.2 as i64 * s,
            y0: p.y1 - r.3 as i64 * s,
            y1: p.y1 - r.1 as i64 * s,
            width: rw,
            height: rh,
        });
        rest.clear(r);
    }
    // the part of the square inside the area, without two pixels at its rim
    let cut = |v: f64, n: usize| v.clamp(0.0, n as f64) as usize;
    let (a, b) = (
        cut(((py1 - area[3]) / sf + 2.0).ceil(), h),
        cut(((py1 - area[1]) / sf - 2.0).floor(), h),
    );
    let (c, d) = (
        cut(((area[0] - px0) / sf + 2.0).ceil(), w),
        cut(((area[2] - px0) / sf - 2.0).floor(), w),
    );
    if b > a && d > c {
        let inner = Mask {
            w: d - c,
            h: b - a,
            on: (a..b)
                .flat_map(|y| rest.on[y * w + c..y * w + d].to_vec())
                .collect(),
        };
        made.wanted = inner.on.len();
        made.covered = made.wanted - inner.count();
    }
    Ok(made)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(f: impl Fn(i64, i64) -> bool) -> Mask {
        let n = 1024;
        let on = (0..n * n)
            .map(|i| f((i % n) as i64, (i / n) as i64))
            .collect();
        Mask { w: n, h: n, on }
    }

    #[test]
    fn rectangles_hold_imagery_only() {
        let all = [(0, 0, 1024, 1024)];
        assert_eq!(covered_rects(&mask(|_, _| true)), all);
        assert!(covered_rects(&mask(|_, _| false)).is_empty());
        let r = covered_rects(&mask(|x, y| x > 36 && x < 991 && y > 58 && y < 700));
        assert_eq!(r, [(37, 59, 991, 700)]);
        for (what, m) in [
            (
                "disc",
                mask(|x, y| (x - 512).pow(2) + (y - 500).pow(2) < 480 * 480),
            ),
            ("corner", mask(|x, y| x + y < 1100)),
            ("hole", mask(|x, y| (x - 500).abs() + (y - 480).abs() > 90)),
        ] {
            let mut left = Mask {
                w: m.w,
                h: m.h,
                on: m.on.clone(),
            };
            for r in covered_rects(&m) {
                // all on, and not yet taken by another one
                assert!(left.all(r.0, r.1, r.2, r.3), "{what} {r:?}");
                left.clear(r);
            }
            assert!(left.count() * 100 < m.count() * 15, "{what}");
        }
    }

    #[test]
    fn resampling_keeps_flat_colours_and_places() {
        // 40 source pixels, the left half dark, become 20
        let px: Vec<u8> = (0..40 * 40)
            .flat_map(|i| {
                if i % 40 < 20 {
                    [10, 20, 30, 255]
                } else {
                    [210, 120, 230, 255]
                }
            })
            .collect();
        let k = weights(40, 0.0, 40.0, 20, true);
        let out = resample(&px, 40, &k, &k);
        assert_eq!(out[..4], [10, 20, 30, 255]);
        assert_eq!(out[4 * 19..4 * 20], [210, 120, 230, 255]);
        let red: Vec<u8> = out[..80].chunks(4).map(|p| p[0]).collect();
        assert!(red[8] < 20 && red[11] > 200, "{red:?}");
        // and back to alpha
        let mut p = [200, 100, 50, 128, 9, 9, 9, 255];
        premultiply(&mut p);
        unmultiply(&mut p);
        assert!(p[0].abs_diff(200) <= 1 && p[4..] == [9, 9, 9, 255], "{p:?}");
    }
}
