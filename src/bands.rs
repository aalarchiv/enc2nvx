// SPDX-License-Identifier: AGPL-3.0-or-later
//! The S-57 usage bands of a card (1 overview .. 6 berthing, the third character of a cell name
//! by the S-57 naming convention).  The bands cover the same water at different scales and the
//! chart engine draws one block per pixel, so a card with several bands gives every band its own
//! view levels and tiles:
//!
//! * the view levels: band 6 = 0..1, 5 = 2..3, 4 = 4..5, 3 = 6..7, 2 = 8..9, 1 = 10..11; the
//!   finest band present also takes the finer levels down to 0, the coarsest the coarser ones up
//!   to the overview level;
//! * a band gets tiles where it or a finer band has coverage (M_COVR CATCOV 1 of its cells, else
//!   their data extent); the coarsest band present gets them over all coverage;
//! * every tile is filled point by point from the best source band: its own band where that has
//!   coverage, else the nearest band that covers the point, the finer one first at equal
//!   distance.  A band two or more steps finer gives its areas and lines only (no points, no
//!   names).  Features of the tile's own band are taken whole, the others are clipped to the
//!   region where their band is the source.
//!
//! GeoJSON files given next to cells (overlays) are no chart of a band: their features are added
//! whole to every band and give no coverage, so they replace no chart data.
//!
//! The polygon operations are single GEOS calls in the reference's order.

use std::collections::HashSet;
use std::sync::Arc;

use crate::feature::{Prim, Value};
use crate::geos::{self, Geom, Geos, GeosError};
use crate::layout::{cell_band, LFeature, Part, Plan, P};
use crate::prepare::PrepareError;
use crate::pyfmt::{py_float, py_floordiv};
use crate::report::Report;
use crate::world::world_to_lonlat;
use crate::{band, layout};

/// The coverage of each band present, bands in the order they first appear.
pub(crate) type Coverage<'g> = Vec<(u8, Geom<'g>)>;
/// The features of each band.
pub(crate) type ByBand = Vec<(u8, Vec<LFeature>)>;
/// A band, its tiles and the features of its tiles.
pub type BandLayout = (u8, Vec<Plan>, Vec<LFeature>);

fn err(s: impl Into<String>) -> PrepareError {
    PrepareError(s.into())
}

pub(crate) fn gerr(e: GeosError) -> PrepareError {
    PrepareError(format!("GEOS: {}", e.0))
}

/// The view levels of each band.
fn levels(u: u8) -> (i64, i64) {
    match u {
        6 => (0, 1),
        5 => (2, 3),
        4 => (4, 5),
        3 => (6, 7),
        2 => (8, 9),
        _ => (10, 11),
    }
}

fn band_name(u: u8) -> &'static str {
    [
        "", "overview", "general", "coastal", "approach", "harbour", "berthing",
    ][u as usize]
}

/// The point classes of the next finer band that `--promote-marks` brings forward, to the finest
/// view level of a band only: hazards, lights, buoys, beacons and their equipment.
const PROMOTE_CLASSES: &[&str] = &[
    "UWTROC", "OBSTRN", "WRECKS", "LIGHTS", "LITFLT", "LITVES", "FOGSIG", "RTPBCN", "TOPMAR",
    "DAYMAR", "BOYLAT", "BOYCAR", "BOYISD", "BOYSAW", "BOYSPP", "BOYINB", "BCNLAT", "BCNCAR",
    "BCNISD", "BCNSAW", "BCNSPP",
];
/// Internal attribute of a promoted mark: the only view level it is drawn at.
pub(crate) const LEVEL: &str = "__level";
/// Equipment without SCAMIN follows its structure at the same position.
const EQUIPMENT: &[&str] = &["TOPMAR", "DAYMAR", "FOGSIG", "RTPBCN", "LIGHTS"];
/// The standard display pixel (0.28 mm) of display-scale arithmetic.
const PIXEL_M: f64 = 0.00028;

/// {band: [(lo, hi)]} view level ranges of the bands present, chunks of at most six levels.
pub(crate) fn level_ranges(present: &[u8], overview: i64) -> Vec<(u8, Vec<(i64, i64)>)> {
    let mut p: Vec<u8> = present.to_vec();
    p.sort_unstable();
    p.dedup();
    let mut out = Vec::new();
    for &u in &p {
        let (mut lo, mut hi) = levels(u);
        if Some(&u) == p.last() {
            lo = 0;
        }
        if Some(&u) == p.first() {
            hi = hi.max(overview);
        }
        let mut chunks = Vec::new();
        while lo <= hi {
            let h = hi.min(lo + 5);
            chunks.push((lo, h));
            lo = h + 1;
        }
        out.push((u, chunks));
    }
    out
}

/// A ring as the reference's polygon constructor takes it (closed, a three-point ring padded).
fn closed(part: &[P]) -> Vec<P> {
    let mut r = part.to_vec();
    if !r.is_empty() && (r.len() == 3 || r[0] != r[r.len() - 1]) {
        r.push(r[0]);
    }
    r
}

/// Polygons only: a collection becomes the MultiPolygon of its polygons and the members of its
/// MultiPolygons; anything else is None.
fn polys_only<'g>(g: &'g Geos, p: Geom<'g>) -> Result<Option<Geom<'g>>, GeosError> {
    if p.is_empty()? {
        return Ok(None);
    }
    match p.type_id() {
        geos::POLYGON | geos::MULTIPOLYGON => Ok(Some(p)),
        geos::COLLECTION => {
            let members = p.members()?;
            let mut ps: Vec<Geom> = Vec::new();
            for m in &members {
                if m.type_id() == geos::POLYGON && !m.is_empty()? {
                    ps.push(m.clone_geom()?);
                }
            }
            for m in &members {
                if m.type_id() == geos::MULTIPOLYGON {
                    ps.extend(m.members()?);
                }
            }
            if ps.is_empty() {
                return Ok(None);
            }
            let refs: Vec<&Geom> = ps.iter().collect();
            Ok(Some(g.multipolygon(&refs)?))
        }
        _ => Ok(None),
    }
}

/// The (Multi)Polygon of an area feature's rings: shell + holes when that is a valid polygon,
/// else the even-odd union of the repaired rings.
pub fn area_geom<'g>(g: &'g Geos, parts: &[Part]) -> Result<Option<Geom<'g>>, GeosError> {
    let rings: Vec<Vec<P>> = parts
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
    let mut each: Vec<Geom> = Vec::new();
    for r in &rings {
        let Ok(p) = g.polygon(std::slice::from_ref(r)) else {
            continue;
        };
        let Ok(v) = p.make_valid() else { continue };
        each.extend(polys_only(g, v)?);
    }
    match even_odd(each)? {
        Some(a) => polys_only(g, a),
        None => Ok(None),
    }
}

/// The even-odd union: XOR of neighbours, pair by pair. One growing result is quadratic in the
/// number of polygons, and an area of a tile source can have thousands of rings.
pub(crate) fn even_odd<'g>(mut level: Vec<Geom<'g>>) -> Result<Option<Geom<'g>>, GeosError> {
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        let mut it = level.into_iter();
        while let Some(a) = it.next() {
            next.push(match it.next() {
                Some(b) => a.symmetric_difference(&b)?,
                None => a,
            });
        }
        level = next;
    }
    Ok(level.pop())
}

fn polygons<'g>(p: &Geom<'g>, out: &mut Vec<Geom<'g>>) -> Result<(), GeosError> {
    if p.is_empty()? {
        return Ok(());
    }
    match p.type_id() {
        geos::POLYGON => out.push(p.clone_geom()?),
        4..=7 => {
            for m in p.members()? {
                polygons(&m, out)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn lines<'g>(p: &Geom<'g>, out: &mut Vec<Vec<P>>) -> Result<(), GeosError> {
    if p.is_empty()? {
        return Ok(());
    }
    match p.type_id() {
        geos::LINESTRING | geos::LINEARRING => out.push(p.coords()?),
        4..=7 => {
            for m in p.members()? {
                lines(&m, out)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Points rounded half to even onto the integer grid, repeats dropped.
fn ring_pts(coords: &[P]) -> Vec<P> {
    let mut out: Vec<P> = Vec::with_capacity(coords.len());
    for &(x, y) in coords {
        let p = (x.round_ties_even(), y.round_ties_even());
        if out.last() != Some(&p) {
            out.push(p);
        }
    }
    out
}

fn extent(f: &LFeature) -> (f64, f64, f64, f64) {
    let mut b = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for part in &f.parts {
        for &(x, y) in part.iter() {
            b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
        }
    }
    b
}

fn first_xy(f: &LFeature) -> (f64, f64) {
    let p = f
        .parts
        .first()
        .and_then(|p| p.first())
        .copied()
        .unwrap_or((f64::NAN, f64::NAN));
    let (x, y) = (p.0, p.1);
    (x, y)
}

fn is_catcov_1(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Int(1))) || matches!(v, Some(Value::Float(f)) if *f == 1.0)
}

fn attr<'f>(f: &'f LFeature, key: &str) -> Option<&'f Value> {
    f.attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// The coverage of one cell: its M_COVR CATCOV 1 areas, else the bbox of its features -> (areas,
/// taken from the bbox); no areas for a cell without data.
fn cell_areas<'g>(g: &'g Geos, fs: &[LFeature]) -> Result<(Vec<Geom<'g>>, bool), PrepareError> {
    let mut polys: Vec<Geom> = Vec::new();
    for f in fs {
        if f.cls == "M_COVR" && f.prim == Prim::Area && is_catcov_1(attr(f, "CATCOV")) {
            if let Some(p) = area_geom(g, &f.parts).map_err(gerr)? {
                polys.push(p);
            }
        }
    }
    if !polys.is_empty() {
        return Ok((polys, false));
    }
    let b = fs.iter().map(extent).fold(
        (
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ),
        |a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)),
    );
    if b.0 > b.2 {
        return Ok((polys, false));
    }
    polys.push(g.rect(b.0, b.1, b.2, b.3).map_err(gerr)?);
    Ok((polys, true))
}

fn union<'g>(g: &'g Geos, ps: &[Geom<'g>]) -> Result<Geom<'g>, PrepareError> {
    let refs: Vec<&Geom> = ps.iter().collect();
    g.union_all(&refs).map_err(gerr)
}

/// The coverage of cells taken as charts of one scale.
pub(crate) fn coverage_of_all<'g>(
    g: &'g Geos,
    cells: &[(String, Vec<LFeature>)],
) -> Result<Geom<'g>, PrepareError> {
    let mut each = Vec::new();
    for (_, fs) in cells {
        let (polys, _) = cell_areas(g, fs)?;
        if !polys.is_empty() {
            each.push(union(g, &polys)?);
        }
    }
    union(g, &each)
}

/// {band: coverage}: the union of the M_COVR CATCOV 1 areas of the band's cells; a cell without
/// one gives the bbox of its features.  Bands in the order they first appear.
pub(crate) fn coverage<'g>(
    g: &'g Geos,
    cells: &[(String, Vec<LFeature>)],
    overlays: &HashSet<String>,
) -> Result<(Coverage<'g>, Vec<String>), PrepareError> {
    let mut per: Vec<(u8, Vec<Geom<'g>>)> = Vec::new();
    let mut missing = Vec::new();
    for (name, fs) in cells.iter().filter(|(n, _)| !overlays.contains(n)) {
        let Some(u) = cell_band(name) else { continue };
        let (polys, from_bbox) = cell_areas(g, fs)?;
        if polys.is_empty() {
            continue;
        }
        if from_bbox {
            missing.push(name.clone());
        }
        match per.iter_mut().find(|(k, _)| *k == u) {
            Some((_, v)) => v.extend(polys),
            None => per.push((u, polys)),
        }
    }
    let mut out = Vec::new();
    for (u, ps) in per {
        out.push((u, union(g, &ps)?));
    }
    Ok((out, missing))
}

/// The bands by preference as the source of band u's tiles: u, then by distance, the finer band
/// first at equal distance.
fn source_order(u: u8, bands: &[u8]) -> Vec<u8> {
    let mut b = bands.to_vec();
    b.sort_by_key(|&k| ((k as i64 - u as i64).abs(), -(k as i64)));
    b
}

/// [(band k, region)] for the tiles of band u: where band k is the source.  Preference: u, then
/// the nearest band, the finer before the coarser at the same distance.
fn source_regions<'g>(u: u8, cov: &[(u8, Geom<'g>)]) -> Result<Vec<(u8, Geom<'g>)>, GeosError> {
    let bands: Vec<u8> = cov.iter().map(|(k, _)| *k).collect();
    let mut taken: Option<Geom<'g>> = None;
    let mut out = Vec::new();
    for k in source_order(u, &bands) {
        let Some((_, c)) = cov.iter().find(|(b, _)| *b == k) else {
            continue;
        };
        let r = match &taken {
            None => c.clone_geom()?,
            Some(t) => c.difference(t)?,
        };
        taken = Some(match taken {
            None => c.clone_geom()?,
            Some(t) => t.union(c)?,
        });
        out.push((k, r));
    }
    Ok(out)
}

/// The feature restricted to `region` (itself when it lies inside, nothing when outside).
/// Areas become one feature per polygon piece; a land area cut here never grows a coastline
/// along the cut (`__nocoast`); with `coast` its own rings, clipped as lines, are added as COALNE.
pub fn clip_feature<'g>(
    g: &'g Geos,
    f: &LFeature,
    region: &Geom<'g>,
    prep: &geos::Prepared<'_>,
    coast: bool,
) -> Result<Vec<LFeature>, GeosError> {
    let (x0, y0, x1, y1) = extent(f);
    let b = if x1 > x0 || y1 > y0 {
        g.rect(x0, y0, x1, y1)?
    } else {
        let (x, y) = first_xy(f);
        g.point(x, y)?
    };
    if !prep.intersects(&b)? {
        return Ok(Vec::new());
    }
    if prep.contains(&b)? {
        return Ok(vec![f.clone()]);
    }
    let mk = |cls: &str, prim: Prim, parts: Vec<Part>, attrs: Vec<(String, Value)>| LFeature {
        cls: cls.to_string(),
        prim,
        parts,
        attrs,
        row: f.row,
    };
    match f.prim {
        Prim::Point => {
            let mut parts = Vec::new();
            for p in &f.parts {
                if prep.contains(&g.point(p[0].0, p[0].1)?)? {
                    parts.push(p.clone());
                }
            }
            Ok(if parts.is_empty() {
                Vec::new()
            } else {
                vec![mk(&f.cls, f.prim, parts, f.attrs.clone())]
            })
        }
        Prim::Line => {
            let parts = clip_lines(g, &f.parts, region)?;
            Ok(if parts.is_empty() {
                Vec::new()
            } else {
                vec![mk(&f.cls, f.prim, parts, f.attrs.clone())]
            })
        }
        Prim::Area => {
            let Some(a) = area_geom(g, &f.parts)? else {
                return Ok(Vec::new());
            };
            let mut attrs = f.attrs.clone();
            if layout::COAST_OF.contains(&f.cls.as_str()) {
                crate::report::set(&mut attrs, "__nocoast", Value::Int(1));
            }
            let mut pieces = Vec::new();
            polygons(&a.intersection(region)?, &mut pieces)?;
            let mut out = Vec::new();
            for p in pieces {
                let parts: Vec<Part> = p
                    .oriented_rings()?
                    .iter()
                    .map(|r| ring_pts(r))
                    .filter(|r| r.len() >= 4)
                    .map(Arc::new)
                    .collect();
                if !parts.is_empty() {
                    out.push(mk(&f.cls, f.prim, parts, attrs.clone()));
                }
            }
            if coast && layout::COAST_OF.contains(&f.cls.as_str()) && !out.is_empty() {
                let c = clip_lines(g, &f.parts, region)?;
                if !c.is_empty() {
                    out.push(LFeature {
                        cls: "COALNE".into(),
                        prim: Prim::Line,
                        parts: c,
                        attrs: Vec::new(),
                        row: None,
                    });
                }
            }
            Ok(out)
        }
    }
}

/// The parts (as one MultiLineString) intersected with the region, on the integer grid.
fn clip_lines<'g>(g: &'g Geos, parts: &[Part], region: &Geom<'g>) -> Result<Vec<Part>, GeosError> {
    let ls: Vec<Geom> = parts
        .iter()
        .filter(|p| p.len() >= 2)
        .map(|p| g.line(p))
        .collect::<Result<_, _>>()?;
    let refs: Vec<&Geom> = ls.iter().collect();
    let m = g.multilinestring(&refs)?;
    let mut cut = Vec::new();
    lines(&m.intersection(region)?, &mut cut)?;
    Ok(cut
        .iter()
        .map(|c| ring_pts(c))
        .filter(|c| c.len() >= 2)
        .map(Arc::new)
        .collect())
}

fn wu_per_px(level: i64) -> f64 {
    62.0 * 2f64.powi((level - 6) as i32)
}

/// SCAMIN of a source feature (kept with the report row: it has no slot).
fn scamin(f: &LFeature, rep: &Report) -> Option<f64> {
    let v = attr(f, "SCAMIN").cloned().or_else(|| {
        f.row.and_then(|r| {
            rep.rows[r]
                .attrs_not_written_detail
                .iter()
                .find(|(k, _)| k == "SCAMIN")
                .map(|(_, v)| v.clone())
        })
    })?;
    match v {
        Value::Null => None,
        Value::Str(s) if s.is_empty() => None,
        Value::Str(s) => py_float(&s),
        Value::Int(i) => Some(i as f64),
        Value::Float(x) => Some(x),
        Value::Bool(b) => Some(if b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// Display scale 1:N of the middle resolution of `level` at world y.
fn band_scale(level: i64, y: f64) -> f64 {
    let (_, lat) = world_to_lonlat(0.0, y);
    wu_per_px(level) * lat.to_radians().cos() / PIXEL_M
}

/// The S-57 SCAMIN rule for promotion: a point of the finer band is brought forward only if it
/// would show at the band's typical display scale; equipment without SCAMIN follows its structure.
fn scamin_ok<'f>(finer: Vec<&'f LFeature>, lo: i64, rep: &Report) -> Vec<&'f LFeature> {
    let mut keep = Vec::new();
    let mut pend = Vec::new();
    let mut at = std::collections::HashSet::new();
    for f in finer {
        let (x, y) = first_xy(f);
        let sc = scamin(f, rep);
        if sc.is_none() && EQUIPMENT.contains(&f.cls.as_str()) {
            pend.push(f);
            continue;
        }
        if sc.is_none_or_ge(band_scale(lo, y)) {
            keep.push(f);
            at.insert((x.round_ties_even() as i64, y.round_ties_even() as i64));
        }
    }
    for f in pend {
        let (x, y) = first_xy(f);
        if at.contains(&(x.round_ties_even() as i64, y.round_ties_even() as i64)) {
            keep.push(f);
        }
    }
    keep
}

trait GeOpt {
    fn is_none_or_ge(&self, v: f64) -> bool;
}

impl GeOpt for Option<f64> {
    fn is_none_or_ge(&self, v: f64) -> bool {
        match self {
            None => true,
            Some(s) => *s >= v,
        }
    }
}

fn promotable(f: &LFeature) -> bool {
    f.prim == Prim::Point
        && PROMOTE_CLASSES.contains(&f.cls.as_str())
        && f.parts.first().is_some_and(|p| !p.is_empty())
        && !f.name_only()
}

/// The points of the next finer band for band u's tiles that pass the SCAMIN rule, without
/// those that repeat a point of the same class of band u within 2 px of its finest level.
fn promoted_marks<'f>(
    u: u8,
    by_band: &'f [(u8, Vec<LFeature>)],
    own: &[LFeature],
    lo: i64,
    rep: &Report,
) -> Vec<&'f LFeature> {
    let finer: Vec<&LFeature> = by_band
        .iter()
        .filter(|(k, _)| *k == u + 1)
        .flat_map(|(_, fs)| fs.iter())
        .filter(|f| promotable(f))
        .collect();
    let finer = scamin_ok(finer, lo, rep);
    if finer.is_empty() {
        return Vec::new();
    }
    let d = 2.0 * wu_per_px(lo);
    let cellof = |x: f64, y: f64| (py_floordiv(x, d) as i64, py_floordiv(y, d) as i64);
    let mut have: std::collections::HashMap<(String, i64, i64), Vec<P>> =
        std::collections::HashMap::new();
    for f in own.iter().filter(|f| promotable(f)) {
        let (x, y) = first_xy(f);
        let (gx, gy) = cellof(x, y);
        have.entry((f.cls.clone(), gx, gy))
            .or_default()
            .push((x, y));
    }
    let mut out = Vec::new();
    for f in finer {
        let (x, y) = first_xy(f);
        let (gx, gy) = cellof(x, y);
        let mut near = false;
        'n: for i in -1..=1 {
            for j in -1..=1 {
                if let Some(ps) = have.get(&(f.cls.clone(), gx + i, gy + j)) {
                    if ps
                        .iter()
                        .any(|&(px, py)| (px - x) * (px - x) + (py - y) * (py - y) <= d * d)
                    {
                        near = true;
                        break 'n;
                    }
                }
            }
        }
        if !near {
            out.push(f);
        }
    }
    out
}

fn bounds_of(g: &Geom<'_>) -> Result<(f64, f64, f64, f64), GeosError> {
    if g.is_empty()? {
        Ok((f64::NAN, f64::NAN, f64::NAN, f64::NAN))
    } else {
        g.envelope()
    }
}

/// The tiles of the level ranges that meet `region`.
/// The tiles (in their order) that meet the region: a run of tiles is tested by its bounding
/// box first -- missed by the region, none of them meets it; inside it, all do -- the same
/// answer as one test per tile, with far fewer tests where the region is sparse.
fn tiles_meeting(
    g: &Geos,
    pr: &geos::Prepared<'_>,
    tiles: &[(i64, i64, i64, i64)],
    out: &mut Vec<(i64, i64, i64, i64)>,
) -> Result<(), GeosError> {
    let rect = |t: (i64, i64, i64, i64)| g.rect(t.0 as f64, t.1 as f64, t.2 as f64, t.3 as f64);
    if tiles.len() <= 4 {
        for &t in tiles {
            if pr.intersects(&rect(t)?)? {
                out.push(t);
            }
        }
        return Ok(());
    }
    let bb = tiles.iter().fold(tiles[0], |a, t| {
        (a.0.min(t.0), a.1.min(t.1), a.2.max(t.2), a.3.max(t.3))
    });
    let r = rect(bb)?;
    if !pr.intersects(&r)? {
        return Ok(());
    }
    if pr.contains(&r)? {
        out.extend_from_slice(tiles);
        return Ok(());
    }
    let (a, b) = tiles.split_at(tiles.len() / 2);
    tiles_meeting(g, pr, a, out)?;
    tiles_meeting(g, pr, b, out)
}

fn plan_band_tiles(
    g: &Geos,
    region: &Geom<'_>,
    ranges: &[(i64, i64)],
) -> Result<Vec<Plan>, PrepareError> {
    let pr = region.prepare().map_err(gerr)?;
    let (x0, y0, x1, y1) = bounds_of(region).map_err(gerr)?;
    let mut plans = Vec::new();
    for &(lo, hi) in ranges {
        let a = band::grid_for(hi, lo);
        let tiles = band::tiles_in(x0, y0, x1, y1, hi).ok_or_else(|| {
            err(format!(
                "the data reaches beyond the tile rows of band {hi} (the engine's world ends at +-83 deg \
                 of latitude; the last row ends short of it)"
            ))
        })?;
        let mut hit = Vec::new();
        tiles_meeting(g, &pr, &tiles, &mut hit).map_err(gerr)?;
        for t in hit {
            let b = crate::dateline::tile_band(t, a, a)
                .ok_or_else(|| err(format!("tile {t:?} lies beyond the engine's world")))?;
            if (b.zmin, b.zmax) != (hi, lo) {
                return Err(err(format!(
                    "tile {t:?}: band {}..{} not {lo}..{hi}",
                    b.zmax, b.zmin
                )));
            }
            plans.push(Plan {
                bbox: t,
                a,
                band: b,
                kind: if lo <= 6 { "detail" } else { "overview" },
            });
        }
    }
    Ok(plans)
}

/// The usage band layout of a multi-band card -> [(band, plans, features)], finest band first.
/// One feature of a coarser band k for band u's tiles: `__strid` taken off when only its shape
/// is filled in, dropped when it misses the tiles, else clipped to the region.
fn fill_one<'g>(
    g: &'g Geos,
    f: &LFeature,
    shape_only: bool,
    r: &Geom<'g>,
    pr: &geos::Prepared<'_>,
    ptiles: &geos::Prepared<'_>,
    coast: bool,
) -> Result<Vec<LFeature>, GeosError> {
    let stripped;
    let f = if shape_only && f.attrs.iter().any(|(a, _)| a == "__strid") {
        let mut c = f.clone();
        c.attrs.retain(|(a, _)| a != "__strid");
        stripped = c;
        &stripped
    } else {
        f
    };
    let (x0, y0, x1, y1) = extent(f);
    let b = g.rect(x0, y0, x1 + 1e-6, y1 + 1e-6)?;
    if !ptiles.intersects(&b)? {
        return Ok(Vec::new());
    }
    clip_feature(g, f, r, pr, coast)
}

/// The features of the cells by band (bands in the order they first appear), and those of the
/// overlays.
pub(crate) fn split_bands(
    cells: &[(String, Vec<LFeature>)],
    overlays: &HashSet<String>,
) -> Result<(ByBand, Vec<LFeature>), PrepareError> {
    let mut by_band: Vec<(u8, Vec<LFeature>)> = Vec::new();
    let mut extra: Vec<LFeature> = Vec::new();
    for (n, fs) in cells {
        if overlays.contains(n) {
            extra.extend(fs.iter().filter(|f| !f.parts.is_empty()).cloned());
            continue;
        }
        let u = cell_band(n).ok_or_else(|| err(format!("cell {n} has no usage band")))?;
        let keep = fs.iter().filter(|f| !f.parts.is_empty()).cloned();
        match by_band.iter_mut().find(|(k, _)| *k == u) {
            Some((_, v)) => v.extend(keep),
            None => by_band.push((u, keep.collect())),
        }
    }
    Ok((by_band, extra))
}

fn of_band(by_band: &[(u8, Vec<LFeature>)], u: u8) -> &[LFeature] {
    by_band
        .iter()
        .find(|(k, _)| *k == u)
        .map_or(&[][..], |(_, v)| v.as_slice())
}

/// The features of the tiles (`tiles_area`) of band u -> (features, promoted marks among them):
/// its own whole, those of the other bands cut to where they are the source.  `promote_lo`: the
/// band's finest view level when marks of the next finer band are brought forward.
pub(crate) fn band_features<'g>(
    g: &'g Geos,
    u: u8,
    by_band: &[(u8, Vec<LFeature>)],
    cov: &[(u8, Geom<'g>)],
    tiles_area: &Geom<'g>,
    promote_lo: Option<i64>,
    rep: &Report,
) -> Result<(Vec<LFeature>, usize), PrepareError> {
    let coast = !by_band
        .iter()
        .any(|(_, fs)| fs.iter().any(|f| f.cls == "COALNE"));
    let mut feats: Vec<LFeature> = of_band(by_band, u).to_vec();
    let mut npro = 0;
    if let Some(lo) = promote_lo {
        if let Some((_, mine)) = cov.iter().find(|(k, _)| *k == u) {
            let mi = mine.intersection(tiles_area).map_err(gerr)?;
            let pm = mi.prepare().map_err(gerr)?;
            let own_u = of_band(by_band, u);
            for f in promoted_marks(u, by_band, own_u, lo, rep) {
                let (x, y) = first_xy(f);
                if pm.contains(&g.point(x, y).map_err(gerr)?).map_err(gerr)? {
                    let mut f = f.clone();
                    crate::report::set(&mut f.attrs, LEVEL, Value::Int(lo as i128));
                    feats.push(f);
                    npro += 1;
                }
            }
        }
    }
    for (k, region_k) in source_regions(u, cov).map_err(gerr)? {
        if k == u || region_k.is_empty().map_err(gerr)? {
            continue;
        }
        let r = region_k.intersection(tiles_area).map_err(gerr)?;
        if r.is_empty().map_err(gerr)? {
            continue;
        }
        let shape_only = k > u + 1;
        let todo: Vec<&LFeature> = of_band(by_band, k)
            .iter()
            .filter(|f| !f.parts.is_empty() && !(shape_only && f.prim == Prim::Point))
            .collect();
        // the clip of each feature in parallel (region and tiles moved as WKB), in order
        let (r_wkb, t_wkb) = (
            r.to_wkb().map_err(gerr)?,
            tiles_area.to_wkb().map_err(gerr)?,
        );
        let clipped = crate::par::map(todo.len(), |items| {
            let g = Geos::new();
            let mut out = Vec::new();
            let setup = (|| -> Result<_, GeosError> {
                let r = g.from_wkb(&r_wkb)?;
                let t = g.from_wkb(&t_wkb)?;
                Ok((r, t))
            })();
            let (r, t) = match setup {
                Ok(v) => v,
                Err(e) => return items.map(|j| (j, Err(e.clone()))).collect(),
            };
            let (pr, pt) = match (r.prepare(), t.prepare()) {
                (Ok(pr), Ok(pt)) => (pr, pt),
                (Err(e), _) | (_, Err(e)) => return items.map(|j| (j, Err(e.clone()))).collect(),
            };
            for j in items {
                out.push((j, fill_one(&g, todo[j], shape_only, &r, &pr, &pt, coast)));
            }
            out
        });
        for c in clipped {
            feats.extend(c.map_err(gerr)?);
        }
    }
    Ok((feats, npro))
}

/// The tiles and features of every band present, the finest first.  `sonar`: features that need
/// tiles too but are merged by the caller.
pub fn plan(
    g: &Geos,
    cells: &[(String, Vec<LFeature>)],
    overlays: &HashSet<String>,
    overview: i64,
    promote: bool,
    sonar: &[LFeature],
    rep: &Report,
) -> Result<Vec<BandLayout>, PrepareError> {
    let (by_band, extra) = split_bands(cells, overlays)?;
    let own = |u: u8| -> &[LFeature] {
        by_band
            .iter()
            .find(|(k, _)| *k == u)
            .map_or(&[][..], |(_, v)| v.as_slice())
    };
    let (cov, missing) = coverage(g, cells, overlays)?;
    if !missing.is_empty() {
        crate::say_err!(
            "[bands] {} cell(s) without M_COVR CATCOV 1, their data extent is their coverage: {}",
            missing.len(),
            missing.join(", ")
        );
    }
    let present: Vec<u8> = cov.iter().map(|(u, _)| *u).collect();
    let ranges = level_ranges(&present, overview);
    let all: Vec<&Geom> = cov.iter().map(|(_, c)| c).collect();
    let allcov = g.union_all(&all).map_err(gerr)?;
    let umin = *present.iter().min().ok_or_else(|| err("no coverage"))?;
    let mut bands_desc = present.clone();
    bands_desc.sort_unstable_by(|a, b| b.cmp(a));
    let mut out = Vec::new();
    for u in bands_desc {
        let mut region = if u == umin {
            allcov.clone_geom().map_err(gerr)?
        } else {
            let parts: Vec<&Geom> = cov
                .iter()
                .filter(|(k, _)| *k >= u)
                .map(|(_, c)| c)
                .collect();
            g.union_all(&parts).map_err(gerr)?
        };
        {
            let pr = region.prepare().map_err(gerr)?;
            let mut outside = Vec::new();
            for f in own(u).iter().chain(&extra).chain(sonar) {
                let (x0, y0, x1, y1) = extent(f);
                let b = g
                    .rect(x0 - 1.0, y0 - 1.0, x1 + 1.0, y1 + 1.0)
                    .map_err(gerr)?;
                if !pr.intersects(&b).map_err(gerr)? {
                    outside.push(b);
                }
            }
            drop(pr);
            let mut parts: Vec<&Geom> = vec![&region];
            parts.extend(outside.iter());
            let merged = g.union_all(&parts).map_err(gerr)?;
            drop(parts);
            region = merged;
        }
        let rng = &ranges
            .iter()
            .find(|(k, _)| *k == u)
            .ok_or_else(|| err("no levels"))?
            .1;
        let plans = plan_band_tiles(g, &region, rng)?;
        if plans.is_empty() {
            continue;
        }
        let boxes: Vec<Geom> = plans
            .iter()
            .map(|p| {
                g.rect(
                    p.bbox.0 as f64,
                    p.bbox.1 as f64,
                    p.bbox.2 as f64,
                    p.bbox.3 as f64,
                )
            })
            .collect::<Result<_, _>>()
            .map_err(gerr)?;
        let brefs: Vec<&Geom> = boxes.iter().collect();
        let tiles_area = g.union_all(&brefs).map_err(gerr)?;
        let lo = rng.iter().map(|r| r.0).min().unwrap_or(0);
        let (mut feats, npro) = band_features(
            g,
            u,
            &by_band,
            &cov,
            &tiles_area,
            promote.then_some(lo),
            rep,
        )?;
        let n_own = own(u).len();
        let n_filled = feats.len() - n_own - npro;
        feats.extend(extra.iter().cloned());
        let levels: Vec<String> = rng.iter().map(|(a, b)| format!("{a}..{b}")).collect();
        crate::say_err!(
            "[bands] band {u} ({}): levels {}, {} tile(s), {} own + {} filled feature(s){}{}",
            band_name(u),
            levels.join(", "),
            plans.len(),
            n_own,
            n_filled,
            if promote {
                format!(", {npro} mark(s) of band {} promoted", u + 1)
            } else {
                String::new()
            },
            if extra.is_empty() {
                String::new()
            } else {
                format!(", {} from GeoJSON", extra.len())
            }
        );
        out.push((u, plans, feats));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finer_band_wins_a_tie() {
        assert_eq!(source_order(4, &[3, 5, 4]), vec![4, 5, 3]);
        assert_eq!(source_order(5, &[3, 4, 6]), vec![6, 4, 3]);
    }

    #[test]
    fn level_ranges_of_the_bands_present() {
        // the finest band from level 0, the coarsest up to the overview level, six levels a block
        assert_eq!(
            level_ranges(&[5, 3, 4], 11),
            vec![(3, vec![(6, 11)]), (4, vec![(4, 5)]), (5, vec![(0, 3)])]
        );
        assert_eq!(
            level_ranges(&[6, 1], 15),
            vec![(1, vec![(10, 15)]), (6, vec![(0, 1)])]
        );
    }

    #[test]
    fn many_overlapping_rings_by_the_even_odd_rule() {
        // the rings overlap, so shell + holes is no valid polygon; an odd number of them in a row
        let sq = |x: f64, y: f64, s: f64| -> Part {
            Arc::new(vec![(x, y), (x + s, y), (x + s, y + s), (x, y + s), (x, y)])
        };
        let g = Geos::new();
        let area = |parts: &[Part]| area_geom(&g, parts).unwrap().map(|a| a.area().unwrap());
        // squares of side 10, each overlapping the next by 5 x 10: every overlap counts twice
        let row: Vec<Part> = (0..7).map(|i| sq(5.0 * i as f64, 0.0, 10.0)).collect();
        assert_eq!(area(&row), Some(7.0 * 100.0 - 2.0 * 6.0 * 50.0));
        // shell, hole and an island in the hole
        let nested = [sq(0.0, 0.0, 30.0), sq(5.0, 5.0, 20.0), sq(10.0, 10.0, 5.0)];
        assert_eq!(area(&nested), Some(900.0 - 400.0 + 25.0));
        // a ring given twice cancels out
        assert_eq!(area(&[sq(0.0, 0.0, 10.0), sq(0.0, 0.0, 10.0)]), None);
        assert_eq!(area(&[]), None);
    }

    #[test]
    fn rings_land_on_the_grid() {
        assert_eq!(
            ring_pts(&[(0.5, 1.5), (0.4, 1.6), (2.5, 2.0)]),
            vec![(0.0, 2.0), (2.0, 2.0)]
        );
    }
}
