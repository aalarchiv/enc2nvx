// SPDX-License-Identifier: AGPL-3.0-or-later
//! OpenCPN SENC cells (version 200 / 201) as input.  A cell gives the same feature model as an S-57 cell
//! (src/feature.rs): one layer per class in the order the classes first appear, attributes
//! typed as the S-57 attribute catalogue types them.

use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;
use std::path::Path;
use std::sync::OnceLock;

use crate::feature::{Age, Cell, Feature, Prim, Record, Source, Value};
use crate::s57::{real, stem, world_parts, InputError};

const CLASSES: &str = include_str!("../data/s57_classes.tsv");
const ATTRIBUTES: &str = include_str!("../data/s57_attributes.tsv");

/// The attribute code the writer uses to repeat the primitive (not an S-57 attribute).
const PRIM_ECHO: u16 = 50000;
const R: f64 = 6378137.0;
const K0: f64 = 0.9996;
const D2R: f64 = PI / 180.0;

struct Catalogue {
    classes: HashMap<u16, String>,
    /// code -> (acronym, attribute type letter)
    attrs: HashMap<u16, (String, char)>,
}

fn catalogue() -> &'static Catalogue {
    static C: OnceLock<Catalogue> = OnceLock::new();
    C.get_or_init(|| {
        fn rows(t: &str) -> impl Iterator<Item = Vec<&str>> {
            t.lines()
                .filter(|l| !l.starts_with('#') && !l.is_empty())
                .skip(1)
                .map(|l| l.split('\t').collect())
        }
        let code = |s: &str| s.parse::<u16>().expect("catalogue: code");
        Catalogue {
            classes: rows(CLASSES)
                .map(|r| (code(r[0]), r[1].to_string()))
                .collect(),
            attrs: rows(ATTRIBUTES)
                .map(|r| {
                    let ty = r[1].chars().next().expect("catalogue: type");
                    (code(r[0]), (r[2].to_string(), ty))
                })
                .collect(),
        }
    })
}

fn err(at: usize, msg: String) -> InputError {
    InputError(format!("@{at} {msg}"))
}

/// A little-endian reader over one record's payload.
struct Rd<'a> {
    p: &'a [u8],
    at: usize,
    rtype: u16,
}

impl Rd<'_> {
    fn bytes(&self, off: usize, n: usize) -> Result<&[u8], InputError> {
        self.p
            .get(off..off + n)
            .ok_or_else(|| err(self.at, format!("record {}: payload too short", self.rtype)))
    }
    fn u8(&self, off: usize) -> Result<u8, InputError> {
        Ok(self.bytes(off, 1)?[0])
    }
    fn u16(&self, off: usize) -> Result<u16, InputError> {
        let b = self.bytes(off, 2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&self, off: usize) -> Result<u32, InputError> {
        let b = self.bytes(off, 4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn f32(&self, off: usize) -> Result<f32, InputError> {
        Ok(f32::from_bits(self.u32(off)?))
    }
    fn f64(&self, off: usize) -> Result<f64, InputError> {
        let b = self.bytes(off, 8)?;
        Ok(f64::from_le_bytes(b.try_into().expect("8 bytes")))
    }
    /// The whole payload must be `n` bytes.
    fn exact(&self, n: usize) -> Result<(), InputError> {
        if self.p.len() != n {
            return Err(err(
                self.at,
                format!(
                    "record {}: {} bytes, {n} expected",
                    self.rtype,
                    self.p.len()
                ),
            ));
        }
        Ok(())
    }
    fn bbox(&self) -> Result<[f64; 4], InputError> {
        Ok([self.f64(0)?, self.f64(8)?, self.f64(16)?, self.f64(24)?])
    }
}

fn zstring(b: &[u8], at: usize, rtype: u16) -> Result<String, InputError> {
    match b.split_last() {
        Some((0, s)) => String::from_utf8(s.to_vec())
            .map_err(|e| err(at, format!("record {rtype}: invalid UTF-8 ({e})"))),
        _ => Err(err(
            at,
            format!("record {rtype}: string not NUL-terminated"),
        )),
    }
}

/// An attribute value as stored.
enum Raw {
    Int(i32),
    Real(f64),
    Text(String),
}

/// One edge reference: start node, signed edge (< 0 = backwards, 0 = straight), end node.
type Ref = (u32, i64, u32);

enum Geo {
    Point(f64, f64),
    Line([f64; 4], Vec<Ref>),
    Area([f64; 4], Vec<Ref>, Vec<u32>),
    Multi(Vec<(f32, f32, f32)>),
}

/// A line / area record as projection evidence: (is a line, stored SNWE bbox, metre vertices).
type Evidence = (bool, [f64; 4], Vec<(f64, f64)>);
/// The parts of one line / area record in metres.
type MetreParts = Vec<Vec<(f32, f32)>>;
/// A feature's geometry: primitive, lon/lat parts, depths of a multipoint.
type Geom = (Prim, Vec<Vec<(f64, f64)>>, Option<Vec<Value>>);

struct RawFeature {
    objl: u16,
    prim: u8,
    attrs: Vec<(u16, Raw)>,
    /// (record type, geometry, file offset)
    geo: Vec<(u16, Geo, usize)>,
    at: usize,
}

fn refs(
    rd: &Rd,
    off: usize,
    n: usize,
    version: u16,
    stride: &mut Option<usize>,
) -> Result<Vec<Ref>, InputError> {
    let (at, rtype) = (rd.at, rd.rtype);
    let left = rd.p.len().saturating_sub(off);
    if n == 0 {
        return Err(err(at, format!("record {rtype}: no edge references")));
    }
    let s = if left == 12 * n {
        3
    } else if left == 16 * n {
        4
    } else {
        return Err(err(
            at,
            format!(
                "record {rtype}: {left} bytes for {n} edge references -- stride neither 3 nor 4"
            ),
        ));
    };
    if s == 4 && version != 201 {
        return Err(err(
            at,
            format!("record {rtype}: stride-4 edge references in a SENC v{version}"),
        ));
    }
    match *stride {
        None => *stride = Some(s),
        Some(f) if f != s => {
            return Err(err(
                at,
                format!("record {rtype}: stride {s} in a file of stride {f}"),
            ))
        }
        _ => {}
    }
    let mut out = Vec::with_capacity(n);
    for k in 0..n {
        let q = off + 4 * s * k;
        let n0 = rd.u32(q)?;
        let n1 = rd.u32(q + 8)?;
        let e = if s == 3 {
            i64::from(rd.u32(q + 4)? as i32)
        } else {
            let e = rd.u32(q + 4)?;
            let d = rd.u32(q + 12)?;
            if e & 0x8000_0000 != 0 {
                return Err(err(at, "stride-4 edge reference is negative".into()));
            }
            match d {
                0 => i64::from(e),
                1 => -i64::from(e),
                _ => return Err(err(at, format!("stride-4 direction flag {d}"))),
            }
        };
        out.push((n0, e, n1));
    }
    Ok(out)
}

/// The parts of a line / area record as index ranges into its references: areas close every
/// ring on its start node, lines split where the nodes do not continue.
fn partition(refs: &[Ref], area: bool, at: usize) -> Result<Vec<(usize, usize)>, InputError> {
    let mut parts = Vec::new();
    if area {
        let mut start: Option<(u32, usize)> = None;
        let mut prev_end = 0u32;
        for (i, &(n0, _, n1)) in refs.iter().enumerate() {
            match start {
                None => start = Some((n0, i)),
                Some(_) if n0 != prev_end => {
                    return Err(err(
                        at,
                        format!("area ring discontinuous: node {n0} after node {prev_end}"),
                    ))
                }
                _ => {}
            }
            let (s0, b) = start.expect("set above");
            if n1 == s0 {
                parts.push((b, i + 1));
                start = None;
            }
            prev_end = n1;
        }
        if let Some((s0, _)) = start {
            return Err(err(at, format!("area ring from node {s0} does not close")));
        }
    } else {
        let mut b = 0;
        for i in 1..refs.len() {
            if refs[i].0 != refs[i - 1].2 {
                parts.push((b, i));
                b = i;
            }
        }
        parts.push((b, refs.len()));
    }
    Ok(parts)
}

fn f32r(v: f64) -> f64 {
    v as f32 as f64
}

/// One f32 ulp of |v| (upwards).
fn ulp_f32(v: f64) -> f64 {
    let a = (v.abs() as f32) as f64;
    if a == 0.0 {
        return f32::from_bits(1) as f64;
    }
    let bits = (a as f32).to_bits();
    f32::from_bits(bits + 1) as f64 - a
}

/// The projection conventions, in the order they are reported: (label, radius, f32 centre).
const CONVENTIONS: [(&str, f64, bool); 4] = [
    ("sphere/dbl", R, false),
    ("sphere/f32", R, true),
    ("k0/dbl", R * K0, false),
    ("k0/f32", R * K0, true),
];

/// A Mercator about the centre of the extent record.
struct Frame {
    lon0: f64,
    z: f64,
    y0: f64,
}

impl Frame {
    fn new(ext: &[f64; 8], radius: f64, f32_centre: bool) -> Frame {
        let (n, s, e, w) = (ext[2], ext[0], ext[5], ext[3]);
        let (lat0, lon0) = if f32_centre {
            (f32r(f32r(n) + f32r(s)) / 2.0, f32r(f32r(e) + f32r(w)) / 2.0)
        } else {
            ((n + s) / 2.0, (e + w) / 2.0)
        };
        let s0 = (lat0 * D2R).sin();
        let y0 = 0.5 * ((1.0 + s0) / (1.0 - s0)).ln() * radius;
        Frame {
            lon0,
            z: radius,
            y0,
        }
    }

    /// Metres (x, y) -> (lon, lat).
    fn back(&self, x: f64, y: f64) -> (f64, f64) {
        let lat = (2.0 * ((self.y0 + y) / self.z).exp().atan() - PI / 2.0) / D2R;
        let mut lon = self.lon0 + x / (D2R * self.z);
        if lon > 180.0 {
            lon -= 360.0;
        } else if lon < -180.0 {
            lon += 360.0;
        }
        (lon, lat)
    }
}

/// The convention whose back-projection of every line / area record lies inside the record's
/// stored bounding box within one f32 ulp.
fn measure(name: &str, ext: &[f64; 8], evidence: &[Evidence]) -> Result<Frame, InputError> {
    let mut frames: Vec<Frame> = CONVENTIONS
        .iter()
        .map(|&(_, r, fc)| Frame::new(ext, r, fc))
        .collect();
    let mut contained = [0usize; 4];
    let mut worst = [0.0f64; 4];
    let mut discriminating = 0usize;
    for (is_line, bb, verts) in evidence {
        let m = verts
            .iter()
            .map(|&(x, y)| x.abs().max(y.abs()))
            .fold(f64::NEG_INFINITY, f64::max);
        let tol_m = ulp_f32(m);
        let latc = (bb[0] + bb[1]) / 2.0;
        let tl = tol_m / (R * D2R);
        let tn = tol_m / (R * D2R * (latc * D2R).cos().max(1e-6));
        let mut tol = [tl, tl, tn, tn];
        if *is_line {
            for (t, side) in tol.iter_mut().zip(bb) {
                *t += ulp_f32(*side) / 2.0;
            }
        }
        let bbs: Vec<[f64; 4]> = frames
            .iter()
            .map(|f| {
                let mut b = [
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                ];
                for &(x, y) in verts {
                    let (lon, lat) = f.back(x, y);
                    b[0] = b[0].min(lat);
                    b[1] = b[1].max(lat);
                    b[2] = b[2].min(lon);
                    b[3] = b[3].max(lon);
                }
                b
            })
            .collect();
        if (0..4).any(|i| (bbs[0][i] - bbs[2][i]).abs() > 2.0 * tol[i]) {
            discriminating += 1;
        }
        for (k, v) in bbs.iter().enumerate() {
            let outs = [bb[0] - v[0], v[1] - bb[1], bb[2] - v[2], v[3] - bb[3]];
            let r = (0..4)
                .map(|i| outs[i].max(0.0) / tol[i])
                .fold(f64::NEG_INFINITY, f64::max);
            worst[k] = worst[k].max(r);
            if r <= 1.0 {
                contained[k] += 1;
            }
        }
    }
    let nev = evidence.len();
    let summary = format!(
        "{nev} records, {discriminating} discriminating; {}",
        (0..4)
            .map(|k| format!(
                "{} {}/{nev} (worst {:.3})",
                CONVENTIONS[k].0, contained[k], worst[k]
            ))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let refuse = |why: &str| InputError(format!("{name}: {why} ({summary})"));
    if nev == 0 {
        return Err(refuse("projection undecidable -- no line / area record"));
    }
    if discriminating == 0 {
        return Err(refuse(
            "projection undecidable -- no record discriminates sphere from k0",
        ));
    }
    let fits: Vec<bool> = contained.iter().map(|&c| c == nev).collect();
    let sphere = fits[0] || fits[1];
    let k0 = fits[2] || fits[3];
    if sphere && k0 {
        return Err(refuse("projection undecidable -- sphere and k0 both fit"));
    }
    if !sphere && !k0 {
        return Err(refuse("projection fits neither sphere nor k0"));
    }
    let (dbl, f32c) = if sphere { (0, 1) } else { (2, 3) };
    let k = if fits[dbl] { dbl } else { f32c };
    Ok(frames.swap_remove(k))
}

/// A stored value typed as the attribute catalogue types the attribute: E / I integer, F
/// float (an integral one as an integer, as for S-57 cells), L list of strings (stored as a comma string), anything else a string.  A number
/// that does not parse stays the stored string; an empty one is no value (None).
fn typed(ty: char, v: &Raw, at: usize) -> Result<Option<Value>, InputError> {
    let repr = crate::pyfmt::float_repr;
    Ok(match (ty, v) {
        ('L', Raw::Text(s)) => {
            let l: Vec<Value> = s
                .split(',')
                .filter(|x| !x.is_empty())
                .map(|x| Value::Str(x.to_string()))
                .collect();
            (!l.is_empty()).then_some(Value::List(l))
        }
        ('L', Raw::Int(i)) => Some(Value::List(vec![Value::Str(i.to_string())])),
        ('L', Raw::Real(f)) => Some(Value::List(vec![Value::Str(repr(*f))])),
        ('E' | 'I', Raw::Text(s)) => {
            let t = s.trim();
            match t.parse::<i128>() {
                Ok(i) => Some(Value::Int(i)),
                Err(_) if t.is_empty() => None,
                Err(_) => Some(Value::Str(s.clone())),
            }
        }
        ('E' | 'I', Raw::Int(i)) => Some(Value::Int((*i).into())),
        ('E' | 'I', Raw::Real(f)) => {
            if !f.is_finite() {
                return Err(err(at, format!("integer attribute with the value {f}")));
            }
            Some(Value::Int(f.trunc() as i128))
        }
        ('F', Raw::Text(s)) => {
            let t = s.trim();
            match t.parse::<f64>() {
                Ok(f) => Some(real(f)),
                Err(_) if t.is_empty() => None,
                Err(_) => Some(Value::Str(s.clone())),
            }
        }
        ('F', Raw::Int(i)) => Some(real(f64::from(*i))),
        ('F', Raw::Real(f)) => Some(real(*f)),
        (_, Raw::Text(s)) => Some(Value::Str(s.clone())),
        (_, Raw::Int(i)) => Some(Value::Str(i.to_string())),
        (_, Raw::Real(f)) => Some(Value::Str(repr(*f))),
    })
}

/// The most points the lines and areas of a file of `len` bytes may have together.  Edges are
/// stored once and used by several features; real cells give up to 0.06 points per byte.
/// Without a limit a small damaged file that uses one long edge again and again fills the memory.
fn max_points(len: usize) -> usize {
    len.max(1 << 20)
}

/// The header records that may occur once.
const HEADER: [u16; 10] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 100];

/// One SENC cell (features in class order, geometry in world units).
pub fn read_cell(path: &Path) -> Result<Cell, InputError> {
    let data = std::fs::read(path).map_err(|e| InputError(e.to_string()))?;
    read_bytes(&data, path)
        .map_err(|e| InputError(format!("it is damaged or no chart cell (SENC {})", e.0)))
}

fn read_bytes(data: &[u8], path: &Path) -> Result<Cell, InputError> {
    let mut version: Option<u16> = None;
    let mut name: Option<String> = None;
    let mut cscl: Option<u32> = None;
    let mut extent: Option<[f64; 8]> = None;
    let mut nodes: HashMap<u32, (f32, f32)> = HashMap::new();
    let mut edges: HashMap<u32, Vec<(f32, f32)>> = HashMap::new();
    let mut raw: Vec<RawFeature> = Vec::new();
    let mut stride: Option<usize> = None;
    // publish date, update date
    let mut days = [Vec::new(), Vec::new()];
    let mut update = 0usize;
    let mut seen = HashSet::new();
    let mut o = 0usize;
    while o < data.len() {
        let left = data.len() - o;
        if left < 8 && data.len() % 8 == 0 && data[o..].iter().all(|&b| b == 0) {
            break; // block-cipher padding at the end
        }
        if left < 6 {
            return Err(err(o, format!("{left} trailing bytes")));
        }
        let t = u16::from_le_bytes([data[o], data[o + 1]]);
        let ln = u32::from_le_bytes([data[o + 2], data[o + 3], data[o + 4], data[o + 5]]) as usize;
        if ln < 6 || ln > left {
            return Err(err(o, format!("record {t}: length {ln} outside the file")));
        }
        let rd = Rd {
            p: &data[o + 6..o + ln],
            at: o,
            rtype: t,
        };
        let p = rd.p;
        if HEADER.contains(&t) && !seen.insert(t) {
            return Err(err(o, format!("record {t} repeated")));
        }
        match t {
            1 => {
                rd.exact(2)?;
                let v = rd.u16(0)?;
                if v != 200 && v != 201 {
                    return Err(InputError(format!("SENC version {v} (200/201 only)")));
                }
                version = Some(v);
            }
            2 => name = Some(zstring(p, o, t)?),
            3 | 5 => days[usize::from(t == 5)] = zstring(p, o, t)?.into_bytes(),
            8 | 9 => {
                zstring(p, o, t)?;
            }
            4 => rd.exact(2)?,
            6 => {
                rd.exact(2)?;
                update = rd.u16(0)?.into();
            }
            7 => {
                rd.exact(4)?;
                cscl = Some(rd.u32(0)?);
            }
            100 => {
                rd.exact(64)?;
                let mut e = [0.0; 8];
                for (k, v) in e.iter_mut().enumerate() {
                    *v = rd.f64(8 * k)?;
                }
                extent = Some(e);
            }
            98 | 99 => {
                let n = rd.u32(0)? as usize;
                if p.len() != 4 + 8 * n {
                    return Err(err(
                        o,
                        format!("record {t}: {} bytes for {n} points", p.len()),
                    ));
                }
            }
            96 => {
                let n = rd.u32(0)?;
                let mut q = 4;
                for _ in 0..n {
                    let eid = rd.u32(q)?;
                    let k = rd.u32(q + 4)? as usize;
                    q += 8;
                    if eid == 0 || eid & 0x8000_0000 != 0 {
                        return Err(err(
                            o + 6 + q,
                            format!("edge id {eid} collides with the reference encoding"),
                        ));
                    }
                    if edges.contains_key(&eid) {
                        return Err(err(o + 6 + q, format!("edge {eid} defined twice")));
                    }
                    // the count is not checked yet: room for no more than the record holds
                    let mut pts = Vec::with_capacity(k.min(p.len() / 8));
                    for j in 0..k {
                        pts.push((rd.f32(q + 8 * j)?, rd.f32(q + 8 * j + 4)?));
                    }
                    edges.insert(eid, pts);
                    q += 8 * k;
                }
                if q != p.len() {
                    return Err(err(o, format!("record 96: {} unread bytes", p.len() - q)));
                }
            }
            97 => {
                let n = rd.u32(0)? as usize;
                if p.len() != 4 + 12 * n {
                    return Err(err(
                        o,
                        format!("record 97: {} bytes for {n} nodes", p.len()),
                    ));
                }
                for k in 0..n {
                    let q = 4 + 12 * k;
                    let nid = rd.u32(q)?;
                    if nodes
                        .insert(nid, (rd.f32(q + 4)?, rd.f32(q + 8)?))
                        .is_some()
                    {
                        return Err(err(o, format!("node {nid} defined twice")));
                    }
                }
            }
            64 => {
                rd.exact(5)?;
                raw.push(RawFeature {
                    objl: rd.u16(0)?,
                    prim: rd.u8(4)?,
                    attrs: Vec::new(),
                    geo: Vec::new(),
                    at: o,
                });
            }
            65 => {
                let Some(f) = raw.last_mut() else {
                    return Err(err(o, "attribute record before any feature".into()));
                };
                let code = rd.u16(0)?;
                let vt = rd.u8(2)?;
                let v = match vt {
                    0 => {
                        rd.exact(7)?;
                        Raw::Int(rd.u32(3)? as i32)
                    }
                    2 => {
                        rd.exact(11)?;
                        Raw::Real(rd.f64(3)?)
                    }
                    4 => Raw::Text(zstring(&p[3..], o, t)?),
                    _ => return Err(err(o, format!("attribute {code}: value type {vt}"))),
                };
                if code == PRIM_ECHO {
                    // the writer's echo of the primitive (some writers repeat it): not kept
                } else if f.attrs.iter().any(|a| a.0 == code) {
                    return Err(err(o, format!("attribute {code} repeated on one feature")));
                } else {
                    f.attrs.push((code, v));
                }
            }
            80..=83 => {
                let v = version.unwrap_or(0);
                let g = match t {
                    80 => {
                        rd.exact(16)?;
                        Geo::Point(rd.f64(8)?, rd.f64(0)?)
                    }
                    81 => {
                        let n = rd.u32(32)? as usize;
                        Geo::Line(rd.bbox()?, refs(&rd, 36, n, v, &mut stride)?)
                    }
                    82 => {
                        let nc = rd.u32(32)? as usize;
                        let ntri = rd.u32(36)?;
                        let n = rd.u32(40)? as usize;
                        let mut q = 44;
                        let mut counts = Vec::with_capacity(nc.min(p.len() / 4));
                        for k in 0..nc {
                            counts.push(rd.u32(q + 4 * k)?);
                        }
                        q += 4 * nc;
                        for _ in 0..ntri {
                            let nv = rd.u32(q + 1)? as usize;
                            q += 5 + 32 + 8 * nv;
                        }
                        Geo::Area(rd.bbox()?, refs(&rd, q, n, v, &mut stride)?, counts)
                    }
                    _ => {
                        let n = rd.u32(32)? as usize;
                        rd.exact(36 + 12 * n)?;
                        let mut pts = Vec::with_capacity(n);
                        for k in 0..n {
                            let q = 36 + 12 * k;
                            pts.push((rd.f32(q)?, rd.f32(q + 4)?, rd.f32(q + 8)?));
                        }
                        Geo::Multi(pts)
                    }
                };
                let Some(f) = raw.last_mut() else {
                    return Err(err(o, "geometry record before any feature".into()));
                };
                f.geo.push((t, g, o));
            }
            101 => {} // a text description: not used
            _ => return Err(err(o, format!("unknown record type {t}"))),
        }
        o += ln;
    }
    let (Some(_), Some(cname), Some(_)) = (version, &name, cscl) else {
        return Err(InputError(format!(
            "header incomplete: version {version:?}, name {name:?}, scale {cscl:?}"
        )));
    };

    // the primitive must match the geometry records: 0 none / one point / one multipoint,
    // 1 lines only, 2 areas only
    for f in &raw {
        let ts: Vec<u16> = f.geo.iter().map(|g| g.0).collect();
        let ok = match f.prim {
            0 => ts.is_empty() || ts == [80] || ts == [83],
            1 => !ts.is_empty() && ts.iter().all(|&x| x == 81),
            2 => !ts.is_empty() && ts.iter().all(|&x| x == 82),
            _ => false,
        };
        if !ok {
            return Err(err(
                f.at,
                format!(
                    "feature OBJL {} primitive {} with geometry records {ts:?}",
                    f.objl, f.prim
                ),
            ));
        }
    }

    // the topology: every line / area record as metre vertices per part
    let resolve = |r: &Ref, at: usize| -> Result<Vec<(f32, f32)>, InputError> {
        let (n0, e, n1) = *r;
        if n0 & 0x8000_0000 != 0 || n1 & 0x8000_0000 != 0 {
            return Err(err(
                at,
                "node reference -- node missing from the ENC".into(),
            ));
        }
        let (Some(a), Some(b)) = (nodes.get(&n0), nodes.get(&n1)) else {
            return Err(err(at, format!("dangling node reference ({n0}, {n1})")));
        };
        if e == i64::from(i32::MIN) {
            return Err(err(at, "edge reference i32::MIN".into()));
        }
        let mut v = vec![*a];
        if e != 0 {
            let Some(pts) = edges.get(&(e.unsigned_abs() as u32)) else {
                return Err(err(at, format!("dangling edge reference {}", e.abs())));
            };
            if e < 0 {
                v.extend(pts.iter().rev());
            } else {
                v.extend(pts.iter());
            }
        }
        v.push(*b);
        Ok(v)
    };
    let mut evidence: Vec<Evidence> = Vec::new();
    // per feature, per geometry record: the parts in metres
    let mut resolved: Vec<Vec<MetreParts>> = Vec::with_capacity(raw.len());
    let mut projected = false;
    let mut points = 0usize;
    for f in &raw {
        let mut per = Vec::with_capacity(f.geo.len());
        for (t, g, gat) in &f.geo {
            let (bb, rf, counts) = match g {
                Geo::Multi(_) => {
                    projected = true;
                    per.push(Vec::new());
                    continue;
                }
                Geo::Point(..) => {
                    per.push(Vec::new());
                    continue;
                }
                Geo::Line(bb, rf) => (bb, rf, None),
                Geo::Area(bb, rf, c) => (bb, rf, Some(c)),
            };
            projected = true;
            let parts = partition(rf, *t == 82, *gat)?;
            points += rf
                .iter()
                .map(|r| 2 + edges.get(&(r.1.unsigned_abs() as u32)).map_or(0, Vec::len))
                .sum::<usize>();
            if points > max_points(data.len()) {
                return Err(err(*gat, "too many points for the size of the file".into()));
            }
            let uses: Vec<Vec<(f32, f32)>> = rf
                .iter()
                .map(|r| resolve(r, *gat))
                .collect::<Result<_, _>>()?;
            if let (Some(counts), false) = (counts, stride == Some(4)) {
                if parts.len() != counts.len() {
                    return Err(err(
                        *gat,
                        format!(
                            "area chains into {} rings, record declares {}",
                            parts.len(),
                            counts.len()
                        ),
                    ));
                }
                for (&(b0, b1), &d) in parts.iter().zip(counts) {
                    let npts = 1 + uses[b0..b1].iter().map(|u| u.len() - 1).sum::<usize>();
                    if npts > d as usize {
                        return Err(err(
                            *gat,
                            format!("ring holds {npts} points, record declares {d}"),
                        ));
                    }
                }
            }
            let mut pv = Vec::with_capacity(parts.len());
            for &(b0, b1) in &parts {
                let mut ring = Vec::new();
                for (k, u) in uses[b0..b1].iter().enumerate() {
                    ring.extend_from_slice(if k == 0 { u } else { &u[1..] });
                }
                pv.push(ring);
            }
            evidence.push((
                *t == 81,
                *bb,
                pv.iter()
                    .flatten()
                    .map(|&(x, y)| (f64::from(x), f64::from(y)))
                    .collect(),
            ));
            per.push(pv);
        }
        resolved.push(per);
    }
    let frame = if projected {
        let Some(ext) = extent else {
            return Err(InputError(
                "projected geometry but no extent record (100)".into(),
            ));
        };
        Some(measure(cname, &ext, &evidence)?)
    } else {
        None
    };
    let back = |x: f32, y: f32| {
        frame
            .as_ref()
            .expect("projected geometry has a frame")
            .back(f64::from(x), f64::from(y))
    };

    // the features, grouped into one layer per class in the order the classes first appear
    let cat = catalogue();
    let mut layers: Vec<(String, Vec<(usize, Record)>)> = Vec::new();
    for (f, per) in raw.iter().zip(&resolved) {
        let layer = match cat.classes.get(&f.objl) {
            Some(a) => a.clone(),
            None => format!("OBJL{}", f.objl),
        };
        let cls = layer.to_uppercase();
        let mut attrs = Vec::new();
        for (code, v) in &f.attrs {
            let Some((acr, ty)) = cat.attrs.get(code) else {
                continue; // not in the catalogue: not an S-57 attribute
            };
            if let Some(val) = typed(ty.to_ascii_uppercase(), v, f.at)? {
                attrs.push((acr.to_uppercase(), val));
            }
        }
        let mut geom: Option<Geom> = None;
        let mut lines = Vec::new();
        let mut rings = Vec::new();
        for ((t, g, _), pv) in f.geo.iter().zip(per) {
            match g {
                Geo::Point(lon, lat) => geom = Some((Prim::Point, vec![vec![(*lon, *lat)]], None)),
                Geo::Multi(pts) => {
                    let parts = pts.iter().map(|&(x, y, _)| vec![back(x, y)]).collect();
                    let z = pts
                        .iter()
                        .map(|&(_, _, z)| Value::Float(f64::from(z)))
                        .collect();
                    geom = Some((Prim::Point, parts, Some(z)));
                }
                _ => {
                    let parts = pv
                        .iter()
                        .map(|r| r.iter().map(|&(x, y)| back(x, y)).collect());
                    if *t == 81 {
                        lines.extend(parts);
                    } else {
                        rings.extend(parts);
                    }
                }
            }
        }
        if !lines.is_empty() {
            geom = Some((Prim::Line, lines, None));
        }
        if !rings.is_empty() {
            geom = Some((Prim::Area, rings, None));
        }
        let rec = match geom {
            None => Record::Drop {
                cls: cls.clone(),
                reason: "no-geometry",
                detail: String::new(),
                early: false,
                attrs,
            },
            Some((prim, parts, z)) => {
                let parts: Vec<Vec<(f64, f64)>> = if prim == Prim::Line {
                    parts.into_iter().filter(|l| l.len() >= 2).collect()
                } else {
                    parts
                };
                let wparts = world_parts(prim, &parts)?;
                if parts.is_empty() {
                    drop_rec(&cls, "geometry-type", "degenerate geometry")
                } else if wparts.is_empty() {
                    drop_rec(&cls, "degenerate-geometry", "no world points")
                } else {
                    Record::Feature(Feature {
                        cls: cls.clone(),
                        prim,
                        parts: wparts,
                        z,
                        attrs,
                    })
                }
            }
        };
        match layers.iter_mut().find(|l| l.0 == layer) {
            Some(l) => l.1.push((0, rec)),
            None => layers.push((layer, vec![(0, rec)])),
        }
    }
    let mut cell = Cell {
        name: stem(path),
        file: path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default(),
        source: Source::S57,
        records: Vec::new(),
        layer_names: Vec::new(),
        // not the day the SENC was made (record 8): that says nothing about the chart
        age: Age::new(&days[0], update, &days[1]),
    };
    for (layer, recs) in layers {
        let cls = layer.to_uppercase();
        if !cell.layer_names.iter().any(|(c, _)| *c == cls) {
            cell.layer_names.push((cls, layer));
        }
        for (_, rec) in recs {
            let i = cell.records.len();
            cell.records.push((i, rec));
        }
    }
    Ok(cell)
}

fn drop_rec(cls: &str, reason: &'static str, detail: &str) -> Record {
    Record::Drop {
        cls: cls.to_string(),
        reason,
        detail: detail.to_string(),
        early: false,
        attrs: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(t: u16, payload: &[u8]) -> Vec<u8> {
        let mut v = t.to_le_bytes().to_vec();
        v.extend_from_slice(&(payload.len() as u32 + 6).to_le_bytes());
        v.extend_from_slice(payload);
        v
    }

    fn header() -> Vec<u8> {
        let mut d = rec(1, &200u16.to_le_bytes());
        d.extend(rec(2, b"TEST\0"));
        d.extend(rec(7, &8000u32.to_le_bytes()));
        d
    }

    #[test]
    fn point_feature_with_typed_attributes() {
        let mut d = header();
        d.extend(rec(64, &[75, 0, 1, 0, 0])); // LIGHTS, id 1, prim 0
        let mut a = vec![];
        a.extend_from_slice(&75u16.to_le_bytes()); // COLOUR (list)
        a.push(4);
        a.extend_from_slice(b"1,3\0");
        d.extend(rec(65, &a));
        let mut a = 50000u16.to_le_bytes().to_vec(); // primitive echo: dropped
        a.push(0);
        a.extend_from_slice(&1u32.to_le_bytes());
        d.extend(rec(65, &a));
        let mut p = 54.5f64.to_le_bytes().to_vec();
        p.extend_from_slice(&10.25f64.to_le_bytes());
        d.extend(rec(80, &p));
        let c = read_bytes(&d, Path::new("X.S57")).expect("reads");
        assert_eq!(c.name, "X");
        assert_eq!(c.layer_names, vec![("LIGHTS".into(), "LIGHTS".into())]);
        let Record::Feature(f) = &c.records[0].1 else {
            panic!("feature expected")
        };
        assert_eq!(f.prim, Prim::Point);
        assert_eq!(
            f.attrs,
            vec![(
                "COLOUR".to_string(),
                Value::List(vec![Value::Str("1".into()), Value::Str("3".into())])
            )]
        );
    }

    #[test]
    fn age() {
        let mut d = header();
        d.extend(rec(3, b"20240105\0"));
        d.extend(rec(5, b"20250607\0"));
        d.extend(rec(6, &4u16.to_le_bytes()));
        d.extend(rec(8, b"20261213\0"));
        let c = read_bytes(&d, Path::new("X.S57")).expect("reads");
        assert_eq!(c.age, Age::new(b"20240105", 4, b"20250607"));
        assert_eq!(c.age.day(), Some("2025-06-07"));
        let c = read_bytes(&header(), Path::new("X.S57")).expect("reads");
        assert_eq!(c.age.day(), None);
    }

    #[test]
    fn refusals() {
        // a repeated header record, an unknown record type, a missing header
        let mut d = header();
        d.extend(rec(7, &1u32.to_le_bytes()));
        assert!(read_bytes(&d, Path::new("a")).is_err());
        let mut d = header();
        d.extend(rec(77, &[]));
        assert!(read_bytes(&d, Path::new("a")).is_err());
        assert!(read_bytes(&rec(1, &200u16.to_le_bytes()), Path::new("a")).is_err());
    }

    /// One line that uses an edge of `len` points `uses` times.
    fn repeated_edge(len: u32, uses: u32) -> Vec<u8> {
        let u = |v: &[u32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let mut d = header();
        d.extend(rec(97, &u(&[1, 1, 0, 0])));
        let mut e = u(&[1, 1, len]);
        e.resize(e.len() + 8 * len as usize, 0);
        d.extend(rec(96, &e));
        d.extend(rec(64, &[30, 0, 1, 0, 1]));
        let mut l = vec![0u8; 32];
        l.extend(u(&[uses]));
        l.extend(u(&[1, 1, 1]).repeat(uses as usize));
        d.extend(rec(81, &l));
        d
    }

    #[test]
    fn an_edge_used_without_end_is_refused() {
        let refused = |d: &[u8]| read_bytes(d, Path::new("a")).expect_err("refused").0;
        assert!(refused(&repeated_edge(3000, 2000)).contains("too many points"));
        // few uses: past the limit, on to the missing extent record
        assert!(refused(&repeated_edge(3000, 20)).contains("no extent record"));
    }

    #[test]
    fn frame_round_trip() {
        let ext = [54.0, 10.0, 55.0, 10.0, 55.0, 11.0, 54.0, 11.0];
        let f = Frame::new(&ext, R, false);
        let (lon, lat) = f.back(0.0, 0.0);
        assert!((lon - 10.5).abs() < 1e-12 && (lat - 54.5).abs() < 1e-9);
        assert_eq!(ulp_f32(1.0), f64::from(f32::EPSILON));
    }
}
