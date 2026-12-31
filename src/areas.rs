// SPDX-License-Identifier: AGPL-3.0-or-later
//! Feature preparation, stage "prep": per cell, after the read stage,
//!  1. depth bands are checked (`validate_depths`): a DEPARE / DRGARE needs numeric bounds
//!     inside the plausible range; a missing single bound of a DEPARE is synthesized 0.1 m
//!     away, a DRGARE keeps its source bounds; a violation is the drop `invalid-depth`;
//!  2. water never lies over land (`resolve_overlaps`): the land is cut out of a DEPARE /
//!     DRGARE that overlaps an LNDARE (a hole, or several pieces of the same report row), and a
//!     water area that cannot be tested or vanishes is dropped (`overlap`); other overlapping
//!     area pairs are left as stored and counted in one warning;
//!  3. nested water is cut (`cut_nested_water`): a water area wholly inside another water area
//!     is cut out of the outer one (S-57 asks for non-overlapping Group 1 coverage).
//!
//! The polygon operations are single GEOS calls (src/geos.rs), so the coordinates of every
//! cut piece are the reference's: shells counter-clockwise, holes clockwise, rounded half to
//! even onto the integer world grid.

use std::collections::HashMap;

use crate::feature::{Prim, Pt, Value};
use crate::geos::{self, Geom, Geos, GeosError};
use crate::prepare::{PCell, PFeature, PrepareError};
use crate::pyfmt::{py_float, py_float_repr, py_repr};
use crate::report::{set, Log, Report, Row};

/// The plausible depth range of a band, metres.
pub const DEPTH_MIN: f64 = -20.0;
pub const DEPTH_MAX: f64 = 12000.0;

const WATER_CLASSES: &[&str] = &["DEPARE", "DRGARE"];
const LAND_CLASS: &str = "LNDARE";
const NESTED_WATER_CLASSES: &[&str] = &["DEPARE", "DRGARE", "UNSARE"];
/// An overlap <= 1 wu^2 or < 1e-4 of the inner area is edge noise.
const NESTED_NOISE_WU2: f64 = 1.0;
const NESTED_NOISE_FRAC: f64 = 1e-4;
/// The inner area counts as inside when >= 99.9 % of it lies in the outer one.
const NESTED_INSIDE_FRAC: f64 = 0.999;

impl From<GeosError> for PrepareError {
    fn from(e: GeosError) -> Self {
        PrepareError(format!("GEOS: {e}"))
    }
}

/// The value as Python's `float()` makes it; `Err` where Python raises.
fn to_float(v: &Value) -> Result<f64, ()> {
    match v {
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Int(i) => Ok(*i as f64),
        Value::Float(f) => Ok(*f),
        Value::Str(s) => py_float(s).ok_or(()),
        Value::Null | Value::List(_) | Value::Map(_) => Err(()),
    }
}

fn get<'v>(attrs: &'v [(String, Value)], key: &str) -> Option<&'v Value> {
    attrs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
        .filter(|v| **v != Value::Null)
}

fn repr_opt(v: Option<f64>) -> String {
    v.map_or_else(|| "None".into(), py_float_repr)
}

/// What the depth check made of one band: the problem that drops it, or the warning it gets.
enum Band {
    Bad(String),
    Ok(Option<(&'static str, String)>),
}

fn check_band(cls: &str, a: &mut Vec<(String, Value)>) -> Band {
    let drgare = cls == "DRGARE";
    let (lo0, hi0) = (get(a, "DRVAL1").cloned(), get(a, "DRVAL2").cloned());
    if lo0.is_none() && hi0.is_none() {
        return Band::Bad("missing DRVAL1+DRVAL2".into());
    }
    let repr = |v: &Option<Value>| v.as_ref().map_or_else(|| "None".into(), py_repr);
    // float() of the lower bound first, then of the upper one (a failure of the upper one
    // names the lower one already converted)
    let lo = match &lo0 {
        None => None,
        Some(v) => match to_float(v) {
            Ok(f) => Some(f),
            Err(()) => {
                return Band::Bad(format!("not numeric ({}, {})", repr(&lo0), repr(&hi0)));
            }
        },
    };
    let hi = match &hi0 {
        None => None,
        Some(v) => match to_float(v) {
            Ok(f) => Some(f),
            Err(()) => {
                return Band::Bad(format!(
                    "not numeric ({}, {})",
                    repr(&lo.map(Value::Float)),
                    repr(&hi0)
                ));
            }
        },
    };
    let mut synth = None;
    let mut kept = None;
    let (lo, hi) = match (lo, hi) {
        (None, Some(h)) => {
            synth = Some("DRVAL1 := DRVAL2 - 0.1");
            (h - 0.1, Some(h))
        }
        (Some(l), None) => {
            if drgare {
                kept = Some("DRVAL2 absent in the source, kept absent (S-52 paints DRVAL1)");
                (l, None)
            } else {
                synth = Some("DRVAL2 := DRVAL1 + 0.1");
                (l, Some(l + 0.1))
            }
        }
        (Some(l), Some(h)) if l == h => {
            if drgare {
                kept = Some("DRVAL1 == DRVAL2 in the source, kept (vmin == vmax)");
                (l, Some(h))
            } else {
                synth = Some("DRVAL2 := DRVAL1 + 0.1 (was equal)");
                (l, Some(l + 0.1))
            }
        }
        (Some(l), h) => (l, h),
        (None, None) => unreachable!("both absent is handled above"),
    };
    set(a, "DRVAL1", Value::Float(lo));
    match hi {
        None => a.retain(|(k, _)| k != "DRVAL2"),
        Some(h) => set(a, "DRVAL2", Value::Float(h)),
    }
    if let Some(h) = hi {
        let ordered = if drgare { lo <= h } else { lo < h };
        if !ordered {
            return Band::Bad(format!(
                "DRVAL1 >= DRVAL2 ({} >= {})",
                py_float_repr(lo),
                py_float_repr(h)
            ));
        }
    }
    if !(DEPTH_MIN <= lo && hi.is_none_or(|h| h <= DEPTH_MAX)) {
        return Band::Bad(format!(
            "outside the plausible range {DEPTH_MIN:.0}..{DEPTH_MAX:.0} m ({}, {})",
            py_float_repr(lo),
            repr_opt(hi)
        ));
    }
    let tail = |what: &str| {
        format!(
            "{what} -> DRVAL1={} DRVAL2={}",
            py_float_repr(lo),
            repr_opt(hi)
        )
    };
    Band::Ok(match (synth, kept) {
        (Some(s), _) => Some(("depth-band-synthesized", tail(s))),
        (None, Some(k)) => Some(("depth-band-as-source", tail(k))),
        (None, None) => None,
    })
}

/// The depth check of one cell's features -> the features that survive; the events go to `rep`.
fn validate_depths(features: Vec<PFeature>, rows: &[Row], rep: &mut Log) -> Vec<PFeature> {
    let mut out = Vec::with_capacity(features.len());
    for mut f in features {
        if !WATER_CLASSES.contains(&f.cls.as_str()) {
            out.push(f);
            continue;
        }
        let band = check_band(&f.cls, &mut f.attrs);
        match band {
            Band::Bad(detail) => rep.drop(f.row, "invalid-depth", &detail),
            Band::Ok(warn) => {
                if let Some((kind, text)) = warn {
                    let idx = rows[f.row].index;
                    rep.warn(kind, format!("{} #{idx}: {text}", f.cls));
                }
                out.push(f);
            }
        }
    }
    out
}

fn bbox(parts: &[Vec<Pt>]) -> (i64, i64, i64, i64) {
    let mut b = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
    for &(x, y) in parts.iter().flatten() {
        b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
    }
    b
}

/// A ring as the reference's polygon constructor takes it: closed by repeating the first point
/// when open, and a three-point ring padded the same way; fewer than four points is an error.
fn ring(part: &[Pt]) -> Option<Vec<(f64, f64)>> {
    let mut r: Vec<(f64, f64)> = part.iter().map(|&(x, y)| (x as f64, y as f64)).collect();
    if r.is_empty() {
        return Some(r);
    }
    if r.len() == 3 || r[0] != r[r.len() - 1] {
        r.push(r[0]);
    }
    (r.len() >= 4).then_some(r)
}

/// The polygon of an area feature (parts[0] = shell, the rest holes), repaired when invalid; a
/// repaired ring may be a MultiPolygon.  None when no polygon remains.
fn poly<'g>(g: &'g Geos, parts: &[Vec<Pt>]) -> Option<Geom<'g>> {
    let shell = parts.first()?;
    if shell.is_empty() {
        return None;
    }
    // a hole of one or two points has no area
    let holes = parts[1..].iter().filter(|p| p.len() >= 3);
    let rings: Option<Vec<_>> = std::iter::once(shell)
        .chain(holes)
        .map(|p| ring(p))
        .collect();
    let mut p = g.polygon(&rings?).ok()?;
    if p.is_empty().ok()? {
        return None;
    }
    if !p.is_valid().ok()? {
        p = p.make_valid().ok()?;
        if p.type_id() == geos::COLLECTION {
            let members = p.members().ok()?;
            let polys: Vec<&Geom> = members
                .iter()
                .filter(|m| matches!(m.type_id(), geos::POLYGON | geos::MULTIPOLYGON))
                .collect();
            p = g.union_all(&polys).ok()?;
        }
    }
    let t = p.type_id();
    if (t != geos::POLYGON && t != geos::MULTIPOLYGON) || p.is_empty().ok()? {
        return None;
    }
    Some(p)
}

/// The outline encloses no area at all: twice the signed area of the shell is zero.
fn no_extent(parts: &[Vec<Pt>]) -> bool {
    let shell = parts.first().map_or(&[][..], |p| p);
    let next = shell.iter().cycle().skip(1);
    let cross =
        |((ax, ay), (bx, by)): (&Pt, &Pt)| *ax as i128 * *by as i128 - *bx as i128 * *ay as i128;
    shell.iter().zip(next).map(cross).sum::<i128>() == 0
}

/// Python's round() then int(): half to even.
fn grid(v: f64) -> i64 {
    v.round_ties_even() as i64
}

/// The rings of a polygon, oriented (shell counter-clockwise), on the integer grid.
fn rings_of(p: &Geom<'_>) -> Result<Vec<Vec<Pt>>, GeosError> {
    Ok(p.oriented_rings()?
        .into_iter()
        .map(|r| r.into_iter().map(|(x, y)| (grid(x), grid(y))).collect())
        .collect())
}

fn list_repr(v: &[usize]) -> String {
    let items: Vec<String> = v.iter().map(usize::to_string).collect();
    format!("[{}]", items.join(", "))
}

/// The outcome of the land test of one water area.
enum Cut {
    /// no real overlap: left as stored
    Untouched,
    Dropped(&'static str, String),
    /// the remainder: one polygon (rings), or several pieces
    Pieces(Vec<Vec<Vec<Pt>>>, String),
}

/// The land polygons of `cut_land`, built once per feature (a land area overlaps many
/// waters), and their unions, built once per land set (in the order given: the same union).
#[derive(Default)]
struct LandCache<'g> {
    polys: HashMap<usize, Option<Geom<'g>>>,
    unions: HashMap<Vec<usize>, Result<Option<Geom<'g>>, String>>,
}

fn cut_land<'g>(
    g: &'g Geos,
    features: &[PFeature],
    w: usize,
    lands: &[usize],
    cache: &mut LandCache<'g>,
) -> Result<Cut, PrepareError> {
    let f = &features[w];
    let wp = poly(g, &f.parts);
    if wp.is_none() && no_extent(&f.parts) {
        return Ok(Cut::Dropped(
            "degenerate-geometry",
            "the outline encloses no area".into(),
        ));
    }
    if !cache.unions.contains_key(lands) {
        for &l in lands {
            cache
                .polys
                .entry(l)
                .or_insert_with(|| poly(g, &features[l].parts));
        }
        let refs: Vec<&Geom> = lands
            .iter()
            .filter_map(|l| cache.polys[l].as_ref())
            .collect();
        // land whose outline encloses no area covers no water; other land that cannot be read
        // could be under the water
        let unread = |l: &&usize| cache.polys[*l].is_none() && !no_extent(&features[**l].parts);
        let u = if let Some(l) = lands.iter().find(unread) {
            Err(format!(
                "land feature {l} is not representable as a polygon"
            ))
        } else if refs.is_empty() {
            Ok(None)
        } else {
            g.union_all(&refs)
                .map(Some)
                .map_err(|e| format!("GEOSException: {e}"))
        };
        cache.unions.insert(lands.to_vec(), u);
    }
    let land = &cache.unions[lands];
    let tested = (|| -> Result<Option<(f64, Geom)>, String> {
        let land = land.as_ref().map_err(Clone::clone)?;
        let Some(wp) = wp.as_ref() else {
            return Err("geometry not representable as a polygon".into());
        };
        let Some(land) = land else {
            return Ok(None);
        };
        let geos_err = |e: GeosError| format!("GEOSException: {e}");
        let inter = wp.intersection(land).map_err(geos_err)?;
        let a = inter.area().map_err(geos_err)?;
        if a <= 0.0 {
            return Ok(None);
        }
        Ok(Some((a, wp.difference(land).map_err(geos_err)?)))
    })();
    let (area, diff) = match tested {
        Ok(None) => return Ok(Cut::Untouched),
        Ok(Some(t)) => t,
        Err(e) => {
            return Ok(Cut::Dropped(
                "overlap",
                format!(
                    "overlaps land feature(s) {} but the geometry cannot be tested ({e}); \
                 dropped -- never water over land",
                    list_repr(lands)
                ),
            ))
        }
    };
    let detail = format!(
        "water feature #{w} ({}) overlaps land feature(s) {}: common area {area:.0} wu^2",
        f.cls,
        list_repr(lands)
    );
    if diff.is_empty()? {
        return Ok(Cut::Dropped(
            "overlap",
            format!("{detail}; fully covered by land, dropped -- never water over land"),
        ));
    }
    let t = diff.type_id();
    if t == geos::POLYGON {
        return Ok(Cut::Pieces(
            vec![rings_of(&diff)?],
            format!("{detail}; hole punched into the water area (as the real cells do)"),
        ));
    }
    let mut pieces = Vec::new();
    if t >= 4 {
        for m in diff.members()? {
            if m.type_id() == geos::POLYGON && m.area()? >= 1.0 {
                pieces.push(rings_of(&m)?);
            }
        }
    }
    if pieces.is_empty() {
        return Ok(Cut::Dropped(
            "overlap",
            format!(
                "{detail}; the remainder is {} without a polygon piece -- dropped \
             (never water over land)",
                geos::type_name(t)
            ),
        ));
    }
    let n = pieces.len();
    Ok(Cut::Pieces(
        pieces,
        format!(
            "{detail}; land splits it: written as {n} pieces with holes punched \
             (as the real cells do)"
        ),
    ))
}

/// Water over land and the overlap census of one cell's features; then the nested water cut
/// when `nested`.  Returns the surviving features.
pub fn resolve_overlaps(
    mut features: Vec<PFeature>,
    rep: &mut Log,
    nested: bool,
) -> Result<Vec<PFeature>, PrepareError> {
    let boxes: Vec<(usize, (i64, i64, i64, i64))> = features
        .iter()
        .enumerate()
        .filter(|(_, f)| f.prim == Prim::Area && !f.cls.starts_with("M_"))
        .map(|(i, f)| (i, bbox(&f.parts)))
        .collect();
    let is_wl = |c: &str| c == LAND_CLASS || WATER_CLASSES.contains(&c);
    let mut land_by_water: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut others: Vec<(String, usize)> = Vec::new(); // class pair -> count, first seen first
    let mut n_others = 0usize;
    for a in 0..boxes.len() {
        let (ia, ba) = boxes[a];
        let ca = features[ia].cls.as_str();
        for &(ib, bb) in &boxes[a + 1..] {
            let cb = features[ib].cls.as_str();
            if ca == cb {
                continue;
            }
            let ix = ba.2.min(bb.2) - ba.0.max(bb.0);
            let iy = ba.3.min(bb.3) - ba.1.max(bb.1);
            if ix <= 0 || iy <= 0 {
                continue;
            }
            if ((ca == LAND_CLASS) != (cb == LAND_CLASS)) && is_wl(ca) && is_wl(cb) {
                let (w, l) = if WATER_CLASSES.contains(&ca) {
                    (ia, ib)
                } else {
                    (ib, ia)
                };
                match land_by_water.iter_mut().find(|(k, _)| *k == w) {
                    Some((_, ls)) => ls.push(l),
                    None => land_by_water.push((w, vec![l])),
                }
            } else {
                n_others += 1;
                let mut pair = [ca, cb];
                pair.sort_unstable();
                let key = pair.join("/");
                match others.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, n)) => *n += 1,
                    None => others.push((key, 1)),
                }
            }
        }
    }
    let mut drop = vec![false; features.len()];
    let mut extra: Vec<(usize, Vec<Vec<Pt>>)> = Vec::new();
    // one work item per distinct land set (its union is built once), results in water order
    let mut sets: Vec<(&[usize], Vec<usize>)> = Vec::new(); // land set -> positions
    let mut set_of: HashMap<&[usize], usize> = HashMap::new();
    for (k, (_, lands)) in land_by_water.iter().enumerate() {
        let n = sets.len();
        let j = *set_of.entry(lands.as_slice()).or_insert(n);
        if j == n {
            sets.push((lands, Vec::new()));
        }
        sets[j].1.push(k);
    }
    let feats = &features;
    let done = crate::par::map(sets.len(), |items| {
        let g = Geos::new();
        let mut cache = LandCache::default();
        let mut out = Vec::new();
        for j in items {
            let (lands, ks) = &sets[j];
            let cuts: Vec<(usize, Result<Cut, PrepareError>)> = ks
                .iter()
                .map(|&k| {
                    (
                        k,
                        cut_land(&g, feats, land_by_water[k].0, lands, &mut cache),
                    )
                })
                .collect();
            out.push((j, cuts));
        }
        out
    });
    let mut cuts: Vec<Option<Result<Cut, PrepareError>>> =
        (0..land_by_water.len()).map(|_| None).collect();
    for (k, c) in done.into_iter().flatten() {
        cuts[k] = Some(c);
    }
    for ((w, _), cut) in land_by_water.iter().zip(cuts) {
        let w = *w;
        match cut.expect("every water cut")? {
            Cut::Untouched => {}
            Cut::Dropped(reason, detail) => {
                rep.drop(features[w].row, reason, &detail);
                drop[w] = true;
            }
            Cut::Pieces(mut pieces, warn) => {
                let rest = pieces.split_off(1);
                features[w].parts = pieces.pop().expect("one piece at least");
                extra.extend(rest.into_iter().map(|p| (w, p)));
                rep.warn("overlap", warn);
            }
        }
    }
    if n_others > 0 {
        let mut top = others.clone();
        top.sort_by_key(|(_, n)| std::cmp::Reverse(*n)); // stable: ties first seen first
        let top: Vec<String> = top
            .iter()
            .take(5)
            .map(|(k, n)| format!("{k} x{n}"))
            .collect();
        rep.warn(
            "overlap",
            format!(
                "{n_others} overlapping area pairs of other classes left as stored (normal \
                 S-57 overlays; the engine's layer order paints them, depth over the other \
                 areas): {}",
                top.join(", ")
            ),
        );
    }
    let mut out = Vec::with_capacity(features.len() + extra.len());
    for (i, f) in features.into_iter().enumerate() {
        if drop[i] {
            continue;
        }
        let pieces: Vec<PFeature> = extra
            .iter()
            .filter(|(k, _)| *k == i)
            .map(|(_, p)| PFeature {
                parts: p.clone(),
                ..f.clone()
            })
            .collect();
        out.push(f);
        out.extend(pieces);
    }
    if nested {
        out = cut_nested_water(out, rep)?;
    }
    Ok(out)
}

/// A usable water polygon: (feature index, polygon as WKB, area, envelope).
type Usable = (usize, Vec<u8>, f64, (f64, f64, f64, f64));

/// The nested water cut of the outer area `polys[a]`: None when it has no inner area, else
/// the number of inner areas and the pieces left (or the warning of a failed cut).
type NestedCut = Option<(usize, Result<Vec<Vec<Vec<Pt>>>, String>)>;

fn nested_cut<'g>(
    g: &'g Geos,
    geoms: &mut HashMap<usize, Geom<'g>>,
    polys: &[Usable],
    a: usize,
    cls: &str,
) -> Result<NestedCut, PrepareError> {
    let (i, _, area_a, ea) = &polys[a];
    let mut get = |k: usize| -> Result<(), GeosError> {
        if let std::collections::hash_map::Entry::Vacant(e) = geoms.entry(k) {
            e.insert(g.from_wkb(&polys[k].1)?);
        }
        Ok(())
    };
    let mut cand = Vec::new();
    for (b, (_, _, area_b, eb)) in polys.iter().enumerate() {
        if b != a && env_meets(*ea, *eb) && *area_b < *area_a {
            cand.push(b);
        }
    }
    if cand.is_empty() {
        return Ok(None);
    }
    get(a)?;
    for &b in &cand {
        get(b)?;
    }
    let pa = &geoms[&a];
    let ppa = pa.prepare()?;
    let mut inners = Vec::new();
    for b in cand {
        let pb = &geoms[&b];
        if !ppa.intersects(pb)? {
            continue;
        }
        if ppa.contains(pb)? {
            inners.push(b);
            continue;
        }
        let area_b = polys[b].2;
        let x = pa.intersection(pb)?.area()?;
        if x <= NESTED_NOISE_WU2 || x < NESTED_NOISE_FRAC * area_b {
            continue;
        }
        if x >= NESTED_INSIDE_FRAC * area_b {
            inners.push(b);
        }
    }
    if inners.is_empty() {
        return Ok(None);
    }
    let refs: Vec<&Geom> = inners.iter().map(|b| &geoms[b]).collect();
    let diff = match g.union_all(&refs).and_then(|u| pa.difference(&u)) {
        Ok(d) => d,
        Err(e) => {
            return Ok(Some((
                inners.len(),
                Err(format!(
                    "nested Group 1 cut of {cls} #{i} failed (GEOSException: {e}); left as stored"
                )),
            )))
        }
    };
    let members = if diff.type_id() >= 4 {
        diff.members()?
    } else {
        vec![diff]
    };
    let mut pieces = Vec::new();
    for m in &members {
        if m.type_id() == geos::POLYGON && m.area()? >= 1.0 {
            pieces.push(rings_of(m)?);
        }
    }
    Ok(Some((inners.len(), Ok(pieces))))
}

fn env_meets(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> bool {
    a.0 <= b.2 && b.0 <= a.2 && a.1 <= b.3 && b.1 <= a.3
}

/// A water area (DEPARE / DRGARE / UNSARE) wholly inside another one is cut out of the outer
/// one; partial overlaps stay as stored.  Returns the features (an outer area split into
/// pieces is several features of its report row; one wholly covered by its inner areas is not
/// written, which the warning says).
pub fn cut_nested_water(
    features: Vec<PFeature>,
    rep: &mut Log,
) -> Result<Vec<PFeature>, PrepareError> {
    let idx: Vec<usize> = features
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            f.prim == Prim::Area
                && NESTED_WATER_CLASSES.contains(&f.cls.as_str())
                && !f.parts.is_empty()
        })
        .map(|(i, _)| i)
        .collect();
    if idx.len() < 2 {
        return Ok(features);
    }
    // (feature index, polygon, area, envelope) of the usable ones, in index order; built in
    // parallel and handed between the threads' GEOS contexts as WKB
    let built = crate::par::map(idx.len(), |items| {
        let g = Geos::new();
        items
            .map(|k| {
                let i = idx[k];
                let got = (|| -> Result<Option<Usable>, GeosError> {
                    let Some(p) = poly(&g, &features[i].parts) else {
                        return Ok(None);
                    };
                    let a = p.area()?;
                    if a <= 0.0 {
                        return Ok(None);
                    }
                    Ok(Some((i, p.to_wkb()?, a, p.envelope()?)))
                })();
                (k, got)
            })
            .collect()
    });
    let mut polys: Vec<Usable> = Vec::new();
    for b in built {
        if let Some(u) = b? {
            polys.push(u);
        }
    }
    if polys.len() < 2 {
        return Ok(features);
    }
    // per outer area: its inner areas, then the cut (pieces, or the warning of a failed cut)
    let found = crate::par::map(polys.len(), |items| {
        let g = Geos::new();
        let mut geoms: HashMap<usize, Geom> = HashMap::new();
        let mut out = Vec::new();
        for a in items {
            let r = nested_cut(&g, &mut geoms, &polys, a, features[polys[a].0].cls.as_str());
            out.push((a, r));
        }
        out
    });
    let mut replace: HashMap<usize, Vec<Vec<Vec<Pt>>>> = HashMap::new();
    let mut n_replaced = 0usize;
    let mut cut = 0usize;
    let mut any_inner = false;
    for (a, r) in found.into_iter().enumerate() {
        let r = r?;
        any_inner |= r.is_some();
        match r {
            None => {}
            Some((_, Err(w))) => rep.warn("overlap", w),
            Some((n_inner, Ok(pieces))) => {
                replace.insert(polys[a].0, pieces);
                n_replaced += 1;
                cut += n_inner;
            }
        }
    }
    if !any_inner {
        return Ok(features);
    }
    let mut out = Vec::with_capacity(features.len());
    let mut dropped = 0usize;
    for (i, mut f) in features.into_iter().enumerate() {
        let Some(rings) = replace.remove(&i) else {
            out.push(f);
            continue;
        };
        let mut it = rings.into_iter();
        let Some(first) = it.next() else {
            dropped += 1;
            continue;
        };
        f.parts = first;
        let rest: Vec<PFeature> = it
            .map(|p| PFeature {
                parts: p,
                ..f.clone()
            })
            .collect();
        out.push(f);
        out.extend(rest);
    }
    let tail = if dropped > 0 {
        format!("; {dropped} outer area(s) wholly covered by their inner areas, not written")
    } else {
        String::new()
    };
    rep.warn(
        "overlap",
        format!(
            "{cut} nested Group 1 water area(s) cut out of {n_replaced} outer area(s) (S-57 \
             non-overlapping Group 1 coverage, App. B.1 Annex A 5.4){tail}"
        ),
    );
    Ok(out)
}

/// The prep stage of all cells: depth check, then overlaps and the nested water cut, then the
/// direction arrows of the traffic lanes.
pub fn prep_stage(
    cells: Vec<PCell>,
    rep: &mut Report,
    nested: bool,
) -> Result<Vec<PCell>, PrepareError> {
    // the cells in parallel, their report events applied in cell order
    let rows = &rep.rows;
    let done = crate::par::map_owned(cells, |items| {
        let g = Geos::new();
        items
            .map(|(k, c)| {
                let mut log = Log::default();
                let feats = validate_depths(c.features, rows, &mut log);
                let name = c.name;
                let r = resolve_overlaps(feats, &mut log, nested).and_then(|feats| {
                    let derived = crate::arrows::lane_arrows(&g, &feats, &name)?;
                    Ok(PCell {
                        name,
                        features: feats,
                        derived,
                    })
                });
                (k, (r, log))
            })
            .collect()
    });
    let mut out = Vec::with_capacity(done.len());
    for (r, log) in done {
        log.apply(rep);
        out.push(r?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feat(cls: &str, attrs: Vec<(&str, Value)>) -> PFeature {
        PFeature {
            cls: cls.into(),
            prim: Prim::Area,
            parts: vec![vec![(0, 0), (10, 0), (10, 10), (0, 0)]],
            attrs: attrs.into_iter().map(|(k, v)| (k.into(), v)).collect(),
            row: 0,
        }
    }

    fn run(f: PFeature) -> (Vec<PFeature>, Report) {
        let mut rep = Report::default();
        rep.row(7, &f.cls, "c");
        let mut log = Log::default();
        let out = validate_depths(vec![f], &rep.rows, &mut log);
        log.apply(&mut rep);
        (out, rep)
    }

    #[test]
    fn depare_single_bound_is_synthesized() {
        let (out, rep) = run(feat("DEPARE", vec![("DRVAL1", Value::Float(5.0))]));
        assert_eq!(out[0].attrs[1], ("DRVAL2".into(), Value::Float(5.1)));
        assert_eq!(
            rep.warnings[0].detail,
            "DEPARE #7: DRVAL2 := DRVAL1 + 0.1 -> DRVAL1=5.0 DRVAL2=5.1"
        );
    }

    #[test]
    fn drgare_keeps_its_bounds_and_bad_bands_drop() {
        let (out, rep) = run(feat("DRGARE", vec![("DRVAL1", Value::Int(3))]));
        assert_eq!(out[0].attrs, vec![("DRVAL1".into(), Value::Float(3.0))]);
        assert_eq!(rep.warnings[0].kind, "depth-band-as-source");
        let (out, rep) = run(feat(
            "DEPARE",
            vec![("DRVAL1", Value::Float(9.0)), ("DRVAL2", Value::Float(2.0))],
        ));
        assert!(out.is_empty());
        assert_eq!(rep.rows[0].detail, "DRVAL1 >= DRVAL2 (9.0 >= 2.0)");
        let (_, rep) = run(feat(
            "DEPARE",
            vec![
                ("DRVAL1", Value::Str("x".into())),
                ("DRVAL2", Value::Int(2)),
            ],
        ));
        assert_eq!(rep.rows[0].detail, "not numeric ('x', 2)");
        let (_, rep) = run(feat("DEPARE", vec![("DRVAL1", Value::Float(-30.0))]));
        assert_eq!(
            rep.rows[0].detail,
            "outside the plausible range -20..12000 m (-30.0, -29.9)"
        );
    }

    #[test]
    fn python_number_text() {
        assert_eq!(format!("{:.0}", 2.5), "2");
        assert_eq!(format!("{:.0}", 3.5), "4");
        assert_eq!(grid(2.5), 2);
        assert_eq!(grid(-0.5), 0);
        assert_eq!(list_repr(&[3, 7]), "[3, 7]");
        // the ring rules of the reference's polygon constructor
        assert_eq!(ring(&[(0, 0), (1, 0)]), None);
        assert_eq!(ring(&[(0, 0), (1, 0), (0, 0)]).map(|r| r.len()), Some(4));
        assert_eq!(ring(&[(0, 0), (1, 0), (1, 1)]).map(|r| r.len()), Some(4));
        assert_eq!(
            ring(&[(0, 0), (1, 0), (1, 1), (0, 0)]).map(|r| r.len()),
            Some(4)
        );
    }

    #[test]
    fn a_repaired_area_stays_and_never_covers_land() {
        // crosses itself at (100, 60) and has a spike: the repair is a collection of a
        // multipolygon and a line; land lies in its right half
        let shell = [
            (0, 0),
            (200, 120),
            (200, 0),
            (0, 120),
            (0, 200),
            (0, 120),
            (0, 0),
        ];
        let mut water = feat("DEPARE", vec![]);
        water.parts = vec![shell.to_vec(), vec![(10, 60), (11, 60)]];
        let mut land = feat("LNDARE", vec![]);
        land.parts = vec![vec![(150, 40), (190, 40), (190, 80), (150, 80), (150, 40)]];
        let g = Geos::new();
        let whole = poly(&g, &water.parts).unwrap().area().unwrap();
        assert_eq!(whole, 12000.0);
        let mut log = Log::default();
        let out = resolve_overlaps(vec![water, land.clone()], &mut log, true).unwrap();
        let l = poly(&g, &land.parts).unwrap();
        let mut sum = 0.0;
        for f in out.iter().filter(|f| f.cls == "DEPARE") {
            let p = poly(&g, &f.parts).unwrap();
            assert_eq!(p.intersection(&l).unwrap().area().unwrap(), 0.0);
            sum += p.area().unwrap();
        }
        let common = 1600.0;
        assert!((whole - common - sum).abs() < 30.0, "{sum} of {whole}");
        // an outline without any area is dropped, not taken for water over land
        let mut line = feat("DEPARE", vec![]);
        line.parts = vec![vec![(140, 30), (195, 90), (140, 30)]];
        let (mut rep, mut log) = (Report::default(), Log::default());
        rep.row(0, "DEPARE", "c");
        let out = resolve_overlaps(vec![line, land], &mut log, true).unwrap();
        log.apply(&mut rep);
        assert_eq!(
            (out.len(), rep.rows[0].reason),
            (1, Some("degenerate-geometry"))
        );
    }

    #[test]
    fn land_is_cut_out_of_water() {
        let mut rep = Report::default();
        rep.row(0, "DEPARE", "c");
        rep.row(1, "LNDARE", "c");
        let mut water = feat("DEPARE", vec![]);
        water.parts = vec![vec![(0, 0), (100, 0), (100, 100), (0, 100), (0, 0)]];
        let mut land = feat("LNDARE", vec![]);
        land.parts = vec![vec![(40, -10), (60, -10), (60, 110), (40, 110), (40, -10)]];
        land.row = 1;
        let mut log = Log::default();
        let out = resolve_overlaps(vec![water, land], &mut log, true).unwrap();
        log.apply(&mut rep);
        assert_eq!(out.len(), 3, "water split into two pieces + the land");
        assert_eq!(out[0].cls, "DEPARE");
        assert_eq!(out[1].cls, "DEPARE");
        assert!(rep.warnings[0].detail.contains("written as 2 pieces"));
        assert!(rep.warnings[0]
            .detail
            .contains("overlaps land feature(s) [1]: common area 2000 wu^2"));
    }
}
