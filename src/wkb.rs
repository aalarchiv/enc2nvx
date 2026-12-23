// SPDX-License-Identifier: AGPL-3.0-or-later
//! Well-known binary (as OGR exports it) -> primitive + geographic parts, with Z of points.

use crate::feature::Prim;

/// A parsed geometry (2D; Z kept separately for points).
#[derive(Clone, Debug, PartialEq)]
pub enum Geom {
    Point(f64, f64, Option<f64>),
    Line(Vec<(f64, f64)>),
    Polygon(Vec<Vec<(f64, f64)>>),
    /// MultiPoint (4), MultiLineString (5), MultiPolygon (6), GeometryCollection (7); with
    /// the Z flag of the collection itself
    Multi(u32, Vec<Geom>, bool),
}

#[derive(Debug)]
pub struct WkbError(pub String);

struct Rd<'a> {
    b: &'a [u8],
    pos: usize,
}

impl Rd<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], WkbError> {
        let s = self
            .b
            .get(self.pos..self.pos + N)
            .ok_or_else(|| WkbError("WKB truncated".into()))?;
        self.pos += N;
        Ok(s.try_into().expect("length checked"))
    }
    fn u32(&mut self, le: bool) -> Result<u32, WkbError> {
        let a = self.take::<4>()?;
        Ok(if le {
            u32::from_le_bytes(a)
        } else {
            u32::from_be_bytes(a)
        })
    }
    fn f64(&mut self, le: bool) -> Result<f64, WkbError> {
        let a = self.take::<8>()?;
        Ok(if le {
            f64::from_le_bytes(a)
        } else {
            f64::from_be_bytes(a)
        })
    }
    fn points(&mut self, n: u32, dim: usize, le: bool) -> Result<Vec<(f64, f64)>, WkbError> {
        let mut out = Vec::new();
        for _ in 0..n {
            let x = self.f64(le)?;
            let y = self.f64(le)?;
            for _ in 2..dim {
                self.f64(le)?;
            }
            out.push((x, y));
        }
        Ok(out)
    }
}

fn geom(r: &mut Rd) -> Result<Geom, WkbError> {
    let le = r.take::<1>()?[0] == 1;
    let raw = r.u32(le)?;
    let flag_z = raw & 0x8000_0000 != 0; // old-style 2.5D flag
    let t = raw & 0x3FFF_FFFF;
    let base = t % 1000;
    let iso = t / 1000;
    let dim =
        2 + match iso {
            1 | 3 => 2,
            2 => 1,
            _ => 0,
        } + usize::from(flag_z);
    match base {
        1 => {
            let x = r.f64(le)?;
            let y = r.f64(le)?;
            let mut z = None;
            for k in 2..dim {
                let v = r.f64(le)?;
                if k == 2 {
                    z = Some(v);
                }
            }
            Ok(Geom::Point(x, y, z))
        }
        2 => {
            let n = r.u32(le)?;
            Ok(Geom::Line(r.points(n, dim, le)?))
        }
        3 => {
            let nr = r.u32(le)?;
            let mut rings = Vec::new();
            for _ in 0..nr {
                let n = r.u32(le)?;
                rings.push(r.points(n, dim, le)?);
            }
            Ok(Geom::Polygon(rings))
        }
        4..=7 => {
            let n = r.u32(le)?;
            let mut subs = Vec::new();
            for _ in 0..n {
                subs.push(geom(r)?);
            }
            Ok(Geom::Multi(base, subs, dim >= 3))
        }
        _ => Err(WkbError(format!("unsupported WKB geometry type {raw}"))),
    }
}

/// Parses one WKB geometry.
pub fn parse(b: &[u8]) -> Result<Geom, WkbError> {
    geom(&mut Rd { b, pos: 0 })
}

/// Geographic parts of a geometry: primitive, parts, and the Z of the points (`None` when
/// the geometry is no Point / MultiPoint with Z).
pub type Parts = (Prim, Vec<Ring>, Option<Vec<Option<f64>>>);

/// A geographic polyline or ring.
pub type Ring = Vec<(f64, f64)>;

/// (prim, parts) of one geometry; Err for a geometry type without a primitive.  Lines need
/// two points; Multi* members are flattened; a collection gives its areas if it has any,
/// else its lines, else its points.  The parts may be empty.
fn raw_parts(g: &Geom) -> Result<(Prim, Vec<Ring>), ()> {
    Ok(match g {
        Geom::Point(x, y, _) => (Prim::Point, vec![vec![(*x, *y)]]),
        Geom::Line(p) if p.len() >= 2 => (Prim::Line, vec![p.clone()]),
        Geom::Line(_) => (Prim::Line, vec![]),
        Geom::Polygon(r) => (Prim::Area, r.clone()),
        Geom::Multi(4, subs, _) => {
            let mut ps = Vec::new();
            for s in subs {
                match s {
                    Geom::Point(x, y, _) => ps.push(vec![(*x, *y)]),
                    _ => return Err(()),
                }
            }
            (Prim::Point, ps)
        }
        Geom::Multi(5, subs, _) => {
            let mut ls = Vec::new();
            for s in subs {
                match s {
                    Geom::Line(p) if p.len() >= 2 => ls.push(p.clone()),
                    Geom::Line(_) => {}
                    _ => return Err(()),
                }
            }
            (Prim::Line, ls)
        }
        Geom::Multi(6, subs, _) => {
            let mut rs = Vec::new();
            for s in subs {
                match s {
                    Geom::Polygon(r) => rs.extend(r.iter().cloned()),
                    _ => return Err(()),
                }
            }
            (Prim::Area, rs)
        }
        Geom::Multi(_, subs, _) => {
            let (mut a, mut l, mut p) = (vec![], vec![], vec![]);
            for s in subs {
                let (prim, ps) = raw_parts(s)?;
                match prim {
                    Prim::Area => a.extend(ps),
                    Prim::Line => l.extend(ps),
                    Prim::Point => p.extend(ps),
                }
            }
            if !a.is_empty() {
                (Prim::Area, a)
            } else if !l.is_empty() {
                (Prim::Line, l)
            } else {
                (Prim::Point, p)
            }
        }
    })
}

/// (prim, parts, z) or None when the geometry has no usable part.
pub fn parts(g: &Geom) -> Option<Parts> {
    let (prim, ps) = raw_parts(g).ok()?;
    if ps.is_empty() {
        return None;
    }
    let z = match g {
        Geom::Point(_, _, Some(z)) => Some(vec![Some(*z)]),
        Geom::Multi(4, subs, true) => Some(
            subs.iter()
                .map(|s| match s {
                    Geom::Point(_, _, z) => *z,
                    _ => None,
                })
                .collect(),
        ),
        _ => None,
    };
    Some((prim, ps, z))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn le_point(x: f64, y: f64, z: Option<f64>) -> Vec<u8> {
        let mut b = vec![1u8];
        let t: u32 = if z.is_some() { 0x8000_0001 } else { 1 };
        b.extend(t.to_le_bytes());
        b.extend(x.to_le_bytes());
        b.extend(y.to_le_bytes());
        if let Some(z) = z {
            b.extend(z.to_le_bytes());
        }
        b
    }

    #[test]
    fn multipoint_z() {
        let mut b = vec![1u8];
        b.extend(0x8000_0004u32.to_le_bytes());
        b.extend(2u32.to_le_bytes());
        b.extend(le_point(1.0, 2.0, Some(3.5)));
        b.extend(le_point(4.0, 5.0, Some(6.0)));
        let (prim, ps, z) = parts(&parse(&b).unwrap()).unwrap();
        assert_eq!(prim, Prim::Point);
        assert_eq!(ps, vec![vec![(1.0, 2.0)], vec![(4.0, 5.0)]]);
        assert_eq!(z, Some(vec![Some(3.5), Some(6.0)]));
    }

    #[test]
    fn collection_prefers_areas_then_lines() {
        let line = Geom::Line(vec![(0.0, 0.0), (1.0, 1.0)]);
        let short = Geom::Line(vec![(0.0, 0.0)]);
        let pt = Geom::Point(1.0, 1.0, None);
        let gc = Geom::Multi(7, vec![pt.clone(), short, line], false);
        assert_eq!(parts(&gc).unwrap().0, Prim::Line);
        assert!(parts(&Geom::Multi(7, vec![], false)).is_none());
        assert!(parts(&Geom::Multi(5, vec![pt], false)).is_none());
    }

    #[test]
    fn truncated_is_an_error() {
        assert!(parse(&le_point(1.0, 2.0, None)[..12]).is_err());
    }
}
