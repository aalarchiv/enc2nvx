// SPDX-License-Identifier: AGPL-3.0-or-later
//! The card layout: which blocks a card has, what each block holds and which file it goes into.
//!
//! All cells of a conversion are planned together on the tile grid common to every conversion
//! (`band::tiles_in`): DETAIL tiles of the band [0..zmin] and OVERVIEW blocks of coarser bands
//! (at most six levels each).  Every block is complete inside its bbox: it holds every feature
//! that meets it, from every cell, cut at its border (lines piece by piece, rings with
//! Sutherland-Hodgman), so the drawing never depends on which file a block is in.  A block goes
//! into the file of the cell that contributes most of its features; file names are 8.3.
//!
//! The steps, the arithmetic and the order of every list are the reference converter's, so the
//! layout is the same to the last unit.

use crate::world::world_to_lonlat;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use crate::band::{self, Band};
use crate::dateline;
use crate::feature::{Prim, Value};
use crate::prepare::{PCell, PrepareError};
use crate::report::{Report, Status};
use crate::tables;
use crate::text::whole_name;

/// A world point, not yet on a block's grid.
pub type P = (f64, f64);
/// A ring or polyline; shared (the same `Arc`) where the reference shares the list object, so the
/// encoder can store a shared part once.
pub type Part = Arc<Vec<P>>;

/// A feature of the layout.
#[derive(Clone, Debug, PartialEq)]
pub struct LFeature {
    pub cls: String,
    pub prim: Prim,
    pub parts: Vec<Part>,
    pub attrs: Vec<(String, Value)>,
    /// the report row of the input feature; None for the converter's own features
    pub row: Option<usize>,
}

impl LFeature {
    pub(crate) fn with_parts(&self, parts: Vec<Part>) -> LFeature {
        LFeature {
            cls: self.cls.clone(),
            prim: self.prim,
            parts,
            attrs: self.attrs.clone(),
            row: self.row,
        }
    }

    /// A feature of which only the name is written (`prepare::NAME_ONLY`).
    pub(crate) fn name_only(&self) -> bool {
        self.attrs
            .iter()
            .any(|(k, _)| k == crate::prepare::NAME_ONLY)
    }

    fn get(&self, key: &str) -> Option<&Value> {
        self.attrs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
            .filter(|v| **v != Value::Null)
    }

    /// (vmin, vmax) in decimetres: the depth range of DEPARE / DRGARE, the value of DEPCNT.
    fn depth_band(&self) -> (i64, i64) {
        let dm = |v: &Value| match v {
            Value::Int(i) => Some((*i * 10) as i64),
            Value::Float(f) => Some(crate::labels::cut(*f, 10.0) as i64),
            _ => None,
        };
        match self.cls.as_str() {
            "DEPARE" | "DRGARE" => {
                let lo = self.get("DRVAL1").and_then(dm);
                let hi = self.get("DRVAL2").and_then(dm);
                match (lo, hi) {
                    (Some(l), Some(h)) => (l, h),
                    (Some(l), None) => (l, l),
                    _ => (0, 0),
                }
            }
            "DEPCNT" => match self.get("VALDCO").and_then(dm) {
                Some(v) => (v, v),
                None => (0, 0),
            },
            _ => (0, 0),
        }
    }
}

/// A planned block.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub bbox: (i64, i64, i64, i64),
    pub a: i64,
    pub band: Band,
    pub kind: &'static str,
}

/// A layer of a block: its directory fields and its features (indices into `Block::feats`).
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub typ: i64,
    pub vmin: i64,
    pub vmax: i64,
    /// the class byte of a point layer, 0xC9 of the annotation layer; None for area / line
    /// layers (the writer puts the geometry offset there)
    pub f7: Option<i64>,
    pub feats: Vec<usize>,
}

/// A block with its content.
#[derive(Clone, Debug)]
pub struct Block {
    pub plan: Plan,
    pub feats: Vec<LFeature>,
    pub layers: Vec<Layer>,
}

/// One chart file of the card.
#[derive(Clone, Debug)]
pub struct FilePlan {
    pub name: String,
    pub cell: String,
    pub blocks: Vec<usize>,
}

/// The whole layout.
#[derive(Clone, Debug)]
pub struct CardLayout {
    pub files: Vec<FilePlan>,
    pub extent: (f64, f64, f64, f64),
    pub strings: BTreeMap<i64, String>,
    pub blocks: Vec<Block>,
    /// the names of the cells of the input
    pub cells: Vec<String>,
    /// the files are sonar chart files (.nv3)
    pub sonar: bool,
}

impl CardLayout {
    /// What the blocks of each file cover, in the order of the files: for every finest view level
    /// of its blocks (level, x0, y0, x1, y1).
    pub fn file_areas(&self) -> Vec<Vec<[i64; 5]>> {
        let areas = |f: &FilePlan| {
            let mut all: BTreeMap<i64, [i64; 5]> = BTreeMap::new();
            for p in f.blocks.iter().map(|&b| &self.blocks[b].plan) {
                let (b, z) = (p.bbox, p.band.zmax);
                let a = all.entry(z).or_insert([z, b.0, b.1, b.2, b.3]);
                *a = [
                    z,
                    a[1].min(b.0),
                    a[2].min(b.1),
                    a[3].max(b.2),
                    a[4].max(b.3),
                ];
            }
            all.into_values().collect()
        };
        self.files.iter().map(areas).collect()
    }
}

/// The layout options.
#[derive(Clone, Debug)]
pub struct Options {
    pub zmin: i64,
    pub overview: i64,
    pub max_blocks: Option<usize>,
    pub usage_bands: bool,
    pub promote_marks: bool,
    /// the layout for a card that holds other charts (ontop.rs)
    pub on_top: bool,
    /// go on with bad update files and unreadable cells
    pub ignore_errors: bool,
    /// the class of the GeoJSON features that name none
    pub default_class: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            zmin: 6,
            overview: 11,
            max_blocks: None,
            usage_bands: true,
            promote_marks: false,
            on_top: false,
            ignore_errors: false,
            default_class: None,
        }
    }
}

fn err(s: impl Into<String>) -> PrepareError {
    PrepareError(s.into())
}

/// Area classes whose rings are also written as a COALNE line (input without coastlines).
pub const COAST_OF: &[&str] = &["LNDARE"];
/// The first string id of the labels (1..8 built in, 9..18 the chart info).
const FIRST_LABEL_ID: i64 = 19;

// ---------------------------------------------------------------------------------------------
// labels

/// Python's `str.strip()` leaves nothing.
pub(crate) fn blank(s: &str) -> bool {
    s.chars()
        .all(|c| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// The string ids of the card: every text attribute of storage letter T or B gets an id and its
/// text goes into the table; OBJNAM also gets `__strid` (the label of an area or line; a point
/// keeps the id as its OBJNAM).  Equal texts share one id (every file holds the whole table, an
/// id is a u16); a name drawn as a label keeps its own, because a block draws a label id once.
pub fn assign_label_ids<'a>(
    feats: impl Iterator<Item = &'a mut LFeature>,
    table: &mut BTreeMap<i64, String>,
    mut next: i64,
) -> i64 {
    let t = tables::get();
    let mut shared: HashMap<String, i64> = HashMap::new();
    let mut text_id = |text: String, own: bool| {
        if let (false, Some(id)) = (own, shared.get(&text)) {
            return *id;
        }
        let id = next;
        next += 1;
        if !own {
            shared.insert(text.clone(), id);
        }
        table.insert(id, text);
        id
    };
    for f in feats {
        let Some((byte, _)) = t.class_of(&f.cls) else {
            continue;
        };
        // the text of an object (labels.rs) shares its id with every equal one
        let object = f.get(crate::labels::LABEL).is_some();
        let own = (f.prim != Prim::Point || f.name_only()) && !object;
        let n = f.attrs.len();
        for k in 0..n {
            let (acr, v) = f.attrs[k].clone();
            let Value::Str(text) = v else { continue };
            if blank(&text) || !t.acronyms(byte).contains(&acr) {
                continue;
            }
            if !matches!(t.letter(byte, &acr), 'T' | 'B') {
                continue;
            }
            if acr == "OBJNAM" {
                if !f.attrs.iter().any(|(a, _)| a == "__strid") {
                    let text = if own || object {
                        text
                    } else {
                        whole_name(&text)
                    };
                    let id = Value::Int(text_id(text, own) as i128);
                    if f.prim == Prim::Point {
                        f.attrs[k].1 = id.clone();
                    }
                    f.attrs.push(("__strid".into(), id));
                }
            } else {
                f.attrs[k].1 = Value::Int(text_id(text, false) as i128);
            }
        }
        if let Some(Value::Str(second)) = f.get(crate::labels::SECOND).cloned() {
            let id = Value::Int(text_id(second, false) as i128);
            f.attrs.push((crate::labels::ID2.into(), id));
        }
    }
    next
}

/// Text ids and text lengths are 16-bit numbers in a chart file.
fn check_strings(table: &BTreeMap<i64, String>) -> Result<(), PrepareError> {
    const MAX: usize = u16::MAX as usize;
    for text in table.values() {
        let n = text.chars().count(); // Latin-1: one byte each
        if n > MAX {
            let start: String = text.chars().take(60).collect();
            return Err(err(format!(
                "a text of {n} bytes is longer than a chart cell can hold ({MAX}): \"{start}...\""
            )));
        }
    }
    match table.keys().next_back() {
        Some(&id) if id > MAX as i64 => Err(err(format!(
            "more different names and texts than one card can hold ({MAX}): convert fewer cells at a time"
        ))),
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------------------------------------
// tiles

/// The view levels (lo, hi) of the overview blocks above the detail band [0..zmin].
fn overview_ranges(zmin: i64, overview: i64) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    let mut lo = zmin + 1;
    while overview != 0 && lo <= overview.min(15) {
        let hi = overview.min(lo + 5);
        out.push((lo, hi));
        lo = hi + 1;
    }
    out
}

/// The coarsest view level of each kind of block of the card: `present` = the usage bands of a
/// multi-band card, None for the single-band layout.
fn coarsest_levels(present: Option<&[u8]>, o: &Options) -> Vec<i64> {
    let zmin = o.zmin.max(0);
    match present {
        Some(p) => crate::bands::level_ranges(p, o.overview)
            .into_iter()
            .flat_map(|(_, r)| r)
            .map(|r| r.1)
            .collect(),
        None => std::iter::once(zmin)
            .chain(overview_ranges(zmin, o.overview).into_iter().map(|r| r.1))
            .collect(),
    }
}

/// Refuses cells that reach beyond the last tile row of a kind of block and names them (the
/// coarser the zoom level, the earlier the rows end: 82.9 degrees at level 6, 76.0 at 11).
/// `present`: see [`coarsest_levels`].  The message names the largest --overview that would do.
fn check_latitudes(
    cells: &NamedCells,
    present: Option<&[u8]>,
    o: &Options,
) -> Result<(), PrepareError> {
    let top = |overview: i64| {
        let o = Options {
            overview,
            ..o.clone()
        };
        coarsest_levels(present, &o).into_iter().max().unwrap_or(0)
    };
    let fits = |z: i64, y: (f64, f64)| {
        let lo = y.0.floor() as i64;
        let hi = (y.1.ceil() as i64).saturating_sub(1).max(lo);
        band::tile_row(z, lo).is_some() && band::tile_row(z, hi).is_some()
    };
    let lat = |y: f64| world_to_lonlat(0.0, y).1;
    let mut ys = Vec::new();
    for (n, fs) in cells {
        let y = fs.iter().flat_map(|f| &f.parts).flat_map(|p| p.iter());
        let y = y.fold((f64::INFINITY, f64::NEG_INFINITY), |r, q| {
            (r.0.min(q.1), r.1.max(q.1))
        });
        if y.0 <= y.1 {
            ys.push((n, y));
        }
    }
    let z = top(o.overview);
    let bad: Vec<String> = ys
        .iter()
        .filter(|(_, y)| !fits(z, *y))
        .map(|(n, y)| format!("{n} ({:.1} degrees)", lat(y.0).abs().max(lat(y.1).abs())))
        .collect();
    if bad.is_empty() {
        return Ok(());
    }
    let mut names = bad[..bad.len().min(5)].join(", ");
    if bad.len() > 5 {
        names += &format!(" and {} more", bad.len() - 5);
    }
    let end = lat(band::tile_rows(z).last().copied().unwrap_or(0) as f64);
    let less = (0..o.overview)
        .rev()
        .find(|&l| ys.iter().all(|(_, y)| fits(top(l), *y)));
    let less = less.map_or(String::new(), |l| format!(" (--overview {l} would do)"));
    Err(err(format!(
        "too close to a pole: {names}; charts with zoom levels up to {z} end at {end:.1} degrees of \
         latitude{less}"
    )))
}

/// The blocks of the single-band layout over the extent: detail tiles of band [0..zmin], then
/// overview blocks of [zmin+1 .. overview] in chunks of at most six levels.
pub fn plan_tiles(
    ex: (f64, f64, f64, f64),
    zmin_min: i64,
    overview: i64,
) -> Result<Vec<Plan>, PrepareError> {
    let mut plans = Vec::new();
    let zmin = zmin_min.max(0);
    let zmax = (zmin - 6).max(0);
    let a = band::grid_for(zmin, zmax);
    let tiles = band::tiles_in(ex.0, ex.1, ex.2, ex.3, zmin).ok_or_else(|| {
        err(format!(
            "the data reaches beyond the tile rows of band {zmin} (the engine's world ends at +-83 deg \
             of latitude; the last row ends short of it)"
        ))
    })?;
    for t in tiles {
        let b = dateline::tile_band(t, a, a).ok_or_else(|| {
            err(format!(
                "tile {t:?} lies beyond the engine's world (the engine drops it)"
            ))
        })?;
        if (b.zmin, b.zmax) != (zmin, zmax) {
            return Err(err(format!(
                "tile {t:?}: band {}..{} not {zmax}..{zmin}",
                b.zmax, b.zmin
            )));
        }
        plans.push(Plan {
            bbox: t,
            a,
            band: b,
            kind: "detail",
        });
    }
    for (lo, hi) in overview_ranges(zmin, overview) {
        let a = band::grid_for(hi, lo);
        let tiles = band::tiles_in(ex.0, ex.1, ex.2, ex.3, hi).ok_or_else(|| {
            err(format!(
                "the data reaches beyond the tile rows of band {hi} (the engine's world ends at +-83 deg \
                 of latitude; the last row ends short of it)"
            ))
        })?;
        if tiles.is_empty() {
            crate::say_err!(
                "enc2nvx: no overview block of band {lo}..{hi}: the data lies beyond the tile rows of \
                 that band; it is not drawn for views coarser than level {}",
                lo - 1
            );
        }
        for t in tiles {
            let b = dateline::tile_band(t, a, a).ok_or_else(|| {
                err(format!(
                    "overview block {t:?} lies beyond the engine's world"
                ))
            })?;
            if (b.zmin, b.zmax) != (hi, lo) {
                return Err(err(format!(
                    "overview block {t:?}: band {}..{} not {lo}..{hi}",
                    b.zmax, b.zmin
                )));
            }
            plans.push(Plan {
                bbox: t,
                a,
                band: b,
                kind: "overview",
            });
        }
    }
    Ok(plans)
}

// ---------------------------------------------------------------------------------------------
// cutting at a block's border

type Rect = (f64, f64, f64, f64);

/// Liang-Barsky: the parameter range of P + t (Q - P) inside the rect.
fn segment_span(p: P, q: P, r: Rect) -> Option<(f64, f64)> {
    let (px, py) = p;
    let (qx, qy) = q;
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (pp, qq) in [
        (px - qx, px - r.0),
        (qx - px, r.2 - px),
        (py - qy, py - r.1),
        (qy - py, r.3 - py),
    ] {
        if pp == 0.0 {
            if qq < 0.0 {
                return None;
            }
        } else {
            let t = qq / pp;
            if pp < 0.0 {
                if t > t1 {
                    return None;
                }
                if t > t0 {
                    t0 = t;
                }
            } else {
                if t < t0 {
                    return None;
                }
                if t < t1 {
                    t1 = t;
                }
            }
        }
    }
    Some((t0, t1))
}

/// A crossing point computed with round-off: coordinates on the border are set exactly.
fn on_border(p: P, r: Rect) -> P {
    let eps = 1e-6;
    let (mut x, mut y) = p;
    if (x - r.0).abs() < eps {
        x = r.0;
    } else if (x - r.2).abs() < eps {
        x = r.2;
    }
    if (y - r.1).abs() < eps {
        y = r.1;
    } else if (y - r.3).abs() < eps {
        y = r.3;
    }
    (x, y)
}

fn inside_rect(p: P, r: Rect) -> bool {
    r.0 <= p.0 && p.0 <= r.2 && r.1 <= p.1 && p.1 <= r.3
}

/// The pieces of a polyline inside the rect; each piece ends on the border where it crosses it.
pub fn clip_line(pts: &[P], r: Rect) -> Vec<Vec<P>> {
    let crossing =
        |a: P, b: P, t: f64| on_border((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t), r);
    let mut out: Vec<Vec<P>> = Vec::new();
    let mut cur: Vec<P> = Vec::new();
    let mut p = pts[0];
    let mut inside = inside_rect(p, r);
    if inside {
        cur.push(p);
    }
    for &q in &pts[1..] {
        let qin = inside_rect(q, r);
        if qin {
            if inside {
                cur.push(q);
            } else {
                let t = segment_span(p, q, r).map_or(0.0, |s| s.0);
                cur = vec![crossing(p, q, t), q];
            }
        } else if inside {
            let t = segment_span(p, q, r).map_or(1.0, |s| s.1);
            cur.push(crossing(p, q, t));
            out.push(std::mem::take(&mut cur));
        } else if let Some((t0, t1)) = segment_span(p, q, r) {
            if t1 - t0 > 1e-12 {
                out.push(vec![crossing(p, q, t0), crossing(p, q, t1)]);
            }
        }
        p = q;
        inside = qin;
    }
    if cur.len() >= 2 {
        out.push(cur);
    }
    out.retain(|c| c.len() >= 2);
    out
}

/// Twice the signed area of a polygon.
fn area2(pts: &[P]) -> f64 {
    let mut s = 0.0;
    let n = pts.len();
    for i in 0..n {
        let (ax, ay) = pts[(i + n - 1) % n];
        let (bx, by) = pts[i];
        s += ax * by - bx * ay;
    }
    s
}

/// The part of a closed ring inside the rect (Sutherland-Hodgman), closed again; the ring
/// ITSELF when it lies inside; None when less than `min_area` of it does.
pub fn clip_ring(ring: &Part, r: Rect, min_area: f64) -> Option<Part> {
    let mut pts: Vec<P> = if ring.len() > 1 && ring[0] == ring[ring.len() - 1] {
        ring[..ring.len() - 1].to_vec()
    } else {
        ring.to_vec()
    };
    if pts.len() < 3 {
        return None;
    }
    let (mut xmin, mut ymin, mut xmax, mut ymax) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for &(x, y) in &pts {
        xmin = xmin.min(x);
        xmax = xmax.max(x);
        ymin = ymin.min(y);
        ymax = ymax.max(y);
    }
    if xmin >= r.0 && xmax <= r.2 && ymin >= r.1 && ymax <= r.3 {
        return Some(ring.clone());
    }
    if xmax < r.0 || xmin > r.2 || ymax < r.1 || ymin > r.3 {
        return None;
    }
    let cut_at = |prv: P, cur: P, axis: usize, bound: f64| -> P {
        let (pa, ca, po, co) = if axis == 0 {
            (prv.0, cur.0, prv.1, cur.1)
        } else {
            (prv.1, cur.1, prv.0, cur.0)
        };
        let t = (bound - pa) / (ca - pa);
        let o = po + (co - po) * t;
        on_border(if axis == 0 { (bound, o) } else { (o, bound) }, r)
    };
    for (axis, bound, above) in [
        (0, r.0, true),
        (0, r.2, false),
        (1, r.1, true),
        (1, r.3, false),
    ] {
        if pts.is_empty() {
            return None;
        }
        let coord = |p: P| if axis == 0 { p.0 } else { p.1 };
        let isin = |p: P| {
            if above {
                coord(p) >= bound
            } else {
                coord(p) <= bound
            }
        };
        let mut res = Vec::with_capacity(pts.len() + 4);
        let n = pts.len();
        for i in 0..n {
            let cur = pts[i];
            let prv = pts[(i + n - 1) % n];
            let (cin, pin) = (isin(cur), isin(prv));
            if cin {
                if !pin {
                    res.push(cut_at(prv, cur, axis, bound));
                }
                res.push(cur);
            } else if pin {
                res.push(cut_at(prv, cur, axis, bound));
            }
        }
        pts = res;
    }
    let mut clean: Vec<P> = Vec::with_capacity(pts.len() + 1);
    for p in pts {
        if clean.last() != Some(&p) {
            clean.push(p);
        }
    }
    if clean.len() > 1 && clean[0] == clean[clean.len() - 1] {
        clean.pop();
    }
    if clean.len() < 3 || area2(&clean).abs() < 2.0 * min_area {
        return None;
    }
    clean.push(clean[0]);
    Some(Arc::new(clean))
}

pub type BBox = (f64, f64, f64, f64);

pub(crate) fn bbox(parts: &[Part]) -> BBox {
    let mut b = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for part in parts {
        for &(x, y) in part.iter() {
            b.0 = b.0.min(x);
            b.1 = b.1.min(y);
            b.2 = b.2.max(x);
            b.3 = b.3.max(y);
        }
    }
    b
}

fn intersect(a: BBox, b: BBox) -> Option<BBox> {
    let r = (a.0.max(b.0), a.1.max(b.1), a.2.min(b.2), a.3.min(b.3));
    (r.0 <= r.2 && r.1 <= r.3).then_some(r)
}

fn contains(outer: BBox, inner: BBox) -> bool {
    outer.0 <= inner.0 && outer.1 <= inner.1 && inner.2 <= outer.2 && inner.3 <= outer.3
}

fn rect_of(p: &Plan) -> Rect {
    (
        p.bbox.0 as f64,
        p.bbox.1 as f64,
        p.bbox.2 as f64,
        p.bbox.3 as f64,
    )
}

/// The features as they lie inside the block, cut at its border.  A feature inside is taken as
/// it is; a ring of which less than half a grid cell remains is dropped.
fn cut_features(r: Rect, a: i64, feats: &[&LFeature], boxes: &[BBox]) -> Vec<LFeature> {
    let step = |lo: f64, hi: f64| (hi - lo) / (a - 1) as f64;
    let min_area = 0.5 * step(r.0, r.2) * step(r.1, r.3);
    let mut out = Vec::new();
    for (f, &b) in feats.iter().zip(boxes) {
        if intersect(r, b).is_none() {
            continue;
        }
        if contains(r, b) {
            out.push((*f).clone());
            continue;
        }
        let parts: Vec<Part> = match f.prim {
            Prim::Line => f
                .parts
                .iter()
                .flat_map(|p| clip_line(p, r))
                .map(Arc::new)
                .collect(),
            Prim::Point => f
                .parts
                .iter()
                .filter(|p| inside_rect(p[0], r))
                .cloned()
                .collect(),
            Prim::Area => f
                .parts
                .iter()
                .filter_map(|p| clip_ring(p, r, min_area))
                .collect(),
        };
        if !parts.is_empty() {
            out.push(f.with_parts(parts));
        }
    }
    out
}

/// Floor division of integers (Python's `//`).
fn fdiv(a: i64, b: i64) -> i64 {
    a.div_euclid(b) - if b < 0 && a.rem_euclid(b) != 0 { 1 } else { 0 }
}

/// The blocks of one band by the (y0, x0) of their tile.
type TileIndex = HashMap<(i64, i64), usize>;

/// For every block the indices of the features whose bbox meets it: with `grid` found through
/// the tile's row and column, else (blocks off the common grid) by comparing the boxes.
fn assign(plans: &[Plan], boxes: &[BBox], grid: bool) -> Result<Vec<Vec<usize>>, PrepareError> {
    if !grid {
        let meets = |r: Rect, b: &BBox| b.0 <= r.2 && b.2 >= r.0 && b.1 <= r.3 && b.3 >= r.1;
        let of = |p: &Plan| {
            let r = rect_of(p);
            (0..boxes.len()).filter(|&i| meets(r, &boxes[i])).collect()
        };
        return Ok(plans.iter().map(of).collect());
    }
    let mut out = vec![Vec::new(); plans.len()];
    let mut index: Vec<(i64, TileIndex)> = Vec::new();
    for (k, p) in plans.iter().enumerate() {
        let z = p.band.zmin;
        let pos = match index.iter().position(|(zz, _)| *zz == z) {
            Some(i) => i,
            None => {
                index.push((z, HashMap::new()));
                index.len() - 1
            }
        };
        index[pos].1.insert((p.bbox.1, p.bbox.0), k);
    }
    for (i, &(fx0, fy0, fx1, fy1)) in boxes.iter().enumerate() {
        let yl = (fy1.ceil() as i64 - 1).max(fy0.floor() as i64);
        let xl = (fx1.ceil() as i64 - 1).max(fx0.floor() as i64);
        for (zmin, tiles) in &index {
            let south = band::tile_row(*zmin, fy0.floor() as i64);
            let north = band::tile_row(*zmin, yl);
            let (Some(south), Some(north)) = (south, north) else {
                return Err(err(format!(
                    "a feature lies beyond the tile rows of band {zmin} (the engine's world ends at +-83 \
                     deg of latitude; the last row ends short of it)"
                )));
            };
            let mut r = north.0;
            while r >= south.0 {
                let (ylo, yhi) = band::row_bounds(*zmin, r);
                let h = yhi - ylo;
                let j0 = (fx0 / h as f64).floor() as i64;
                for j in j0..=fdiv(xl, h) {
                    if let Some(&k) = tiles.get(&(ylo, j * h)) {
                        out[k].push(i);
                    }
                }
                r -= 1;
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// layers

const PRIM_AREA: i64 = 2;
const PRIM_LINE: i64 = 1;

fn prim_code(p: Prim) -> i64 {
    match p {
        Prim::Point => 0,
        Prim::Line => PRIM_LINE,
        Prim::Area => PRIM_AREA,
    }
}

fn layer_sort_key(l: &Layer) -> (i64, i64, i64, i64) {
    let prim = l.typ & 3;
    let order = match l.typ {
        0x4e => 0,
        0x3e => 1,
        0x26 => 2,
        _ => 3,
    };
    let deep = if l.typ == 0x26 { -l.vmin } else { 0 };
    let p = if prim == PRIM_AREA {
        0
    } else if prim == PRIM_LINE {
        1
    } else {
        2
    };
    (p, order, l.typ, deep)
}

/// Group features into layers: one per (layer type, depth band, class of a point layer).
fn build_layers(feats: &[LFeature]) -> Result<Vec<Layer>, PrepareError> {
    let t = tables::get();
    let mut keys: Vec<(i64, (i64, i64), Option<i64>)> = Vec::new();
    let mut members: Vec<Vec<usize>> = Vec::new();
    for (i, f) in feats.iter().enumerate() {
        if f.name_only() {
            continue;
        }
        let (byte, group) = t
            .class_of(&f.cls)
            .ok_or_else(|| err(format!("unknown S-57 class {:?}", f.cls)))?;
        let typ = (group as i64 & 0xFC) + prim_code(f.prim);
        let key = if f.prim == Prim::Point {
            // the parts of aids share a layer (aids)
            let single = f.get(crate::aids::AID).is_none();
            (typ, f.depth_band(), single.then_some(byte as i64))
        } else {
            if f.parts.is_empty() {
                continue;
            }
            (typ, f.depth_band(), None)
        };
        match keys.iter().position(|k| *k == key) {
            Some(p) => members[p].push(i),
            None => {
                keys.push(key);
                members.push(vec![i]);
            }
        }
    }
    let mut out: Vec<Layer> = keys
        .into_iter()
        .zip(members)
        .map(|((typ, band, cls), feats)| Layer {
            typ,
            vmin: band.0,
            vmax: band.1,
            f7: cls,
            feats,
        })
        .collect();
    out.sort_by_key(layer_sort_key);
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// blocks

/// The block's world -> grid mapping (nearest grid line, clamped to the block).
fn to_grid(r: Rect, a: i64, wx: f64, wy: f64) -> (i64, i64) {
    let n = (a - 1) as f64;
    let gx = ((wx - r.0) * n / (r.2 - r.0)).round_ties_even() as i64;
    let gy = ((wy - r.1) * n / (r.3 - r.1)).round_ties_even() as i64;
    let lim = a - 1;
    (gx.clamp(0, lim), gy.clamp(0, lim))
}

/// The input features of `bf` with a part of less than two distinct grid points (not stored in
/// the block), once per such part.
fn collapsed_input_parts(bf: &[LFeature], r: Rect, a: i64) -> Vec<&LFeature> {
    let mut out = Vec::new();
    for f in bf {
        if f.row.is_none() || f.prim == Prim::Point || f.name_only() {
            continue;
        }
        for part in &f.parts {
            if part.len() < 2 {
                continue;
            }
            let mut g: Vec<(i64, i64)> = Vec::new();
            for &(x, y) in part.iter() {
                let q = to_grid(r, a, x, y);
                if g.last() != Some(&q) {
                    g.push(q);
                }
            }
            if g.len() < 2 {
                out.push(f);
            }
        }
    }
    out
}

/// The blocks of the tiles `plans`, with the sonar depths in the sonar chart layout.
fn prepare_tiles(
    merge: &mut Option<crate::sonar::Merge>,
    plans: &[Plan],
    feats: &[&LFeature],
    grid: bool,
    rep: &mut Report,
) -> Result<(Vec<Block>, BBox), PrepareError> {
    match merge {
        None => prepare_blocks(plans, feats, grid, rep),
        Some(m) => m.prepare(plans, feats, |p, f| prepare_blocks(p, f, grid, rep)),
    }
}

/// The content of every planned block -> (blocks, extent): the features cut into each block, an
/// M_COVR coverage area when the input has none, line features one polyline each, the layers
/// and the label layer.  A block left empty has no entry.  `grid`: the blocks are tiles of the
/// common grid.
fn prepare_blocks(
    plans: &[Plan],
    features: &[&LFeature],
    grid: bool,
    rep: &mut Report,
) -> Result<(Vec<Block>, BBox), PrepareError> {
    let feats: Vec<&LFeature> = features
        .iter()
        .copied()
        .filter(|f| !f.parts.is_empty())
        .collect();
    if feats.is_empty() {
        return Err(err("no features with geometry"));
    }
    let mut coast: Vec<LFeature> = Vec::new();
    if !feats.iter().any(|f| f.cls == "COALNE") {
        for f in &feats {
            if COAST_OF.contains(&f.cls.as_str())
                && f.prim == Prim::Area
                && !f.get("__nocoast").is_some_and(truthy)
            {
                for part in &f.parts {
                    coast.push(LFeature {
                        cls: "COALNE".into(),
                        prim: Prim::Line,
                        parts: vec![part.clone()],
                        attrs: Vec::new(),
                        row: None,
                    });
                }
            }
        }
    }
    let work: Vec<&LFeature> = feats.iter().copied().chain(coast.iter()).collect();
    let boxes: Vec<BBox> = work.iter().map(|f| bbox(&f.parts)).collect();
    let assigned = assign(plans, &boxes, grid)?;
    let mut extent = boxes[0];
    for b in &boxes[1..] {
        extent.0 = extent.0.min(b.0);
        extent.1 = extent.1.min(b.1);
        extent.2 = extent.2.max(b.2);
        extent.3 = extent.3.max(b.3);
    }
    let has_mcovr = feats.iter().any(|f| f.cls == "M_COVR");
    let mut blocks = Vec::new();
    let mut no_room: BTreeMap<String, usize> = BTreeMap::new();
    let mut collapsed: BTreeMap<(String, &'static str, i64, i64), usize> = BTreeMap::new();
    for (k, p) in plans.iter().enumerate() {
        let r = rect_of(p);
        // a promoted mark only in the tiles that hold its level
        let sel: Vec<usize> = assigned[k]
            .iter()
            .copied()
            .filter(|&i| match work[i].get(crate::bands::LEVEL) {
                Some(Value::Int(l)) => (p.band.zmax..=p.band.zmin).contains(&(*l as i64)),
                _ => true,
            })
            .collect();
        let fs: Vec<&LFeature> = sel.iter().map(|&i| work[i]).collect();
        let bs: Vec<BBox> = sel.iter().map(|&i| boxes[i]).collect();
        let mut bf = cut_features(r, p.a, &fs, &bs);
        for f in collapsed_input_parts(&bf, r, p.a) {
            *collapsed
                .entry((f.cls.clone(), p.kind, p.band.zmax, p.band.zmin))
                .or_insert(0) += 1;
        }
        if !has_mcovr {
            if let Some(c) = intersect(extent, r) {
                bf.push(LFeature {
                    cls: "M_COVR".into(),
                    prim: Prim::Area,
                    parts: vec![Arc::new(vec![
                        (c.0, c.1),
                        (c.2, c.1),
                        (c.2, c.3),
                        (c.0, c.3),
                        (c.0, c.1),
                    ])],
                    attrs: vec![
                        ("CATCOV".into(), Value::Int(1)),
                        (crate::limits::EXTENT.into(), Value::Bool(true)),
                    ],
                    row: None,
                });
            }
        }
        let mut split = Vec::with_capacity(bf.len());
        for f in bf {
            if f.prim == Prim::Line {
                for part in &f.parts {
                    split.push(f.with_parts(vec![part.clone()]));
                }
            } else {
                split.push(f);
            }
        }
        let mut layers = build_layers(&split)?;
        let mut seen: HashSet<i128> = HashSet::new();
        let mut lab = Vec::new();
        let mut texts = Vec::new();
        let mut names = Vec::new();
        for (i, f) in split.iter().enumerate() {
            if f.get(crate::labels::LABEL).is_some() {
                texts.push(f);
                continue;
            }
            if let Some(Value::Int(sid)) = f.get("__strid") {
                if (f.prim != Prim::Point || f.name_only())
                    && crate::encode::label_in_band(&f.cls, &p.band)
                    && seen.insert(*sid)
                {
                    lab.push(i);
                    if let (true, Some(Value::Str(name))) = (f.prim != Prim::Point, f.get("OBJNAM"))
                    {
                        names.push((
                            crate::encode::label_anchor(f),
                            name.chars().count(),
                            crate::encode::label_last(&f.cls, &p.band),
                        ));
                    }
                }
            }
        }
        if !texts.is_empty() {
            let objects: Vec<&LFeature> = split
                .iter()
                .filter(|f| f.prim == Prim::Point && !f.name_only())
                .collect();
            let levels = (p.band.zmax, p.band.zmin);
            let placed = crate::labels::place(&texts, &objects, &names, levels, &mut no_room);
            lab.extend(split.len()..split.len() + placed.len());
            split.extend(placed);
        }
        if !lab.is_empty() {
            layers.push(Layer {
                typ: 0x10,
                vmin: 0,
                vmax: 0,
                f7: Some(0xC9),
                feats: lab,
            });
            layers.sort_by_key(layer_sort_key);
        }
        if layers.is_empty() {
            continue;
        }
        blocks.push(Block {
            plan: p.clone(),
            feats: split,
            layers,
        });
    }
    for ((cls, kind, zmax, zmin), n) in collapsed {
        let wher = if kind == "overview" {
            format!("overview block (zoom {zmax}..{zmin}), which keeps no part below one grid step")
        } else {
            format!("detail block (zoom {zmax}..{zmin})")
        };
        rep.warn(
            "part-collapsed-in-block",
            format!(
                "{n} part(s) of class {cls} in {wher}: less than two grid points, not stored there \
                 (the feature keeps its other parts, or see enlarged-to-grid)"
            ),
        );
    }
    for (kind, n) in no_room {
        let note = match kind.as_str() {
            "variation" => "the next one is up to 8 nautical miles away",
            _ => "the object keeps the value",
        };
        rep.warn(
            "text-without-room",
            format!("{n} text(s) of kind {kind}: no room beside other texts and symbols, not drawn; {note}"),
        );
    }
    if blocks.is_empty() {
        return Err(err(NOTHING_LEFT));
    }
    Ok((blocks, extent))
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Int(i) => *i != 0,
        Value::Float(f) => *f != 0.0,
        Value::Str(s) => !s.is_empty(),
        Value::List(l) => !l.is_empty(),
        Value::Map(m) => !m.is_empty(),
    }
}

/// Does the block's grid keep a part of the feature?  Two different grid points are needed (the
/// rule of the encoder); a point is always kept.
fn on_grid(f: &LFeature, r: Rect, a: i64) -> bool {
    f.prim == Prim::Point
        || f.parts.iter().any(|part| {
            let mut g = part.iter().map(|&(x, y)| to_grid(r, a, x, y));
            g.next().is_some_and(|first| g.any(|q| q != first))
        })
}

/// The report rows of which a block stores an object, or the name of a name-only object.  The text
/// beside an object is not the object.
fn stored_rows(blocks: &[Block]) -> HashSet<usize> {
    let mut seen = HashSet::new();
    for b in blocks {
        let r = rect_of(&b.plan);
        for l in &b.layers {
            for &i in &l.feats {
                let f = &b.feats[i];
                if let Some(row) = f.row {
                    if !seen.contains(&row)
                        && if l.f7 == Some(0xC9) {
                            f.name_only()
                        } else {
                            on_grid(f, r, b.plan.a)
                        }
                    {
                        seen.insert(row);
                    }
                }
            }
        }
    }
    seen
}

/// Classes that are never enlarged: water must not be drawn over land, and the coverage stays
/// what it is.
const NOT_ENLARGED: [&str; 3] = ["DEPARE", "DRGARE", "M_COVR"];

/// The smallest storable geometry at the place of a feature that falls on one grid point: a line
/// of one grid step in the direction of the line, or a square of one step.
fn smallest_shape(f: &LFeature, r: Rect, a: i64) -> Vec<Part> {
    let part = &f.parts[0];
    let (first, last) = (part[0], part[part.len() - 1]);
    let (gx, gy) = to_grid(r, a, first.0, first.1);
    let next = |g: i64| if g < a - 1 { g + 1 } else { g - 1 };
    let (x, y) = (next(gx), next(gy));
    let grid = if f.prim == Prim::Area {
        vec![(gx, gy), (x, gy), (x, y), (gx, y), (gx, gy)]
    } else if (last.0 - first.0).abs() >= (last.1 - first.1).abs() {
        vec![(gx, gy), (x, gy)]
    } else {
        vec![(gx, gy), (gx, y)]
    };
    let n = (a - 1) as f64;
    let (sx, sy) = ((r.2 - r.0) / n, (r.3 - r.1) / n);
    let world = |(i, j): (i64, i64)| (r.0 + i as f64 * sx, r.1 + j as f64 * sy);
    vec![Arc::new(grid.into_iter().map(world).collect())]
}

/// Every object that no block stores because it is smaller than one grid step is given its
/// smallest storable shape in the blocks of the finest zoom levels that hold it.
fn enlarge_lost(blocks: &mut [Block], seen: &mut HashSet<usize>, rep: &mut Report) {
    let mut finest: HashMap<usize, i64> = HashMap::new();
    let mut places = Vec::new();
    for (k, b) in blocks.iter().enumerate() {
        let objects = b.layers.iter().enumerate();
        let objects = objects.filter(|(_, l)| l.f7 != Some(0xC9));
        for (at, &i) in
            objects.flat_map(|(li, l)| l.feats.iter().enumerate().map(move |(n, i)| ((li, n), i)))
        {
            let f = &b.feats[i];
            let Some(row) = f.row else { continue };
            if seen.contains(&row)
                || NOT_ENLARGED.contains(&f.cls.as_str())
                || rep.rows[row].status != Status::Written
            {
                continue;
            }
            let z = finest.entry(row).or_insert(b.plan.band.zmax);
            *z = b.plan.band.zmax.min(*z);
            places.push((k, at, i, row));
        }
    }
    let mut done = HashSet::new();
    let mut count: BTreeMap<String, usize> = BTreeMap::new();
    for (k, (li, n), i, row) in places {
        let b = &mut blocks[k];
        if b.plan.band.zmax != finest[&row] || !done.insert((k, row)) {
            continue;
        }
        // a feature of its own: the name keeps the place of the original
        let parts = smallest_shape(&b.feats[i], rect_of(&b.plan), b.plan.a);
        b.layers[li].feats[n] = b.feats.len();
        b.feats.push(b.feats[i].with_parts(parts));
        if seen.insert(row) {
            *count.entry(b.feats[i].cls.clone()).or_insert(0) += 1;
        }
    }
    for (cls, n) in count {
        rep.warn(
            "enlarged-to-grid",
            format!(
                "{n} object(s) of class {cls} smaller than one grid step of the finest block at \
                 their place: stored one grid step long, so they are not lost"
            ),
        );
    }
}

/// Enlarge the objects no block stores; mark dropped `collapsed-on-grid` every input feature of
/// which no block stores a part even then.
fn account_collapsed(blocks: &mut [Block], feats: &[&LFeature], rep: &mut Report) {
    let mut seen = stored_rows(blocks);
    enlarge_lost(blocks, &mut seen, rep);
    for f in feats {
        if f.cls == "MAGVAR" {
            continue; // written as text every 8 NM, not piece by piece
        }
        if let Some(r) = f.row {
            if !seen.contains(&r) && rep.rows[r].status == Status::Written {
                rep.drop(
                    r,
                    "collapsed-on-grid",
                    "no part with two grid points left in any block",
                );
            }
        }
    }
}

const NOTHING_LEFT: &str = "no block keeps any of the features after the cut at the block borders";

/// Take out the blocks in which everything falls on one grid point each (a small islet alone in an
/// overview tile): they have no layers to write, and an engine refuses a block without one.
fn drop_empty(blocks: &mut Vec<Block>, files: &mut Vec<FilePlan>) {
    let keeps = |b: &Block| {
        let r = rect_of(&b.plan);
        b.layers.iter().any(|l| {
            l.f7 == Some(0xC9) || l.feats.iter().any(|&i| on_grid(&b.feats[i], r, b.plan.a))
        })
    };
    let mut n = 0;
    let new: Vec<Option<usize>> = blocks
        .iter()
        .map(|b| {
            keeps(b).then(|| {
                n += 1;
                n - 1
            })
        })
        .collect();
    if n == blocks.len() {
        return;
    }
    for f in files.iter_mut() {
        f.blocks = f.blocks.iter().filter_map(|&k| new[k]).collect();
    }
    files.retain(|f| !f.blocks.is_empty());
    let mut k = new.iter();
    blocks.retain(|_| k.next().is_some_and(|n| n.is_some()));
}

// ---------------------------------------------------------------------------------------------
// file names

/// An 8.3 base name for a chart file of cell `name`: A-Z a-z 0-9 _ - only, at most 8 characters,
/// unique against `used` case-insensitively; `part` (a split file's number) ends the name.
pub fn card_basename(
    name: &str,
    used: &mut HashSet<String>,
    part: &str,
) -> Result<String, PrepareError> {
    let mut clean: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if clean.is_empty() {
        clean = "cell".into();
    }
    let head = |n: usize| clean[..clean.len().min(n)].to_string();
    let mut cand = head(8usize.saturating_sub(part.len())) + part;
    let mut n = 0;
    while used.contains(&cand.to_ascii_uppercase()) {
        n += 1;
        let sfx = format!("{part}{n}");
        cand = head(8usize.saturating_sub(sfx.len())) + &sfx;
        if cand.len() > 8 {
            return Err(err(format!("no free 8.3 name for cell {name:?}")));
        }
    }
    used.insert(cand.to_ascii_uppercase());
    Ok(cand)
}

// ---------------------------------------------------------------------------------------------
// the card

/// S-57 usage band 1..6 of a cell from its name (CC + navigational purpose + 5 characters).
pub fn cell_band(name: &str) -> Option<u8> {
    let b = name.as_bytes();
    if b.len() >= 3
        && b[0].is_ascii_alphanumeric()
        && b[1].is_ascii_alphanumeric()
        && (b'1'..=b'6').contains(&b[2])
    {
        Some(b[2] - b'0')
    } else {
        None
    }
}

/// True for a multi-band card: every cell has a band by its name and two or more bands appear.
pub fn is_multi_band(names: &[&str]) -> bool {
    let bands: Option<Vec<u8>> = names.iter().map(|n| cell_band(n)).collect();
    match bands {
        Some(b) => b.iter().collect::<HashSet<_>>().len() >= 2,
        None => false,
    }
}

/// The layout features of the prepared cells: the input features, then the derived ones.
pub fn layout_cells(cells: &[PCell]) -> NamedCells {
    cells
        .iter()
        .map(|c| {
            let mut fs: Vec<LFeature> = c
                .features
                .iter()
                .map(|f| LFeature {
                    cls: f.cls.clone(),
                    prim: f.prim,
                    parts: f
                        .parts
                        .iter()
                        .map(|p| Arc::new(p.iter().map(|&(x, y)| (x as f64, y as f64)).collect()))
                        .collect(),
                    attrs: f.attrs.clone(),
                    row: Some(f.row),
                })
                .collect();
            fs.extend(c.derived.iter().map(|d| LFeature {
                cls: d.cls.clone(),
                prim: d.prim,
                parts: d.parts.iter().map(|p| Arc::new(p.clone())).collect(),
                attrs: Vec::new(),
                row: None,
            }));
            (c.name.clone(), fs)
        })
        .collect()
}

/// The most blocks of a chart file: its block table is one message of 32-bit words.
const MAX_FILE_BLOCKS: usize = 0xffff / 4;

/// Cells by name.
pub type NamedCells = Vec<(String, Vec<LFeature>)>;
/// A file name and its blocks.
type Named = (String, Vec<usize>);

/// The one-run layout of the card: cells = [(name, features)] in input order (empty cells
/// already left out).  `overlays`: the names of the GeoJSON files given next to cells.  `sonar`:
/// the sonar cells and the base names of the `.nv2` files; the layout is then that of the
/// sonar chart files, none of which takes such a name.
pub fn card_layout(
    mut cells: NamedCells,
    overlays: &HashSet<String>,
    o: &Options,
    sonar: Option<(NamedCells, &HashSet<String>)>,
    rep: &mut Report,
) -> Result<CardLayout, PrepareError> {
    let n_charts = cells.len();
    let (sonar, reserved) = sonar.unzip();
    let is_sonar = sonar.is_some();
    for (_, fs) in &mut cells {
        let labels = crate::labels::object_labels(fs);
        fs.extend(labels);
    }
    cells.extend(sonar.into_iter().flatten());
    let mut strings = BTreeMap::new();
    assign_label_ids(
        cells
            .iter_mut()
            .flat_map(|(_, fs)| fs.iter_mut())
            .filter(|f| !f.parts.is_empty()),
        &mut strings,
        FIRST_LABEL_ID,
    );
    check_strings(&strings)?;
    // an overlay has no usage band and does not decide about the band layout
    let charts: Vec<&str> = cells[..n_charts]
        .iter()
        .map(|(n, _)| n.as_str())
        .filter(|n| !overlays.contains(*n))
        .collect();
    let multi_band = o.usage_bands && is_multi_band(&charts);
    let present: Vec<u8> = cells[..n_charts]
        .iter()
        .filter(|(n, fs)| !overlays.contains(n) && fs.iter().any(|f| !f.parts.is_empty()))
        .filter_map(|(n, _)| cell_band(n))
        .collect();
    let present = multi_band.then_some(present.as_slice());
    check_latitudes(&cells, present, o)?;
    let levels = coarsest_levels(present, o);
    // data at the date line: the coordinates run on past 180 degrees until they are stored
    let frame = dateline::frame(&mut cells, &levels);
    let allf: Vec<&LFeature> = cells
        .iter()
        .flat_map(|(_, fs)| fs.iter())
        .filter(|f| !f.parts.is_empty())
        .collect();
    if allf.is_empty() {
        return Err(err("no features with geometry"));
    }
    let mut merge = if is_sonar {
        Some(crate::sonar::Merge::new(&cells[n_charts..], rep)?)
    } else {
        None
    };
    let names: Vec<&str> = cells.iter().map(|(n, _)| n.as_str()).collect();
    const EMPTY: BBox = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    let grow = |a: BBox, b: BBox| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3));
    let (mut blocks, extent) = if multi_band || o.on_top {
        let g = crate::geos::Geos::new();
        let mut blocks = Vec::new();
        let mut ex = EMPTY;
        let charts = &cells[..n_charts];
        let planned = if o.on_top {
            let bands = multi_band.then_some(overlays);
            crate::ontop::plan(&g, charts, bands, o.overview, o.promote_marks, rep)?
        } else {
            let extra = merge.as_ref().map_or(Vec::new(), |m| m.feats.clone());
            crate::bands::plan(
                &g,
                charts,
                overlays,
                o.overview,
                o.promote_marks,
                &extra,
                rep,
            )?
        };
        for (_u, plans, feats) in planned {
            let refs: Vec<&LFeature> = feats.iter().collect();
            let plans = frame.keep(plans);
            let (b, e) = prepare_tiles(&mut merge, &plans, &refs, !o.on_top, rep)?;
            blocks.extend(b);
            ex = grow(ex, e);
        }
        (blocks, ex)
    } else {
        let ex = allf.iter().fold(EMPTY, |ex, f| grow(ex, bbox(&f.parts)));
        let plans = frame.keep(plan_tiles(ex, o.zmin, o.overview)?);
        let chart_feats: Vec<&LFeature> = cells[..n_charts]
            .iter()
            .flat_map(|(_, fs)| fs.iter())
            .filter(|f| !f.parts.is_empty())
            .collect();
        prepare_tiles(&mut merge, &plans, &chart_feats, true, rep)?
    };
    let owner: Vec<String> = blocks
        .iter()
        .map(|b| {
            let mut cnt: Vec<(&str, usize)> = Vec::new();
            for l in &b.layers {
                for &i in &l.feats {
                    let row = b.feats[i].row;
                    if let Some(r) = row.filter(|r| !merge.as_ref().is_some_and(|m| m.is_sonar(*r)))
                    {
                        let src = rep.rows[r].source.as_str();
                        match cnt.iter_mut().find(|(s, _)| *s == src) {
                            Some(c) => c.1 += 1,
                            None => cnt.push((src, 1)),
                        }
                    }
                }
            }
            let mut best: Option<(&str, usize)> = None;
            for &(s, n) in &cnt {
                if best.is_none_or(|(_, m)| n > m) {
                    best = Some((s, n));
                }
            }
            best.map_or_else(|| names[0].to_string(), |(s, _)| s.to_string())
        })
        .collect();
    let mut used = HashSet::new();
    let mut plan: Vec<(String, Vec<Named>)> = Vec::new();
    for name in &names {
        let mine: Vec<usize> = (0..blocks.len()).filter(|&k| owner[k] == *name).collect();
        if mine.is_empty() {
            card_basename(name, &mut used, "")?;
            continue;
        }
        let groups: Vec<Vec<usize>> = match o.max_blocks {
            Some(m) if m > 0 => mine.chunks(m).map(<[usize]>::to_vec).collect(),
            _ => vec![mine],
        };
        if groups[0].len() > MAX_FILE_BLOCKS {
            return Err(err(format!(
                "chart {name} has {} map tiles, a chart file holds {MAX_FILE_BLOCKS}: split it with \
                 --max-blocks {MAX_FILE_BLOCKS}",
                groups[0].len()
            )));
        }
        let named = if groups.len() == 1 {
            vec![(
                card_basename(name, &mut used, "")? + ".nv2",
                groups.into_iter().next().unwrap_or_default(),
            )]
        } else {
            let mut v = Vec::new();
            for (gi, g) in groups.into_iter().enumerate() {
                v.push((
                    card_basename(name, &mut used, &format!("{:02}", gi + 1))? + ".nv2",
                    g,
                ));
            }
            v
        };
        plan.push((name.to_string(), named));
    }
    let mut files = Vec::new();
    for (name, named) in plan {
        for (fname, g) in named {
            files.push(FilePlan {
                name: fname,
                cell: name.clone(),
                blocks: g,
            });
        }
    }
    if let Some(m) = &merge {
        let lists: Vec<&[usize]> = files.iter().map(|f| f.blocks.as_slice()).collect();
        let written = m.blocks_to_write(&blocks, &lists);
        for f in &mut files {
            f.blocks.retain(|k| written.contains(k));
        }
        files.retain(|f| !f.blocks.is_empty());
        m.account(&blocks, &written, &allf, rep);
        used.extend(reserved.into_iter().flatten().map(|n| n.to_uppercase()));
        for f in &mut files {
            let base = f.name.trim_end_matches(".nv2").to_string();
            f.name = sonar_basename(&base, &mut used) + ".nv3";
        }
    }
    if o.on_top {
        crate::ontop::account_outside(&blocks, &allf, rep);
    }
    let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
    account_collapsed(&mut blocks, &allf, rep);
    drop_empty(&mut blocks, &mut files);
    if blocks.is_empty() {
        return Err(err(NOTHING_LEFT));
    }
    Ok(CardLayout {
        sonar: is_sonar,
        files,
        extent: (extent.0, extent.1, extent.2, extent.3),
        strings,
        blocks,
        cells: names,
    })
}

/// The report warnings about the card's files.
pub fn file_warnings(files: &[FilePlan], names: &[&str], rep: &mut Report) {
    let owned: HashSet<&str> = files.iter().map(|f| f.cell.as_str()).collect();
    for f in files {
        if f.name[..f.name.len() - 4] != f.cell {
            rep.warn(
                "cell-file-name-8.3",
                format!(
                    "cell {} is written as {}: chart file names are 8.3 (old plotters read only 8.3 \
                     directory entries); the chart keeps its full name inside",
                    f.cell, f.name
                ),
            );
        }
    }
    for n in names {
        if !owned.contains(n) {
            let mut o: Vec<&str> = owned.iter().copied().collect();
            o.sort_unstable();
            let list = if o.is_empty() {
                "-".to_string()
            } else {
                o.join(", ")
            };
            rep.warn(
                "cell-without-own-file",
                format!(
                    "cell {n} owns no block of its own; its features are in the blocks of {list} (every \
                     block is complete, so the card draws them all the same)"
                ),
            );
        }
    }
}

/// The base name of a sonar chart file: the plain name with its last character replaced ('3', or
/// '4' after a '3'), unique against `used` case-insensitively.
fn sonar_basename(base: &str, used: &mut HashSet<String>) -> String {
    let keep = |n: usize| base.chars().take(n).collect::<String>();
    let n = base.chars().count();
    let last = if base.ends_with('3') { '4' } else { '3' };
    let mut cand = format!("{}{last}", keep(n.saturating_sub(1)));
    let mut k = 0;
    while used.contains(&cand.to_uppercase()) {
        k += 1;
        let sfx = format!("t{k}");
        cand = keep(8usize.saturating_sub(sfx.len())) + &sfx;
    }
    used.insert(cand.to_uppercase());
    cand
}

/// The input as the report names it: the paths as given, separated by ", ".
pub fn shown(paths: &[std::path::PathBuf]) -> String {
    let v: Vec<_> = paths.iter().map(|p| p.to_string_lossy()).collect();
    v.join(", ")
}

/// The whole way from the input to the layout: read, prep (`nested`: cut nested water areas),
/// empty cells left out, the layout and the file warnings -> (layout, report).
pub fn plan_input(
    paths: &[std::path::PathBuf],
    o: &Options,
    nested: bool,
) -> Result<(CardLayout, Report), PrepareError> {
    let (cells, overlays, mut rep) = read_charts(paths, nested, o)?;
    let names: Vec<String> = cells.iter().map(|c| c.name.clone()).collect();
    let lay = card_layout(layout_cells(&cells), &overlays, o, None, &mut rep)?;
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    file_warnings(&lay.files, &refs, &mut rep);
    Ok((lay, rep))
}

/// The chart input, read and prepared, empty cells left out -> (cells, overlays, report).
fn read_charts(
    paths: &[std::path::PathBuf],
    nested: bool,
    o: &Options,
) -> Result<(Vec<PCell>, HashSet<String>, Report), PrepareError> {
    let input = crate::s57::read_input(paths, o.ignore_errors, o.default_class.as_deref())
        .map_err(|e| err(e.to_string()))?;
    let (cells, mut rep) = crate::prepare::read_stage(&input, &shown(paths))?;
    let mut cells = crate::areas::prep_stage(cells, &mut rep, nested)?;
    cells.retain(|c| !c.features.is_empty());
    if cells.is_empty() {
        return Err(err(format!("nothing to convert{}", rep.why_nothing())));
    }
    Ok((cells, input.overlays(), rep))
}

/// The layout of the sonar chart files of the same charts, their depths taken from the sonar
/// input `sonar` where it covers them -> (layout, its own report).  `reserved`: the base names
/// of the `.nv2` files.
pub fn plan_sonar(
    paths: &[std::path::PathBuf],
    sonar: &[std::path::PathBuf],
    o: &Options,
    nested: bool,
    reserved: &HashSet<String>,
) -> Result<(CardLayout, Report), PrepareError> {
    let (cells, overlays, mut rep) = read_charts(paths, nested, o)?;
    rep.source = format!("{}; sonar data: {}", shown(paths), shown(sonar));
    let input = crate::s57::read_input(sonar, o.ignore_errors, o.default_class.as_deref())
        .map_err(|e| err(e.to_string()))?;
    let (scells, srep) = crate::prepare::read_stage(&input, &shown(sonar))?;
    let scells = crate::sonar::select(scells, srep, &mut rep);
    let mut scells = crate::areas::prep_stage(scells, &mut rep, nested)?;
    scells.retain(|c| !c.features.is_empty());
    if scells.is_empty() {
        return Err(err(
            "the --sonar input holds no depth area, contour or sounding",
        ));
    }
    let s = Some((layout_cells(&scells), reserved));
    let lay = card_layout(layout_cells(&cells), &overlays, o, s, &mut rep)?;
    if lay.files.is_empty() {
        return Err(err("the sonar data meets no chart"));
    }
    Ok((lay, rep))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_pieces_end_on_the_border() {
        let r = (0.0, 0.0, 10.0, 10.0);
        let pts = [(-5.0, 5.0), (5.0, 5.0), (5.0, 15.0), (20.0, 15.0)];
        assert_eq!(
            clip_line(&pts, r),
            vec![vec![(0.0, 5.0), (5.0, 5.0), (5.0, 10.0)]]
        );
        // passing straight through
        assert_eq!(
            clip_line(&[(-1.0, 1.0), (11.0, 1.0)], r),
            vec![vec![(0.0, 1.0), (10.0, 1.0)]]
        );
    }

    #[test]
    fn ring_inside_is_shared_and_cut_ring_closes() {
        let r = (0.0, 0.0, 10.0, 10.0);
        let inner: Part = Arc::new(vec![(1.0, 1.0), (2.0, 1.0), (2.0, 2.0), (1.0, 1.0)]);
        assert!(Arc::ptr_eq(&clip_ring(&inner, r, 0.0).unwrap(), &inner));
        let big: Part = Arc::new(vec![
            (-5.0, -5.0),
            (5.0, -5.0),
            (5.0, 5.0),
            (-5.0, 5.0),
            (-5.0, -5.0),
        ]);
        let c = clip_ring(&big, r, 0.0).unwrap();
        assert_eq!(c.first(), c.last());
        assert_eq!(area2(&c[..c.len() - 1]).abs(), 50.0);
        assert!(clip_ring(&big, r, 100.0).is_none());
    }

    #[test]
    fn names_are_8_3() {
        let mut used = HashSet::new();
        assert_eq!(
            card_basename("US5MIACC", &mut used, "").unwrap(),
            "US5MIACC"
        );
        assert_eq!(
            card_basename("us5miacc", &mut used, "").unwrap(),
            "us5miac1"
        );
        assert_eq!(
            card_basename("AMLDEU7U_NKKK4824", &mut used, "01").unwrap(),
            "AMLDEU01"
        );
        assert_eq!(fdiv(-7, 2), -4);
        assert_eq!(sonar_basename("US5MIACC", &mut used), "US5MIAC3");
        assert_eq!(sonar_basename("US5MIAC3", &mut used), "US5MIAC4");
        assert_eq!(sonar_basename("US5MIACC", &mut used), "US5MIAt1");
    }

    #[test]
    fn bands_by_name() {
        assert_eq!(cell_band("DE4NO05K"), Some(4));
        assert_eq!(cell_band("points"), None);
        assert!(is_multi_band(&["US4FL1AA", "US5FL1AB"]));
        assert!(!is_multi_band(&["US4FL1AA", "points"]));
    }
}
