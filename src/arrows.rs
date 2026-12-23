// SPDX-License-Identifier: AGPL-3.0-or-later
//! Direction arrows of traffic lanes and one-way tracks.  The chart engine draws no symbol from the S-57 attribute
//! ORIENT; chart cells carry the traffic direction of a lane as geometry instead: small
//! arrow-shaped polygons of the internal class `trflne`, stroked like the lane outline.
//!
//! Every lane AREA (TSSLPT, RCTLPT, DWRTPT, TWRTPT) with ORIENT gets arrows along its axis
//! through an inner point, sized from the lane (length 0.5 x the lane width, at most 0.4 x the
//! lane's length along ORIENT), one every `ARROW_SPACING` arrow lengths; an arrow that does not
//! lie inside the lane is shrunk (twice at most) or left out.  A two-way lane (TRAFIC 4) gets
//! arrows with two heads.  One-way tracks (`TRACK_CLASSES` lines, TRAFIC 1 / 2 / 3, with ORIENT)
//! get the same arrows along the line.  The arrows are derived features: the report counts the
//! input lanes, not the arrows.  Their corners are not on the integer grid yet (the writer rounds
//! them).
//!
//! A recommended traffic lane POINT (RCTLPT) is different: a plotter draws it as an arrow to the
//! north whatever ORIENT is, so the point itself is written as an outline (`route_point`).

use crate::feature::{Prim, Pt, Value};
use crate::geos::{self, Geom, Geos, GeosError};
use crate::layout::cell_band;
use crate::prepare::{Derived, PFeature};
use crate::pyfmt::{py_float, py_floordiv, py_hypot, py_mod};

const ARROW_CLASSES: &[&str] = &["TSSLPT", "RCTLPT", "DWRTPT", "TWRTPT"];
/// Not RCRTCL: plotters hide it with the default chart details, its arrows would stand alone.
const TRACK_CLASSES: &[&str] = &["RECTRC", "DWRTCL"];
/// Length of a track or point arrow in pixels at the coarsest view level of the usage band.
const ARROW_PIXELS: u32 = 12;
/// The coarsest view level of the usage bands 1..6.
const COARSEST: [u32; 6] = [11, 9, 7, 5, 3, 1];
/// A cell without a usage band in its name (GeoJSON).
const DEFAULT_BAND: u8 = 4;
/// The class of the arrows.
pub const ARROW_CLASS: &str = "trflne";
/// Arrow lengths between two arrows of one lane.
const ARROW_SPACING: f64 = 6.0;
/// World units: below that a lane gets no arrow.
const MIN_LENGTH: f64 = 40.0;
/// Shaft width, head width, head length (x the arrow length).
const SHAFT: f64 = 0.22;
const HEAD_W: f64 = 0.55;
const HEAD_L: f64 = 0.38;

/// Python's min(a, b) / max(a, b) of two floats (the first wins a tie).
fn min2(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}

fn max2(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}

/// The closed ring of an arrow centred on (cx, cy) along the unit vector (ux, uy); `two_way`: a
/// head at both ends.
fn ring_along(cx: f64, cy: f64, ux: f64, uy: f64, length: f64, two_way: bool) -> Vec<(f64, f64)> {
    let (nx, ny) = (-uy, ux); // across, to the left
    let h = length / 2.0;
    let sw = SHAFT * length / 2.0;
    let hw = HEAD_W * length / 2.0;
    let hl = HEAD_L * length;
    let one = [
        (-h, -sw),
        (h - hl, -sw),
        (h - hl, -hw),
        (h, 0.0),
        (h - hl, hw),
        (h - hl, sw),
        (-h, sw),
    ];
    let two = [
        (-h, 0.0),
        (hl - h, -hw),
        (hl - h, -sw),
        (h - hl, -sw),
        (h - hl, -hw),
        (h, 0.0),
        (h - hl, hw),
        (h - hl, sw),
        (hl - h, sw),
        (hl - h, hw),
    ];
    let local: &[(f64, f64)] = if two_way { &two } else { &one };
    let mut ring: Vec<(f64, f64)> = local
        .iter()
        .map(|&(a, b)| (cx + a * ux + b * nx, cy + a * uy + b * ny))
        .collect();
    ring.push(ring[0]);
    ring
}

/// The closed ring of an arrow centred on (cx, cy), pointing to the true bearing `orient_deg`
/// (clockwise from north; world x = east, y = north).
pub fn arrow_ring(
    cx: f64,
    cy: f64,
    orient_deg: f64,
    length: f64,
    two_way: bool,
) -> Vec<(f64, f64)> {
    let t = orient_deg.to_radians();
    ring_along(cx, cy, t.sin(), t.cos(), length, two_way)
}

fn attr<'a>(attrs: &'a [(String, Value)], acr: &str) -> Option<&'a Value> {
    attrs.iter().find(|(k, _)| k == acr).map(|(_, v)| v)
}

/// ORIENT as a bearing 0 <= b < 360.
fn orient_of(attrs: &[(String, Value)]) -> Option<f64> {
    let v = match attr(attrs, "ORIENT")? {
        Value::Null | Value::List(_) | Value::Map(_) => return None,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Int(i) => *i as f64,
        Value::Float(v) => *v,
        Value::Str(s) => py_float(s)?,
    };
    Some(py_mod(v, 360.0))
}

/// TRAFIC 1..4 (1 inbound, 2 outbound, 3 one-way, 4 two-way), or 0.
fn traffic_of(attrs: &[(String, Value)]) -> u8 {
    let v = match attr(attrs, "TRAFIC") {
        Some(Value::Int(i)) => *i as f64,
        Some(Value::Float(v)) => *v,
        _ => return 0,
    };
    (1..=4).find(|&t| f64::from(t) == v).unwrap_or(0)
}

/// The length (world units) of a track or point arrow in the cell `name`: `ARROW_PIXELS` at the
/// coarsest view level of its usage band.
fn nominal_length(name: &str) -> f64 {
    let band = cell_band(name).unwrap_or(DEFAULT_BAND);
    max2(
        MIN_LENGTH,
        f64::from(ARROW_PIXELS << COARSEST[usize::from(band) - 1]),
    )
}

/// The polygons of a geometry when it has any (a collection keeps its polygon members and the
/// members of its multipolygons); None when nothing polygonal remains.
fn polys_only<'g>(g: &'g Geos, p: Geom<'g>) -> Result<Option<Geom<'g>>, GeosError> {
    if p.is_empty()? {
        return Ok(None);
    }
    let t = p.type_id();
    if t == geos::POLYGON || t == geos::MULTIPOLYGON {
        return Ok(Some(p));
    }
    if t != geos::COLLECTION {
        return Ok(None);
    }
    let members = p.members()?;
    let mut subs: Vec<Geom> = Vec::new();
    for m in &members {
        if m.type_id() == geos::MULTIPOLYGON {
            subs.extend(m.members()?);
        }
    }
    let mut refs: Vec<&Geom> = Vec::new();
    for m in &members {
        if m.type_id() == geos::POLYGON && !m.is_empty()? {
            refs.push(m);
        }
    }
    refs.extend(subs.iter());
    if refs.is_empty() {
        return Ok(None);
    }
    Ok(Some(g.multipolygon(&refs)?))
}

/// A ring for the polygon constructor: closed by repeating the first point when open.
fn closed(r: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut r = r.to_vec();
    if r.len() == 3 || r.first() != r.last() {
        r.push(r[0]);
    }
    r
}

/// The (Multi)Polygon of an area's rings: shell + holes when that is a valid polygon, else the
/// even-odd union of the repaired rings; None when nothing remains.
fn area_geom<'g>(g: &'g Geos, parts: &[Vec<(f64, f64)>]) -> Result<Option<Geom<'g>>, GeosError> {
    let rings: Vec<Vec<(f64, f64)>> = parts
        .iter()
        .filter(|r| r.len() >= 4)
        .map(|r| closed(r))
        .collect();
    if rings.is_empty() {
        return Ok(None);
    }
    if let Ok(p) = g.polygon(&rings) {
        if p.is_valid()? && !p.is_empty()? {
            return Ok(Some(p));
        }
    }
    let mut acc: Option<Geom> = None;
    for r in &rings {
        let Ok(p) = g.polygon(std::slice::from_ref(r)) else {
            continue;
        };
        let Ok(p) = p.make_valid() else {
            continue;
        };
        let Some(p) = polys_only(g, p)? else {
            continue;
        };
        acc = Some(match acc {
            None => p,
            Some(a) => a.symmetric_difference(&p)?,
        });
    }
    match acc {
        None => Ok(None),
        Some(a) => polys_only(g, a),
    }
}

/// (t0, t1) of the piece of the line p + t * (dx, dy) inside `poly` that holds p (t in world
/// units), or None.
fn chord(
    g: &Geos,
    poly: &Geom<'_>,
    p: (f64, f64),
    dx: f64,
    dy: f64,
    reach: f64,
) -> Result<Option<(f64, f64)>, GeosError> {
    let line = g.line(&[
        (p.0 - dx * reach, p.1 - dy * reach),
        (p.0 + dx * reach, p.1 + dy * reach),
    ])?;
    let cut = poly.intersection(&line)?;
    let pieces = if cut.type_id() >= 4 {
        cut.members()?
    } else {
        vec![cut]
    };
    let pt = g.point(p.0, p.1)?;
    for piece in &pieces {
        if piece.is_empty()? || piece.type_id() != geos::LINESTRING {
            continue;
        }
        if piece.distance(&pt)? < 1e-6 {
            let c = piece.coords()?;
            let ((ax, ay), (bx, by)) = (c[0], c[c.len() - 1]);
            let ta = (ax - p.0) * dx + (ay - p.1) * dy;
            let tb = (bx - p.0) * dx + (by - p.1) * dy;
            return Ok(Some((min2(ta, tb), max2(ta, tb))));
        }
    }
    Ok(None)
}

/// The arrow rings of one lane feature; empty when it is no lane area with ORIENT or too
/// small for an arrow.
pub fn arrows_of(g: &Geos, f: &PFeature) -> Result<Vec<Vec<(f64, f64)>>, GeosError> {
    if !ARROW_CLASSES.contains(&f.cls.as_str()) || f.prim != Prim::Area {
        return Ok(Vec::new());
    }
    let Some(orient) = orient_of(&f.attrs) else {
        return Ok(Vec::new());
    };
    let two_way = traffic_of(&f.attrs) == 4;
    let parts: Vec<Vec<(f64, f64)>> = f
        .parts
        .iter()
        .map(|r| r.iter().map(|&(x, y)| (x as f64, y as f64)).collect())
        .collect();
    let Some(mut poly) = area_geom(g, &parts)? else {
        return Ok(Vec::new());
    };
    if poly.is_empty()? {
        return Ok(Vec::new());
    }
    if poly.type_id() == geos::MULTIPOLYGON {
        // the largest piece; the first of equal ones
        let mut best: Option<(f64, Geom)> = None;
        for m in poly.members()? {
            let a = m.area()?;
            if best.as_ref().is_none_or(|(b, _)| a > *b) {
                best = Some((a, m));
            }
        }
        match best {
            Some((_, m)) => poly = m,
            None => return Ok(Vec::new()),
        }
    }
    let c = poly.centroid()?;
    let p = if poly.contains(&c)? {
        c.xy()?
    } else {
        poly.point_on_surface()?.xy()?
    };
    let t = orient.to_radians();
    let (ux, uy, nx, ny) = (t.sin(), t.cos(), -t.cos(), t.sin());
    let (minx, miny, maxx, maxy) = poly.envelope()?;
    let reach = py_hypot(maxx - minx, maxy - miny) + 1.0;
    let along = chord(g, &poly, p, ux, uy, reach)?;
    let across = chord(g, &poly, p, nx, ny, reach)?;
    let (Some(along), Some(across)) = (along, across) else {
        return Ok(Vec::new());
    };
    let width = across.1 - across.0;
    let span = along.1 - along.0;
    let length = min2(0.5 * width, 0.4 * span);
    if length < MIN_LENGTH {
        return Ok(Vec::new());
    }
    // the axis through p, recentred on the middle of the chord across (the lane's centre line)
    let mid = (across.0 + across.1) / 2.0;
    let (mut ox, mut oy) = (p.0 + mid * nx, p.1 + mid * ny);
    let seg = if poly.contains(&g.point(ox, oy)?)? {
        chord(g, &poly, (ox, oy), ux, uy, reach)?
    } else {
        None
    };
    let seg = match seg {
        Some(s) => s,
        None => {
            (ox, oy) = p;
            along
        }
    };
    let usable = (seg.1 - seg.0) - length;
    let n = (py_floordiv(usable, ARROW_SPACING * length) as i64 + 1).max(1);
    let step = if n > 1 { usable / n as f64 } else { 0.0 };
    let first = (seg.0 + seg.1) / 2.0 - step * (n - 1) as f64 / 2.0;
    let mut out = Vec::new();
    for k in 0..n {
        let s = first + k as f64 * step;
        let (cx, cy) = (ox + s * ux, oy + s * uy);
        let mut l = length;
        for _try in 0..3 {
            let ring = arrow_ring(cx, cy, orient, l, two_way);
            if poly.contains(&g.polygon(std::slice::from_ref(&ring))?)? {
                out.push(ring);
                break;
            }
            l *= 0.7;
            if l < MIN_LENGTH {
                break;
            }
        }
    }
    Ok(out)
}

/// The point at the distance `s` along the polyline; `sums`: the distance of every vertex.
fn point_at(line: &[(f64, f64)], sums: &[f64], s: f64) -> (f64, f64) {
    let mut k = 1;
    while k < line.len() - 1 && sums[k] < s {
        k += 1;
    }
    let ((ax, ay), (bx, by), d) = (line[k - 1], line[k], sums[k] - sums[k - 1]);
    let t = if d > 0.0 { (s - sums[k - 1]) / d } else { 0.0 };
    (ax + t * (bx - ax), ay + t * (by - ay))
}

/// The arrow rings of a one-way track line: centred on the line, along its local direction, in the
/// sense of ORIENT (a track may be digitised against the traffic).  No arrow without ORIENT, for a
/// two-way track, where ORIENT lies across the line and in a sharp bend.
fn track_arrows(f: &PFeature, nominal: f64) -> Vec<Vec<(f64, f64)>> {
    let mut out = Vec::new();
    if !TRACK_CLASSES.contains(&f.cls.as_str())
        || f.prim != Prim::Line
        || !(1..=3).contains(&traffic_of(&f.attrs))
    {
        return out;
    }
    let Some(orient) = orient_of(&f.attrs) else {
        return out;
    };
    let t = orient.to_radians();
    let (ox, oy) = (t.sin(), t.cos());
    for part in &f.parts {
        let line: Vec<(f64, f64)> = part.iter().map(|&(x, y)| (x as f64, y as f64)).collect();
        let mut sums = vec![0.0];
        let mut total = 0.0;
        for w in line.windows(2) {
            total += py_hypot(w[1].0 - w[0].0, w[1].1 - w[0].1);
            sums.push(total);
        }
        let length = min2(nominal, 0.4 * total);
        if length < MIN_LENGTH {
            continue;
        }
        let usable = total - length;
        let n = py_floordiv(usable, ARROW_SPACING * length) as i64 + 1;
        let step = if n > 1 { usable / n as f64 } else { 0.0 };
        let first = total / 2.0 - step * (n - 1) as f64 / 2.0;
        for k in 0..n {
            let s = first + k as f64 * step;
            let (cx, cy) = point_at(&line, &sums, s);
            let (ax, ay) = point_at(&line, &sums, s - length / 2.0);
            let (bx, by) = point_at(&line, &sums, s + length / 2.0);
            let d = py_hypot(bx - ax, by - ay);
            if d < 0.8 * length {
                continue;
            }
            let (mut ux, mut uy) = ((bx - ax) / d, (by - ay) / d);
            let along = ux * ox + uy * oy;
            if along.abs() < 0.5 {
                continue;
            }
            if along < 0.0 {
                (ux, uy) = (-ux, -uy);
            }
            out.push(ring_along(cx, cy, ux, uy, length, false));
        }
    }
    out
}

type Attrs = Vec<(String, Value)>;

/// A recommended traffic lane point (RCTLPT) of the cell `name` as an outline: (ring, the
/// attributes written).  The arrow points along ORIENT; without ORIENT it is an octagon, which
/// shows no direction.  INFORM names the object and the bearing.
pub fn route_point((x, y): Pt, attrs: &[(String, Value)], name: &str) -> (Vec<Pt>, Attrs) {
    let (x, y, length) = (x as f64, y as f64, nominal_length(name));
    let (ring, note) = match orient_of(attrs) {
        None => {
            let r = length / 4.0;
            let q = r * 22.5_f64.to_radians().tan();
            let corners = [
                (-q, -r),
                (q, -r),
                (r, -q),
                (r, q),
                (q, r),
                (-q, r),
                (-r, q),
                (-r, -q),
                (-q, -r),
            ];
            (
                corners.iter().map(|&(a, b)| (x + a, y + b)).collect(),
                "Recommended traffic lane, no direction given".to_string(),
            )
        }
        Some(o) => (
            arrow_ring(x, y, o, length, false),
            format!("Recommended traffic lane, direction {o:.1} deg"),
        ),
    };
    let ring = ring
        .iter()
        .map(|&(a, b)| ((a + 0.5).floor() as i64, (b + 0.5).floor() as i64))
        .collect();
    let mut kept: Attrs = attrs
        .iter()
        .filter(|(k, _)| k == "OBJNAM")
        .cloned()
        .collect();
    let inform = match attr(attrs, "INFORM") {
        Some(Value::Str(old)) if !old.is_empty() => format!("{old}; {note}"),
        _ => note,
    };
    kept.push(("INFORM".into(), Value::Str(inform)));
    (ring, kept)
}

/// The derived arrow features of every lane area with ORIENT and every one-way track line in
/// `features`, the features of the cell `name`, in feature order.
pub fn lane_arrows(g: &Geos, features: &[PFeature], name: &str) -> Result<Vec<Derived>, GeosError> {
    let nominal = nominal_length(name);
    let mut out = Vec::new();
    for f in features {
        let rings = if f.prim == Prim::Line {
            track_arrows(f, nominal)
        } else {
            arrows_of(g, f)?
        };
        for ring in rings {
            out.push(Derived {
                cls: ARROW_CLASS.to_string(),
                prim: Prim::Area,
                parts: vec![ring],
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrow_ring_points_north() {
        let r = arrow_ring(0.0, 0.0, 0.0, 100.0, false);
        assert_eq!(r.len(), 8);
        assert_eq!(r[0], r[7]);
        assert_eq!(r[3], (0.0, 50.0), "the tip points north");
    }

    #[test]
    fn a_long_lane_gets_arrows_inside_it() {
        let g = Geos::new();
        let lane = PFeature {
            cls: "TSSLPT".into(),
            prim: Prim::Area,
            parts: vec![vec![(0, 0), (4000, 0), (4000, 400), (0, 400), (0, 0)]],
            attrs: vec![("ORIENT".into(), Value::Float(90.0))],
            row: 0,
        };
        let a = lane_arrows(&g, std::slice::from_ref(&lane), "x").unwrap();
        assert!(a.len() >= 2, "{} arrows", a.len());
        for d in &a {
            for &(x, y) in &d.parts[0] {
                assert!((0.0..=4000.0).contains(&x) && (0.0..=400.0).contains(&y));
            }
        }
        let mut no = lane.clone();
        no.attrs.clear();
        assert!(lane_arrows(&g, &[no], "x").unwrap().is_empty());
    }

    fn track(traffic: i64, orient: Option<f64>, line: Vec<(i64, i64)>) -> PFeature {
        let mut attrs = vec![("TRAFIC".to_string(), Value::Int(traffic.into()))];
        attrs.extend(orient.map(|o| ("ORIENT".to_string(), Value::Float(o))));
        PFeature {
            cls: "RECTRC".into(),
            prim: Prim::Line,
            parts: vec![line],
            attrs,
            row: 0,
        }
    }

    #[test]
    fn a_one_way_track_gets_an_arrow_in_the_sense_of_orient() {
        let east = vec![(0, 0), (1000, 0)];
        let tip = |f: &PFeature| track_arrows(f, 384.0).first().map(|r| r[3].0 > r[0].0);
        assert_eq!(tip(&track(1, Some(90.0), east.clone())), Some(true));
        assert_eq!(tip(&track(3, Some(270.0), east.clone())), Some(false));
        assert_eq!(tip(&track(4, Some(90.0), east.clone())), None);
        assert_eq!(tip(&track(3, None, east.clone())), None);
        assert_eq!(tip(&track(3, Some(0.0), east)), None, "across the line");
    }

    #[test]
    fn a_route_point_shows_its_direction_or_none() {
        let o = [("ORIENT".to_string(), Value::Float(90.0))];
        let (ring, attrs) = route_point((0, 0), &o, "DE4X");
        assert_eq!((ring.len(), ring[3]), (8, (192, 0)));
        assert_eq!(attrs.len(), 1);
        assert_eq!(route_point((0, 0), &[], "DE4X").0.len(), 9);
        assert_eq!(nominal_length("DE6X"), 40.0);
    }
}
