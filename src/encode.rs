// SPDX-License-Identifier: AGPL-3.0-or-later
//! The encoder: one chart file image from the blocks of the card layout.
//!
//! The image is assembled unsealed (header seal fields zero), checked by [`check_image`] and
//! then sealed with the constant key ([`crate::seal::seal`]).  Every choice that the format
//! leaves open (record order, length-field sizes, geometry commands, string chunking) is the
//! reference writer's, so the output is the same byte for byte.

use std::collections::{BTreeMap, HashMap};

use crate::attrs::encode_blob;
use crate::band::Band;
use crate::dateline::{self, wrap};
use crate::feature::{Prim, Value};
use crate::layout::{bbox, Block, CardLayout, LFeature, Layer, Part};
use crate::limits::{self, Key, Limits, Piece, G};
use crate::world::world_to_lonlat;
use crate::{seal, tables};

/// Grid points per geometry record (u16 counts).
const MAX_PART: usize = 0xFFFF;
/// Points shared by consecutive records of a split part.
const CHUNK_OVERLAP: usize = 1;
/// Bit 31 of a geometry reference: the record starts a ring or polyline.
const REF_NEW: u32 = 0x8000_0000;
/// Bit 30: the record feeds the fill of its area and is not drawn ([`crate::limits`]).
const REF_FILL: u32 = 0x4000_0000;
/// The id of a file's first block; ids below are reserved.
const BLOCK_ID: u32 = 14;
/// Side of a point grid cell in world units.
const GRID_CELL_W: i64 = 4096;
/// A class with this many points in a block is written as grid cells.
const GRID_MIN: usize = 8;
/// Entries per grid cell record.
const GRID_MAX_ENTRIES: usize = 256;
/// Class byte of soundings.
const SOUNDG: u8 = 0x88;
/// Slot byte of a label record and f7 of the label layer.
const LABEL: i64 = 0xC9;
/// The header magic.
const MAGIC: u32 = 135_426_987;
/// Length of a block header record (tag, u8 length, 52 bytes).
const HDR_LEN: usize = 55;
/// The terminator message.
const TERM: [u8; 7] = [0x00, 0x80, 0x04, 0xff, 0xff, 0xff, 0xff];

/// The format word of a `.nv2` chart file.
const FORMAT: u16 = 0x0900;
/// The format word of a sonar chart file (.nv3).
const FORMAT_SONAR: u16 = 0x0920;
/// The header XOR mask.
const HEADER_MASK: u32 = 0;
/// The default data producer (string id 12).
pub const DEFAULT_PRODUCER: &str = "enc2nvx";
/// The chart type name (string id 9).
const TYPE_NAME: &str = "Converted chart";

/// Why a file could not be written.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteError(pub String);

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for WriteError {}

fn err<T>(s: impl Into<String>) -> Result<T, WriteError> {
    Err(WriteError(s.into()))
}

/// What the header says besides the layout.
#[derive(Clone, Debug)]
pub struct WriteOptions {
    /// compilation date `YYYYMMDDHHMMSS`
    pub date: String,
    /// string id 12
    pub producer: String,
    /// string id 11 (default: the corners of the coverage)
    pub title: Option<String>,
    /// chart key K for the seal (default [`seal::KEY`])
    pub seal_key: Vec<u8>,
    /// mix constant C for the seal (default [`seal::MIX`])
    pub seal_mix: [u8; 4],
}

impl Default for WriteOptions {
    fn default() -> Self {
        WriteOptions {
            date: String::new(),
            producer: DEFAULT_PRODUCER.to_string(),
            title: None,
            seal_key: seal::KEY.to_vec(),
            seal_mix: seal::MIX,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// framing

/// A message: the length field size follows bits 6-7 of the tag.
fn msg(tag: u16, value: &[u8], out: &mut Vec<u8>) {
    out.extend(tag.to_le_bytes());
    match tag & 0xC0 {
        0x00 => {
            debug_assert!(value.len() < 0x100);
            out.push(value.len() as u8);
        }
        0x40 => {
            debug_assert!(value.len() < 0x10000);
            out.extend((value.len() as u16).to_le_bytes());
        }
        _ => out.extend((value.len() as u32).to_le_bytes()),
    }
    out.extend_from_slice(value);
}

/// A record message: the smallest length field that holds the value.
fn rec_msg(code: u16, value: &[u8], out: &mut Vec<u8>) {
    tagged_msg(code, 0, value, out)
}

/// A record with further tag bits (`aids::MORE`).
fn tagged_msg(code: u16, more: u16, value: &[u8], out: &mut Vec<u8>) {
    let n = value.len();
    let tag = if n < 0x100 {
        0x8000 | code
    } else if n < 0x10000 {
        0x8040 | code
    } else {
        0x80C0 | code
    };
    msg(tag | more, value, out);
}

/// `n` as an `s`-byte little-endian field; None when it does not fit.
fn field(n: usize, s: usize) -> Option<Vec<u8>> {
    if s < 8 && (n as u64) >> (8 * s) != 0 {
        return None;
    }
    Some((n as u64).to_le_bytes()[..s].to_vec())
}

/// Latin-1 bytes; a character outside Latin-1 becomes `?`.
fn latin1(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| if (c as u32) < 0x100 { c as u8 } else { b'?' })
        .collect()
}

/// The value of a string chunk.
fn string_chunk(entries: &[(i64, &str)]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend((entries[0].0 as u16).to_le_bytes());
    b.extend((entries[entries.len() - 1].0 as u16).to_le_bytes());
    for (id, text) in entries {
        let t = latin1(text);
        b.extend((*id as u16).to_le_bytes());
        b.extend((t.len() as u16).to_le_bytes());
        b.extend(t);
    }
    b
}

// ---------------------------------------------------------------------------------------------
// geometry

/// The nibble of a small delta (-7..8).
fn nib(d: i64) -> u8 {
    (d & 15) as u8
}

fn s8(d: i64) -> bool {
    (-128..=127).contains(&d)
}

/// One geometry record from at least two distinct grid points.
fn encode_record(g: &[(u16, u16)], out: &mut Vec<u8>) {
    let (mut gx, mut gy) = (g[0].0 as i64, g[0].1 as i64);
    out.extend(g[0].0.to_le_bytes());
    out.extend(g[0].1.to_le_bytes());
    for &(nx, ny) in &g[1..] {
        let (nx, ny) = (nx as i64, ny as i64);
        let (dx, dy) = (nx - gx, ny - gy);
        if dx == 0 && dy == 0 {
            continue;
        }
        (gx, gy) = (nx, ny);
        let small = |d: i64| (-7..=7).contains(&d);
        if small(dx) && small(dy) {
            out.push((nib(dx) << 4) | nib(dy));
        } else if (-6..=7).contains(&dy) && s8(dx) {
            out.extend([0x80 | nib(dy), dx as i8 as u8]);
        } else if small(dx) && s8(dy) {
            out.extend([(nib(dx) << 4) | 0x08, dy as i8 as u8]);
        } else if s8(dx) && s8(dy) {
            out.extend([0x89, dx as i8 as u8, dy as i8 as u8]);
        } else {
            out.push(0x88);
            out.extend((nx as u16).to_le_bytes());
            out.extend((ny as u16).to_le_bytes());
        }
    }
    out.push(0x00);
}

/// One record of a stored part: (offset in the stream, grid bbox).
type Chunk = (usize, (u16, u16, u16, u16));

/// A piece of a part: the number of points before it, its length, first and last point.
type PieceKey = (usize, usize, G, G);
/// A part by identity, and the piece of it.
type PartKey = (*const Vec<(f64, f64)>, Option<PieceKey>);

/// The geometry message of a block under construction.
struct Geo {
    rect: (i64, i64, i64, i64),
    a: i64,
    stream: Vec<u8>,
    /// part (by identity) and piece of it -> its records: a shared part is stored once
    shared: HashMap<PartKey, Vec<Chunk>>,
}

impl Geo {
    fn new(b: &Block) -> Geo {
        Geo {
            rect: b.plan.bbox,
            a: b.plan.a,
            stream: Vec::new(),
            shared: HashMap::new(),
        }
    }

    fn to_grid(&self, wx: f64, wy: f64) -> (u16, u16) {
        let (x0, y0, x1, y1) = self.rect;
        let n = self.a - 1;
        let gx = ((wx - x0 as f64) * n as f64 / (x1 - x0) as f64).round_ties_even() as i64;
        let gy = ((wy - y0 as f64) * n as f64 / (y1 - y0) as f64).round_ties_even() as i64;
        (gx.clamp(0, n) as u16, gy.clamp(0, n) as u16)
    }

    /// The grid points of a part, without repeated ones.
    fn points(&self, part: &Part) -> Vec<G> {
        let mut g: Vec<G> = Vec::with_capacity(part.len());
        for &(x, y) in part.iter() {
            let q = self.to_grid(x, y);
            if g.last() != Some(&q) {
                g.push(q);
            }
        }
        g
    }

    /// Store a part, or a piece of it (`piece`: the number of points before it and its points),
    /// unless it is stored already -> its records; none for a degenerate part.
    fn add(&mut self, part: &Part, piece: Option<(usize, &[G])>) -> Vec<Chunk> {
        let id = piece.map(|(n, p)| (n, p.len(), p[0], p[p.len() - 1]));
        let key = (std::sync::Arc::as_ptr(part), id);
        if let Some(r) = self.shared.get(&key) {
            return r.clone();
        }
        let whole;
        let g = match piece {
            Some((_, p)) => p,
            None => {
                whole = self.points(part);
                &whole
            }
        };
        let step = if g.len() > MAX_PART {
            MAX_PART - CHUNK_OVERLAP
        } else {
            MAX_PART
        };
        let mut res = Vec::new();
        let mut c = 0;
        while c < g.len() {
            let chunk = &g[c..g.len().min(c + MAX_PART)];
            if chunk.len() < 2 {
                break;
            }
            let mut b = (u16::MAX, u16::MAX, 0, 0);
            for &(x, y) in chunk {
                b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
            }
            res.push((self.stream.len(), b));
            encode_record(chunk, &mut self.stream);
            c += step;
        }
        self.shared.insert(key, res.clone());
        res
    }

    fn message(&self, out: &mut Vec<u8>) {
        let (x0, y0, x1, y1) = self.rect;
        let mut v = Vec::with_capacity(24 + self.stream.len());
        v.extend((self.a as u32).to_le_bytes());
        v.extend((self.a as u32).to_le_bytes());
        for c in [wrap(x0), y0, wrap(x1), y1] {
            v.extend((c as i32).to_le_bytes());
        }
        v.extend_from_slice(&self.stream);
        msg(0x80f4, &v, out);
    }

    /// Length of the message.
    fn message_len(&self) -> usize {
        6 + 24 + self.stream.len()
    }
}

// ---------------------------------------------------------------------------------------------
// attributes

/// (lo, hi, acronyms) of one class in a layer.
type Mask = (u32, u32, Vec<String>);

fn get<'a>(f: &'a LFeature, key: &str) -> &'a Value {
    f.attrs
        .iter()
        .rev()
        .find(|(k, _)| k == key)
        .map_or(&Value::Null, |(_, v)| v)
}

/// The attributes the blob can carry: those of the class, text of letters T / B only as an id.
fn writable(byte: u8, attrs: &[(String, Value)]) -> Vec<(String, Value)> {
    let t = tables::get();
    let pos = t.acronyms(byte);
    let mut out: Vec<(String, Value)> = Vec::new();
    for (acr, v) in attrs {
        if !pos.contains(acr) {
            continue;
        }
        if matches!(t.letter(byte, acr), 'T' | 'B') && !matches!(v, Value::Int(_) | Value::Bool(_))
        {
            continue;
        }
        match out.iter_mut().find(|(k, _)| k == acr) {
            Some(e) => e.1 = v.clone(),
            None => out.push((acr.clone(), v.clone())),
        }
    }
    out
}

fn byte_of(f: &LFeature) -> Result<u8, WriteError> {
    match tables::get().class_of(&f.cls) {
        Some((b, _)) => Ok(b),
        None => err(format!("unknown S-57 class {:?}", f.cls)),
    }
}

/// The attributes a feature's blob is made of (soundings: SOUACC only).
fn blob_attrs(byte: u8, f: &LFeature) -> Vec<(String, Value)> {
    if byte == SOUNDG {
        writable(byte, &[("SOUACC".into(), get(f, "SOUACC").clone())])
    } else {
        writable(byte, &f.attrs)
    }
}

/// Per class of a layer the union of its features' attribute sets.
fn layer_masks(feats: &[&LFeature]) -> Result<BTreeMap<u8, Mask>, WriteError> {
    let t = tables::get();
    let mut masks: BTreeMap<u8, Mask> = BTreeMap::new();
    for f in feats {
        let byte = byte_of(f)?;
        let lst = t.acronyms(byte);
        let m = masks.entry(byte).or_insert((0, 0, Vec::new()));
        for (acr, _) in blob_attrs(byte, f) {
            if let Some(pos) = lst.iter().position(|a| *a == acr) {
                if pos < 32 {
                    m.0 |= 1 << (31 - pos);
                } else {
                    m.1 |= 1 << (31 - (pos % 32));
                }
                if !m.2.contains(&acr) {
                    m.2.push(acr);
                }
            }
        }
    }
    Ok(masks)
}

/// The blob of a feature against its layer's class mask: an attribute other features of the
/// class have is written as "unknown".
fn blob(byte: u8, f: &LFeature, mask: &Mask) -> Result<Vec<u8>, WriteError> {
    let mut attrs = blob_attrs(byte, f);
    for acr in &mask.2 {
        if !attrs.iter().any(|(k, _)| k == acr) {
            attrs.push((acr.clone(), Value::Null));
        }
    }
    let (b, lo, hi) =
        encode_blob(byte, &attrs, None).map_err(|e| WriteError(format!("{}: {e:?}", f.cls)))?;
    if (lo, hi) != (mask.0, mask.1) {
        return err(format!(
            "attribute set of {} differs inside its layer: {:?} vs {:?}",
            f.cls,
            (lo, hi),
            (mask.0, mask.1)
        ));
    }
    if byte == SOUNDG && b.len() != 2 {
        return err(format!("sounding payload must be 2 bytes, got {}", b.len()));
    }
    Ok(b)
}

// ---------------------------------------------------------------------------------------------
// records

/// The zones of a block: (layer, feature) -> what makes it one zone with others, the number of
/// its first ring.
type Zones = HashMap<(usize, usize), (Key, usize)>;

fn block_limits(
    blk: &Block,
    masks: &[BTreeMap<u8, Mask>],
    geo: &Geo,
) -> Result<(Limits, Zones), WriteError> {
    let mut lim = Limits::new((geo.a - 1) as u16);
    let mut zones = Zones::new();
    for (li, (l, m)) in blk.layers.iter().zip(masks).enumerate() {
        for (fi, &i) in l.feats.iter().enumerate() {
            let f = &blk.feats[i];
            if f.prim != Prim::Area || !limits::is_zone(&f.cls) {
                continue;
            }
            let byte = byte_of(f)?;
            let attrs = match m.get(&byte) {
                Some(mask) if !limits::is_one_zone(&f.cls) => blob(byte, f, mask)?,
                _ => Vec::new(),
            };
            let key = (li, byte, attrs);
            let first = lim.add_zone(&key, f.parts.iter().map(|p| geo.points(p)).collect());
            zones.insert((li, fi), (key, first));
        }
    }
    if !zones.is_empty() {
        for f in blk
            .layers
            .iter()
            .flat_map(|l| &l.feats)
            .map(|&i| &blk.feats[i])
        {
            let shore = match f.prim {
                Prim::Line => limits::is_shore_line(&f.cls),
                Prim::Area => {
                    f.cls == "LNDARE"
                        || (f.cls == "M_COVR" && !f.attrs.iter().any(|(k, _)| k == limits::EXTENT))
                }
                Prim::Point => false,
            };
            if shore {
                for p in &f.parts {
                    lim.add_shore(&geo.points(p));
                }
            }
        }
    }
    Ok((lim, zones))
}

/// A 0x18 (area) / 0x20 (line) record; nothing when no part has two grid points.  `outline`: the
/// pieces of a ring of the area that are drawn or only filled.
#[allow(clippy::too_many_arguments)]
fn feature_record(
    geo: &mut Geo,
    f: &LFeature,
    byte: u8,
    zoom: u8,
    mask: &Mask,
    base: usize,
    outline: &dyn Fn(&[G], usize) -> Vec<Piece>,
    out: &mut Vec<u8>,
) -> Result<(), WriteError> {
    let blob = blob(byte, f, mask)?;
    let mut refs: Vec<u32> = Vec::new();
    let mut bx: Option<(u16, u16, u16, u16)> = None;
    for (k, part) in f.parts.iter().enumerate() {
        let mut rows: Vec<(Chunk, u32)> = Vec::new();
        if f.prim == Prim::Area {
            let pieces = outline(&geo.points(part), k);
            let mut n = 0;
            for p in &pieces {
                let piece = (pieces.len() > 1).then_some((n, p.points.as_slice()));
                let flag = if p.hidden { REF_FILL } else { 0 };
                rows.extend(geo.add(part, piece).into_iter().map(|c| (c, flag)));
                n += p.points.len() - 1;
            }
        } else {
            rows.extend(geo.add(part, None).into_iter().map(|c| (c, 0)));
        }
        for (ci, ((off, b), flag)) in rows.into_iter().enumerate() {
            refs.push((base + off) as u32 | flag | if ci == 0 { REF_NEW } else { 0 });
            bx = Some(match bx {
                None => b,
                Some(a) => (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)),
            });
        }
    }
    let Some(bx) = bx else { return Ok(()) };
    let area = f.prim == Prim::Area;
    let mut head = Vec::with_capacity(10);
    for c in [bx.0, bx.1, bx.2, bx.3] {
        head.extend(c.to_le_bytes());
    }
    head.extend([byte, zoom]);
    let mut s = 1;
    let tail = loop {
        let parts = (|| {
            let mut t = field(blob.len(), s)?;
            t.extend_from_slice(&blob);
            t.extend(field(refs.len(), s)?);
            for r in &refs {
                t.extend(r.to_le_bytes());
            }
            if area {
                t.extend(field(0, s)?);
            }
            Some(t)
        })();
        let Some(t) = parts else {
            s = if s == 1 { 2 } else { 4 };
            continue;
        };
        let n = head.len() + t.len();
        let fits = (n < 0x100 && s == 1) || ((0x100..0x10000).contains(&n) && s == 2) || s == 4;
        if fits {
            break t;
        }
        s = if s == 1 { 2 } else { 4 };
    };
    head.extend(tail);
    rec_msg(if area { 0x18 } else { 0x20 }, &head, out);
    Ok(())
}

/// A sounding depth in metres -> the flagged u16.
fn flagged_depth(v: &Value) -> Result<u16, WriteError> {
    let d = match v {
        Value::Int(i) => *i as f64,
        Value::Bool(b) => *b as u8 as f64,
        Value::Float(f) => *f,
        other => return err(format!("sounding depth {other:?} is no number")),
    };
    if !d.is_finite() {
        return err("sounding depth is not finite");
    }
    Ok(if d.abs() < 819.2 {
        ((crate::labels::cut(d, 10.0) as i64) & 0x3FFF) as u16
    } else if d.abs() < 8192.0 {
        (((crate::labels::cut(d, 1.0) as i64) & 0x3FFF) | 0x4000) as u16
    } else if d.abs() < 81920.0 {
        // 14 bits with sign: the deepest places in steps of 10 m
        (((crate::labels::cut(d, 0.1) as i64) & 0x3FFF) | 0x8000) as u16
    } else {
        return err(format!("sounding depth {d} is out of range"));
    })
}

/// The world position of a point feature.
fn point_xy(f: &LFeature) -> (i64, i64) {
    let (x, y) = f.parts[0][0];
    (x.round_ties_even() as i64, y.round_ties_even() as i64)
}

fn point_record(
    f: &LFeature,
    byte: u8,
    zoom: u8,
    mask: &Mask,
    more: u16,
    out: &mut Vec<u8>,
) -> Result<(), WriteError> {
    let b = blob(byte, f, mask)?;
    if b.len() > 255 {
        return err(format!("{}: point payload of {} bytes", f.cls, b.len()));
    }
    let (x, y) = point_xy(f);
    let x = wrap(x);
    let mut v = vec![byte, zoom, b.len() as u8];
    v.extend(b);
    if byte == SOUNDG {
        v.extend(flagged_depth(get(f, "VALSOU"))?.to_le_bytes());
    }
    v.extend((x as i32).to_le_bytes());
    v.extend((y as i32).to_le_bytes());
    tagged_msg(if byte == SOUNDG { 0x2c } else { 0x28 }, more, &v, out);
    Ok(())
}

/// An entry of a grid cell: a point's blob, or a sounding's depth.
enum Entry {
    Blob(Vec<u8>),
    Depth(u16),
}

/// The value of one grid cell record with inner field size `s`.
fn grid_cell_value(
    byte: u8,
    zoom: u8,
    c: (i64, i64),
    payload: &[u8],
    entries: &[(Entry, u16, u16)],
    s: usize,
) -> Option<Vec<u8>> {
    let mut v = Vec::new();
    v.extend((c.0 as i32).to_le_bytes());
    v.extend((c.1 as i32).to_le_bytes());
    v.extend((GRID_CELL_W as u16).to_le_bytes());
    v.extend((GRID_CELL_W as u16).to_le_bytes());
    v.extend([byte, zoom]);
    if byte == SOUNDG {
        v.extend(field(payload.len(), s)?);
        v.extend_from_slice(payload);
    }
    for (e, rx, ry) in entries {
        let mut one = Vec::new();
        match e {
            Entry::Depth(d) => one.extend(d.to_le_bytes()),
            Entry::Blob(b) => {
                one.extend(field(b.len(), s)?);
                one.extend_from_slice(b);
            }
        }
        one.extend(rx.to_le_bytes());
        one.extend(ry.to_le_bytes());
        v.extend_from_slice(&one);
        v.extend(one);
    }
    Some(v)
}

/// A point feature at its world position.
type Placed<'a> = (i64, i64, &'a LFeature);

/// The points of one class in one block as grid cell records.  A cell across 180 degrees becomes
/// two, the western one from -180 degrees on: the position of every entry is a stored one.
fn grid_cells(
    group: &[&LFeature],
    byte: u8,
    zoom: u8,
    mask: &Mask,
    rect: (i64, i64, i64, i64),
    out: &mut Vec<u8>,
) -> Result<(), WriteError> {
    let (x0, y0) = (rect.0, rect.1);
    let mut cells: BTreeMap<(i64, i64, i64), Vec<Placed>> = BTreeMap::new();
    for f in group {
        let (x, y) = point_xy(f);
        let cx = x0 + (x - x0).div_euclid(GRID_CELL_W) * GRID_CELL_W;
        let cy = y0 + (y - y0).div_euclid(GRID_CELL_W) * GRID_CELL_W;
        // the key keeps the order of the layout, the part up to 180 degrees first; its last field
        // is minus the stored x of the cell
        let (sx, sc) = (wrap(x), wrap(cx));
        let sc = if sc <= sx { sc } else { -dateline::HALF };
        cells.entry((cx, cy, -sc)).or_default().push((sx, y, f));
    }
    for (&(_, cy, minus_cx), list) in &cells {
        let cx = -minus_cx;
        for chunk in list.chunks(GRID_MAX_ENTRIES) {
            let mut payload = Vec::new();
            let mut ent = Vec::with_capacity(chunk.len());
            for (k, &(x, y, f)) in chunk.iter().enumerate() {
                let b = blob(byte, f, mask)?;
                let e = if byte == SOUNDG {
                    if k == 0 {
                        payload = b;
                    } else if b != payload {
                        return err("sounding payloads differ inside a grid cell");
                    }
                    Entry::Depth(flagged_depth(get(f, "VALSOU"))?)
                } else {
                    Entry::Blob(b)
                };
                let (rx, ry) = (x - cx, y - cy);
                if !(0..GRID_CELL_W).contains(&rx) || !(0..GRID_CELL_W).contains(&ry) {
                    return err(format!("grid-cell entry outside its cell: ({rx}, {ry})"));
                }
                ent.push((e, rx as u16, ry as u16));
            }
            let value = match grid_cell_value(byte, zoom, (cx, cy), &payload, &ent, 1) {
                Some(v) if v.len() < 0x100 => v,
                _ => match grid_cell_value(byte, zoom, (cx, cy), &payload, &ent, 2) {
                    Some(v) if v.len() < 0x10000 => v,
                    _ => return err("grid cell too big for a u16 length"),
                },
            };
            rec_msg(if byte == SOUNDG { 0x2d } else { 0x2a }, &value, out);
        }
    }
    Ok(())
}

/// The records of a point layer: per class grid cells from GRID_MIN points on, else single
/// records.  Promoted marks are drawn at one view level only; a grid cell has one zoom byte, so
/// they form groups of their own.
fn point_layer(
    feats: &[&LFeature],
    zoom: u8,
    masks: &BTreeMap<u8, Mask>,
    rect: (i64, i64, i64, i64),
    out: &mut Vec<u8>,
) -> Result<(), WriteError> {
    let mut groups: Vec<((u8, u8), Vec<&LFeature>)> = Vec::new();
    let mut aids: Vec<(u8, Vec<&LFeature>)> = Vec::new();
    let mut aid_index: HashMap<(&str, u8), usize> = HashMap::new();
    for f in feats {
        let zoom = match get(f, crate::bands::LEVEL) {
            Value::Int(l) => (*l as u8) << 4 | *l as u8,
            _ => zoom,
        };
        if let Value::Str(aid) = get(f, crate::aids::AID) {
            let i = *aid_index.entry((aid, zoom)).or_insert(aids.len());
            if i == aids.len() {
                aids.push((zoom, Vec::new()));
            }
            aids[i].1.push(f);
            continue;
        }
        let key = (byte_of(f)?, zoom);
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some(g) => g.1.push(f),
            None => groups.push((key, vec![f])),
        }
    }
    let none: Mask = (0, 0, Vec::new());
    for (zoom, group) in &mut aids {
        // one object: the structure first, then its parts
        group.sort_by_key(|f| match get(f, crate::aids::PLACE) {
            Value::Int(p) => *p,
            _ => 0,
        });
        for (i, f) in group.iter().enumerate() {
            let byte = byte_of(f)?;
            let last = i + 1 == group.len();
            let more = if last { 0 } else { crate::aids::MORE };
            let mask = masks.get(&byte).unwrap_or(&none);
            point_record(f, byte, *zoom, mask, more, out)?;
        }
    }
    for ((byte, zoom), group) in &groups {
        let mask = masks.get(byte).unwrap_or(&none);
        if group.len() >= GRID_MIN {
            grid_cells(group, *byte, *zoom, mask, rect, out)?;
        } else {
            for f in group {
                point_record(f, *byte, *zoom, mask, 0, out)?;
            }
        }
    }
    Ok(())
}

/// Classes whose names are drawn at every level of their block.  All other names (routes,
/// restricted areas, cables ...) are drawn up to view level `LABEL_DETAIL_LEVEL` only.
const LABEL_WIDE: &[&str] = &[
    "LNDRGN", "LNDARE", "SEAARE", "BUAARE", "HRBARE", "HRBFAC", "LAKARE", "RIVERS", "CANALS",
];
const LABEL_DETAIL_LEVEL: u8 = 5;
/// The distance of a distance mark is drawn at the finest levels only, above its mark.
const LABEL_DISTANCE_LEVEL: u8 = 3;

/// The coarsest view level that draws the name of a feature of class `cls` (not in LABEL_WIDE).
fn last_level(cls: &str) -> u8 {
    match cls {
        "DISMAR" => LABEL_DISTANCE_LEVEL,
        _ => LABEL_DETAIL_LEVEL,
    }
}

/// The zoom byte of a label of class `cls` in a block of zoom byte `zoom`; None when no level
/// of the block draws the name.
fn label_zoom(cls: &str, zoom: u8) -> Option<u8> {
    let last = last_level(cls);
    if LABEL_WIDE.contains(&cls) {
        Some(zoom)
    } else if zoom >> 4 > last {
        None
    } else {
        Some((zoom & 0xF0) | (zoom & 15).min(last))
    }
}

/// Does a block of band `b` draw the name of a feature of class `cls` at any level?
pub fn label_in_band(cls: &str, b: &Band) -> bool {
    LABEL_WIDE.contains(&cls) || b.zmax <= last_level(cls) as i64
}

/// The coarsest level of block band `b` that draws the name of a feature of class `cls`.
pub(crate) fn label_last(cls: &str, b: &Band) -> i64 {
    if LABEL_WIDE.contains(&cls) {
        b.zmin
    } else {
        b.zmin.min(last_level(cls) as i64)
    }
}

/// A label anchor inside the area (even-odd over all rings): the bbox centre when it lies
/// inside, else the middle of the longest inside run of the horizontal line through it; when
/// that line misses the area, the next of the lines at 2, 6, 1, 3, 5, 7 eighths of the height.
pub(crate) fn inside_anchor(
    parts: &[Part],
    bb: (f64, f64, f64, f64),
    cx: f64,
    cy: f64,
) -> (f64, f64) {
    for k in [4.0, 2.0, 6.0, 1.0, 3.0, 5.0, 7.0] {
        let y = if k == 4.0 {
            cy
        } else {
            bb.1 + (bb.3 - bb.1) * k / 8.0
        };
        let mut xs = Vec::new();
        for r in parts {
            for w in r.windows(2) {
                let ((x0, y0), (x1, y1)) = (w[0], w[1]);
                if (y0 <= y && y < y1) || (y1 <= y && y < y0) {
                    xs.push(x0 + (y - y0) * (x1 - x0) / (y1 - y0));
                }
            }
        }
        xs.sort_by(f64::total_cmp);
        let mut best: Option<(f64, f64)> = None;
        for p in xs.chunks_exact(2) {
            let (a, b) = (p[0], p[1]);
            if k == 4.0 && a <= cx && cx <= b {
                return (cx, cy);
            }
            if best.is_none_or(|(c, d)| b - a > d - c) {
                best = Some((a, b));
            }
        }
        if let Some((a, b)) = best.filter(|(a, b)| b > a) {
            return ((a + b) / 2.0, y);
        }
    }
    (cx, cy)
}

/// The world position of a label: the point itself, a point inside an area, the centre of the bbox
/// of a line.
pub(crate) fn label_anchor(f: &LFeature) -> (f64, f64) {
    let (x, y) = if f.prim == Prim::Point {
        f.parts[0][0]
    } else {
        let bb = bbox(&f.parts);
        let c = (((bb.0 + bb.2) / 2.0).floor(), ((bb.1 + bb.3) / 2.0).floor());
        if f.prim == Prim::Area {
            inside_anchor(&f.parts, bb, c.0, c.1)
        } else {
            c
        }
    };
    (wrap(x.round_ties_even() as i64) as f64, y.round_ties_even())
}

/// A label record.  The text of an object (labels.rs) brings its own levels and places.
fn label_record(f: &LFeature, zoom: u8, id: i64, out: &mut Vec<u8>) -> Result<(), WriteError> {
    let (zoom, slots) = if let Some((n, slots)) = crate::labels::slots(f) {
        ((zoom & 0xF0) | ((zoom >> 4) + n as u8 - 1), slots)
    } else {
        let Some(zoom) = label_zoom(&f.cls, zoom) else {
            return err(format!("a {} label in zoom band {zoom:#04x}", f.cls));
        };
        let n = (zoom & 15).saturating_sub(zoom >> 4) as usize;
        let mut slots = match f.cls.as_str() {
            "DISMAR" => vec![6, 0, 0, 0, 8],
            _ => vec![7, 0, 0, 0, 0],
        };
        slots.extend(std::iter::repeat_n(0xff, n));
        (zoom, slots)
    };
    let (x, y) = label_anchor(f);
    let (x, y) = (x as i64, y as i64);
    let id = match u16::try_from(id) {
        Ok(v) => v,
        Err(_) => return err(format!("string id {id} does not fit u16")),
    };
    let mut payload = id.to_le_bytes().to_vec();
    payload.extend(slots);
    let mut v = vec![LABEL as u8, zoom, payload.len() as u8];
    v.extend(payload);
    v.extend((x as i32).to_le_bytes());
    v.extend((y as i32).to_le_bytes());
    rec_msg(0x28, &v, out);
    Ok(())
}

/// A layer directory record.
fn directory_record(
    l: &Layer,
    first: usize,
    f7: u32,
    masks: &BTreeMap<u8, Mask>,
    out: &mut Vec<u8>,
) {
    let mut v = vec![l.typ as u8, 0, 0];
    v.extend((first as u32).to_le_bytes());
    v.extend(f7.to_le_bytes());
    v.extend((l.vmin as i32).to_le_bytes());
    v.extend((l.vmax as i32).to_le_bytes());
    for (cls, m) in masks {
        if (m.0, m.1) != (0, 0) {
            v.push(*cls);
            v.extend(m.0.to_le_bytes());
            v.extend(m.1.to_le_bytes());
        }
    }
    rec_msg(0x12, &v, out);
}

/// The zoom byte of a block: zmax in the high nibble, zmin in the low.
fn zoom_byte(b: &Band) -> Result<u8, WriteError> {
    u8::try_from((b.zmax << 4) | b.zmin).or_else(|_| err(format!("zoom band {b:?} out of range")))
}

/// A layer of a block, ready to write: its masks and its records.
struct LayerBody<'a> {
    layer: &'a Layer,
    masks: BTreeMap<u8, Mask>,
    body: Vec<u8>,
}

/// The masks of every layer of a block.
fn block_masks(blk: &Block) -> Result<Vec<BTreeMap<u8, Mask>>, WriteError> {
    blk.layers
        .iter()
        .map(|l| {
            if l.f7 == Some(LABEL) {
                let mut m = BTreeMap::new();
                m.insert(LABEL as u8, (0x5000_0000, 0, Vec::new()));
                Ok(m)
            } else {
                let fs: Vec<&LFeature> = l.feats.iter().map(|&i| &blk.feats[i]).collect();
                layer_masks(&fs)
            }
        })
        .collect()
}

/// The records of every layer of a block (layers without records left out); fills the
/// geometry stream.  `base` = file offset of the geometry stream.
fn block_body<'a>(
    blk: &'a Block,
    masks: &[BTreeMap<u8, Mask>],
    geo: &mut Geo,
    base: usize,
) -> Result<Vec<LayerBody<'a>>, WriteError> {
    let zoom = zoom_byte(&blk.plan.band)?;
    let none: Mask = (0, 0, Vec::new());
    let (lim, zones) = block_limits(blk, masks, geo)?;
    let mut rows = Vec::new();
    for (li, (l, m)) in blk.layers.iter().zip(masks).enumerate() {
        let mut body = Vec::new();
        let fs: Vec<&LFeature> = l.feats.iter().map(|&i| &blk.feats[i]).collect();
        if l.f7 == Some(LABEL) {
            for f in &fs {
                let id = match get(f, "__strid") {
                    Value::Int(i) => *i as i64,
                    Value::Null => 0,
                    other => return err(format!("label id {other:?}")),
                };
                label_record(f, zoom, id, &mut body)?;
            }
        } else if l.typ & 3 == 0 {
            point_layer(&fs, zoom, m, blk.plan.bbox, &mut body)?;
        } else {
            for (fi, f) in fs.iter().enumerate() {
                let byte = byte_of(f)?;
                let mask = m.get(&byte).unwrap_or(&none);
                let zone = zones.get(&(li, fi));
                let outline =
                    |g: &[G], k: usize| lim.pieces(g, zone.map(|(key, first)| (key, first + k)));
                feature_record(geo, f, byte, zoom, mask, base, &outline, &mut body)?;
            }
        }
        if !body.is_empty() {
            rows.push(LayerBody {
                layer: l,
                masks: m.clone(),
                body,
            });
        }
    }
    Ok(rows)
}

// ---------------------------------------------------------------------------------------------
// the site table

/// Length of the site table of [`site_table`], and what its guard entry adds.
const SITE_TABLE_LEN: usize = 316;
const GUARD_LEN: usize = 8;

/// The site table of a file without sites to show: one hidden site at (x, y).  `guard`: one more
/// entry after the end of the site list; on a card across 180 degrees the engine reads one entry
/// past the last one.
pub fn site_table(x: i32, y: i32, guard: bool) -> Vec<u8> {
    const SITE_X: usize = 186;
    let mut t: Vec<u8> = Vec::with_capacity(316);
    let head = |len: u32, typ: u16, w6: u16, stride: u16, count: u16, t: &mut Vec<u8>| {
        t.extend((12 + len).to_le_bytes());
        t.extend(typ.to_le_bytes());
        t.extend(w6.to_le_bytes());
        t.extend(stride.to_le_bytes());
        t.extend(count.to_le_bytes());
    };
    let u32s = |vals: &[u32], t: &mut Vec<u8>| {
        for v in vals {
            t.extend(v.to_le_bytes());
        }
    };
    let term = 0xffff_ffffu32;
    // header: u32 first, u32 1, u16 4, u16 count, then the 13 section offsets and TERM
    let mut offs: [u32; 13] = [
        0x44, 0x60, 0x6c, 0x82, 0x8e, 0x9e, 0xae, 0xca, 0xe4, 0x104, 0x114, 0x120, 0x12c,
    ];
    let more = if guard { GUARD_LEN as u32 } else { 0 };
    for o in &mut offs[7..] {
        *o += more;
    }
    u32s(&[0x44, 1], &mut t);
    t.extend(4u16.to_le_bytes());
    t.extend(13u16.to_le_bytes());
    u32s(&offs, &mut t);
    u32s(&[term], &mut t);
    // 2 languages: {u16 code 1, u32 -> tokens, u16 name offset}, "English"
    head(16, 2, 0, 8, 1, &mut t);
    t.extend(1u16.to_le_bytes());
    t.extend(offs[1].to_le_bytes());
    t.extend(20u16.to_le_bytes());
    t.extend(b"English\0");
    head(0, 3, 1, 2, 0, &mut t); // 3 tokens (empty)
                                 // 4 graphic modes: mode 1 -> section 5
    head(10, 4, 0, 8, 1, &mut t);
    t.extend(1u16.to_le_bytes());
    t.extend(offs[3].to_le_bytes());
    u32s(&[term], &mut t);
    head(0, 5, 1, 74, 0, &mut t); // 5 icons (empty)
    head(4, 6, 0, 6, 0, &mut t);
    u32s(&[term], &mut t);
    head(4, 7, 0, 6, 0, &mut t);
    u32s(&[term], &mut t);
    // 8 sites by x: {i32 x, i32 y, u32 -> site record}
    head(16 + more, 8, 0, 12, 1, &mut t);
    debug_assert_eq!(t.len(), SITE_X);
    t.extend(x.to_le_bytes());
    t.extend(y.to_le_bytes());
    u32s(&[12, term], &mut t);
    if guard {
        u32s(&[0x7fff_ffff; 2], &mut t);
    }
    // 9 sites by name: {u32 name offset, u32 0, u32 -> own record}, the empty name
    head(14, 9, 0, 12, 1, &mut t);
    u32s(&[24, 0, 12], &mut t);
    t.extend([0, 0]);
    // 10 site records: {u32 -> qualifier, u32 -> by x, u32 -> by name}, qualifier record
    head(20, 10, 0, 12, 1, &mut t);
    u32s(&[24, 12, 12], &mut t);
    t.extend(0x20u16.to_le_bytes());
    t.extend([0; 6]);
    head(4, 11, 0, 4, 0, &mut t);
    u32s(&[term], &mut t);
    head(0, 12, 0, 8, 0, &mut t);
    head(0, 13, 0, 6, 0, &mut t);
    head(4, 14, 0, 6, 0, &mut t);
    u32s(&[term], &mut t);
    t
}

// ---------------------------------------------------------------------------------------------
// the file

/// The default title (string id 11): the corners of the data, south west - north east.
fn coverage_text(e: (i64, i64, i64, i64)) -> String {
    let deg = |v: f64, pos: char, neg: char| {
        let t = format!("{:.2}", v.abs());
        let side = if v < 0.0 && t != "0.00" { neg } else { pos };
        format!("{t}{side}")
    };
    let (w, s) = world_to_lonlat(e.0 as f64, e.1 as f64);
    let (o, n) = world_to_lonlat(e.2 as f64, e.3 as f64);
    format!(
        "{} {} - {} {}",
        deg(s, 'N', 'S'),
        deg(w, 'E', 'W'),
        deg(n, 'N', 'S'),
        deg(o, 'E', 'W')
    )
}

/// The product id of a chart file, from its name and date.
fn product_id(name: &str, date: &str) -> u32 {
    let mut b = latin1(name);
    b.push(0);
    b.extend(date.as_bytes());
    0xE000_0000 | (seal::crc32(&b) >> 4)
}

/// The production time stamp of the header: HH MM DD MM YY of `date` (`YYYYMMDDHHMMSS..`, digits) as
/// one decimal number.
fn time_stamp(date: &str) -> Result<u32, WriteError> {
    let d = date;
    let text = [&d[8..10], &d[10..12], &d[6..8], &d[4..6], &d[2..4]].concat();
    text.parse()
        .or_else(|_| err(format!("no time stamp from the date {date:?}")))
}

/// The header record's value with the fields the seal does not set.
fn header(
    o: &WriteOptions,
    name: &str,
    extent: (i64, i64, i64, i64),
    sonar: bool,
) -> Result<Vec<u8>, WriteError> {
    let mut h = vec![0u8; 0xFE];
    h[0..4].copy_from_slice(&MAGIC.to_le_bytes());
    let format = if sonar { FORMAT_SONAR } else { FORMAT };
    h[4..6].copy_from_slice(&format.to_le_bytes());
    let d = format!("{}01", o.date);
    if d.len() != 16 || !d.bytes().all(|c| c.is_ascii_digit()) {
        return err(format!("date must be YYYYMMDDHHMMSS, got {:?}", o.date));
    }
    // string ids of the chart information (type, name, title, producer, address), edition 1
    h[0x05..0x07].copy_from_slice(&9u16.to_le_bytes());
    h[0x07..0x0b].copy_from_slice(&product_id(name, &o.date).to_le_bytes());
    for (k, v) in [10u16, 11, 1, 1, 12, 13, 0x8001].iter().enumerate() {
        h[0x0b + 2 * k..0x0d + 2 * k].copy_from_slice(&v.to_le_bytes());
    }
    h[0x19..0x29].copy_from_slice(d.as_bytes());
    for (k, c) in [extent.0, extent.1, extent.2, extent.3].iter().enumerate() {
        let v = i32::try_from(*c).or_else(|_| err("extent outside i32"))?;
        h[0x29 + 4 * k..0x2d + 4 * k].copy_from_slice(&v.to_le_bytes());
    }
    // production time and expiry (all ones = none), both under the header mask
    h[0x80..0x84].copy_from_slice(&(time_stamp(&d)? ^ HEADER_MASK).to_le_bytes());
    h[0x84..0x88].copy_from_slice(&(u32::MAX ^ HEADER_MASK).to_le_bytes());
    Ok(h)
}

/// The extent of the layout in whole units, rounded outward: the corners of direction arrows are
/// not on the integer grid.
fn int_extent(e: (f64, f64, f64, f64)) -> Result<(i64, i64, i64, i64), WriteError> {
    let mut v = [0i64; 4];
    for (k, c) in [e.0, e.1, e.2, e.3].into_iter().enumerate() {
        if !c.is_finite() {
            return err(format!("extent {e:?} is not finite"));
        }
        v[k] = if k < 2 { c.floor() } else { c.ceil() } as i64;
    }
    Ok((v[0], v[1], v[2], v[3]))
}

/// One chart file image of the blocks `blocks` (indices into `lay.blocks`), checked
/// ([`check_image`]) and sealed.  `name` is string id 10, the cell name.
pub fn build_file(
    lay: &CardLayout,
    blocks: &[usize],
    name: &str,
    o: &WriteOptions,
) -> Result<Vec<u8>, WriteError> {
    let (mut img, first, last) = build_unsealed(lay, blocks, name, o)?;
    check_image(&img).map_err(|e| WriteError(format!("self-check of the written file: {e}")))?;
    seal::seal_with(&mut img, first, last, HEADER_MASK, &o.seal_key, &o.seal_mix)
        .map_err(|e| WriteError(format!("seal: {e:?}")))?;
    Ok(img)
}

/// The image before the seal -> (image, first and last byte of the block header range).
pub fn build_unsealed(
    lay: &CardLayout,
    blocks: &[usize],
    name: &str,
    o: &WriteOptions,
) -> Result<(Vec<u8>, usize, usize), WriteError> {
    let blks: Vec<&Block> = blocks.iter().map(|&k| &lay.blocks[k]).collect();
    let n = blks.len();
    if n == 0 {
        return err("a file without blocks");
    }
    let extent = int_extent(lay.extent)?;
    let title = match &o.title {
        Some(t) => t.clone(),
        None => coverage_text(dateline::stored_extent(extent)),
    };
    // ---- strings: ids 9..18 the chart information, then the labels in chunks of 10
    let info: [(i64, &str); 10] = [
        (9, TYPE_NAME),
        (10, name),
        (11, &title),
        (12, &o.producer),
        (13, ""),
        (14, ""),
        (15, ""),
        (16, ""),
        (17, ""),
        (18, ""),
    ];
    let mut strings = Vec::new();
    msg(0x8070, &string_chunk(&info), &mut strings);
    let labels: Vec<(i64, &str)> = lay
        .strings
        .iter()
        .filter(|(id, _)| !(9..=18).contains(*id))
        .map(|(id, s)| (*id, s.as_str()))
        .collect();
    for chunk in labels.chunks(10) {
        let c = string_chunk(chunk);
        msg(
            if c.len() >= 0x100 { 0x8070 } else { 0x8030 },
            &c,
            &mut strings,
        );
    }
    // ---- the fixed part in front of the strings: header, block offsets, language, site table
    let head_len = 4 + 0xFE + (4 + 4 * n) + (3 + 7) + (3 + 4) + TERM.len();
    if 4 * n >= 0x10000 {
        return err(format!("{n} blocks in one file"));
    }
    let str_off = head_len;
    let geo0 = str_off + strings.len() + TERM.len();

    // ---- pass 1: the records fill the geometry streams, which fixes their offsets
    let masks: Vec<Vec<BTreeMap<u8, Mask>>> = blks
        .iter()
        .map(|b| block_masks(b))
        .collect::<Result<_, _>>()?;
    let mut geos: Vec<Geo> = blks.iter().map(|b| Geo::new(b)).collect();
    for ((b, m), g) in blks.iter().zip(&masks).zip(geos.iter_mut()) {
        block_body(b, m, g, 0)?;
    }
    let mut off34 = Vec::with_capacity(n);
    let mut p = geo0;
    for g in &geos {
        off34.push(p);
        p += g.message_len();
    }
    let off11 = p + TERM.len();
    // ---- pass 2: the records with the real geometry offsets
    let mut bodies = Vec::with_capacity(n);
    for (k, ((b, m), g)) in blks.iter().zip(&masks).zip(geos.iter_mut()).enumerate() {
        bodies.push(block_body(b, m, g, off34[k] + 6 + 24)?);
    }
    // ---- offsets of the directories and the layer data
    let dir0 = off11 + n * HDR_LEN + TERM.len();
    let mut p = dir0;
    let mut dir_off = Vec::with_capacity(n);
    let mut feat_off: Vec<Vec<usize>> = Vec::with_capacity(n);
    for rows in &bodies {
        dir_off.push(p);
        let mut probe = Vec::new();
        for r in rows {
            directory_record(r.layer, 0, 0, &r.masks, &mut probe);
        }
        p += probe.len() + TERM.len();
        let mut offs = Vec::with_capacity(rows.len());
        for r in rows {
            offs.push(p);
            p += r.body.len() + TERM.len();
        }
        feat_off.push(offs);
    }
    let bp_off = p;
    let fits = |v: usize| u32::try_from(v).or_else(|_| err("file larger than 4 GiB"));
    fits(bp_off)?;

    // ---- the image
    let guard = lay.blocks.iter().any(|b| dateline::wraps(b.plan.bbox));
    let centre = (
        (extent.0 + extent.2).div_euclid(2),
        (extent.1 + extent.3).div_euclid(2),
    );
    let mut img = Vec::with_capacity(bp_off + 316);
    msg(
        0x8050,
        &header(o, name, dateline::stored_extent(extent), lay.sonar)?,
        &mut img,
    );
    let offs11: Vec<u8> = (0..n)
        .flat_map(|k| ((off11 + HDR_LEN * k) as u32).to_le_bytes())
        .collect();
    msg(0x8044, &offs11, &mut img);
    let mut lang = b"EN\0".to_vec();
    lang.extend((str_off as u32).to_le_bytes());
    msg(0x8005, &lang, &mut img);
    msg(0x8006, &(bp_off as u32).to_le_bytes(), &mut img);
    img.extend(TERM);
    debug_assert_eq!(img.len(), str_off);
    img.extend(&strings);
    img.extend(TERM);
    for g in &geos {
        g.message(&mut img);
    }
    img.extend(TERM);
    debug_assert_eq!(img.len(), off11);
    for (k, b) in blks.iter().enumerate() {
        let (x0, y0, x1, y1) = b.plan.bbox;
        let mut v = Vec::with_capacity(52);
        v.extend((BLOCK_ID + k as u32).to_le_bytes());
        for c in [wrap(x0), y0, wrap(x1), y1] {
            v.extend((c as i32).to_le_bytes());
        }
        let words = [
            BLOCK_ID + n as u32,
            b.plan.a as u32,
            b.plan.a as u32,
            BLOCK_ID,
            (b.plan.band.zmin & 0xffff) as u32,
            (b.plan.band.zmax & 0xffff) as u32,
            off34[k] as u32,
            dir_off[k] as u32,
        ];
        for w in words {
            v.extend(w.to_le_bytes());
        }
        rec_msg(0x11, &v, &mut img);
    }
    img.extend(TERM);
    debug_assert_eq!(img.len(), dir0);
    for (k, rows) in bodies.iter().enumerate() {
        for (r, &first) in rows.iter().zip(&feat_off[k]) {
            let f7 = match r.layer.f7 {
                Some(v) => v as u32,
                None => off34[k] as u32,
            };
            directory_record(r.layer, first, f7, &r.masks, &mut img);
        }
        img.extend(TERM);
        for r in rows {
            img.extend(&r.body);
            img.extend(TERM);
        }
    }
    debug_assert_eq!(img.len(), bp_off);
    img.extend(site_table(wrap(centre.0) as i32, centre.1 as i32, guard));
    Ok((img, off11, off11 + n * HDR_LEN - 1))
}

/// Every chart file of the layout: (file name, image).
pub fn build_files(
    lay: &CardLayout,
    o: &WriteOptions,
) -> Result<Vec<(String, Vec<u8>)>, WriteError> {
    let mut out = Vec::new();
    for f in &lay.files {
        out.push((f.name.clone(), build_file(lay, &f.blocks, &f.cell, o)?));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// the structural self-check

/// One message: (offset, tag, value start, value end).
fn read_msg(img: &[u8], p: usize) -> Result<(u16, usize, usize), String> {
    let rd = |a: usize, n: usize| -> Result<u64, String> {
        let b = img
            .get(a..a + n)
            .ok_or_else(|| format!("message at {p} runs past the end"))?;
        let mut v = [0u8; 8];
        v[..n].copy_from_slice(b);
        Ok(u64::from_le_bytes(v))
    };
    let tag = rd(p, 2)? as u16;
    let (len, ls) = match tag & 0xC0 {
        0x00 => (rd(p + 2, 1)?, 1),
        0x40 => (rd(p + 2, 2)?, 2),
        _ => (rd(p + 2, 4)?, 4),
    };
    let vs = p + 2 + ls;
    let ve = vs + len as usize;
    if ve > img.len() {
        return Err(format!("message at {p} runs past the end"));
    }
    Ok((tag, vs, ve))
}

fn u32_at(b: &[u8], at: usize) -> Result<u32, String> {
    b.get(at..at + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| format!("field at {at} past the end"))
}

/// The record starts of a geometry stream.
fn geometry_starts(s: &[u8], base: usize) -> Result<Vec<usize>, String> {
    let mut out = Vec::new();
    let mut p = 0;
    while p < s.len() {
        out.push(base + p);
        p += 4;
        loop {
            let b = *s.get(p).ok_or("geometry record without end")?;
            p += 1;
            match b {
                0x00 => break,
                0x88 => p += 4,
                0x89 => p += 2,
                0x80..=0x8f => p += 1,
                _ if b & 0x0f == 0x08 => p += 1,
                _ => {}
            }
        }
    }
    if p != s.len() {
        return Err("geometry stream ends inside a record".into());
    }
    Ok(out)
}

/// The structural check of an unsealed image: framing, every offset the file holds, every
/// geometry reference, the site table offset.  Not a reader: it knows only what the writer
/// writes.
pub fn check_image(img: &[u8]) -> Result<(), String> {
    // the message chain up to the site table
    let (tag, _, ve) = read_msg(img, 0)?;
    if tag != 0x8050 || ve != 0x102 {
        return Err("no header record".into());
    }
    let (tag, vs, ve) = read_msg(img, ve)?;
    if tag != 0x8044 || (ve - vs) % 4 != 0 || ve == vs {
        return Err("no block offset record".into());
    }
    let n = (ve - vs) / 4;
    let offs11: Vec<usize> = (0..n)
        .map(|k| u32_at(img, vs + 4 * k).map(|v| v as usize))
        .collect::<Result<_, _>>()?;
    let (tag, vs, _) = read_msg(img, ve)?;
    if tag != 0x8005 || &img[vs..vs + 3] != b"EN\0" {
        return Err("no language record".into());
    }
    let str_off = u32_at(img, vs + 3)? as usize;
    let (tag, vs6, _) = read_msg(img, vs + 7)?;
    if tag != 0x8006 {
        return Err("no site table record".into());
    }
    let bp_off = u32_at(img, vs6)? as usize;
    let mut tags: HashMap<usize, (u16, usize, usize)> = HashMap::new();
    let mut order: Vec<usize> = Vec::new();
    let mut p = 0;
    while p < bp_off {
        let (tag, vs, ve) = read_msg(img, p)?;
        tags.insert(p, (tag, vs, ve));
        order.push(p);
        p = ve;
    }
    if p != bp_off {
        return Err(format!(
            "the messages end at {p}, the site table is at {bp_off}"
        ));
    }
    let table = img.len() - bp_off;
    if !(table == SITE_TABLE_LEN || table == SITE_TABLE_LEN + GUARD_LEN)
        || u32_at(img, bp_off)? != 0x44
    {
        return Err("bad site table".into());
    }
    let next = |q: usize| -> Option<usize> {
        let i = order.binary_search(&q).ok()?;
        order.get(i + 1).copied()
    };
    let code = |q: usize| tags.get(&q).map(|t| t.0 & 0x3f);
    if !matches!(tags.get(&str_off), Some((0x8070, _, _))) {
        return Err("the language record does not point at a string chunk".into());
    }
    for (k, &o11) in offs11.iter().enumerate() {
        let Some(&(t, vs, ve)) = tags.get(&o11) else {
            return Err(format!("block offset {k} is no record"));
        };
        if t != 0x8011 || ve - vs != 52 {
            return Err(format!("block offset {k} is no block header"));
        }
        let v = &img[vs..ve];
        let rect: Vec<u32> = (0..4)
            .map(|i| u32_at(v, 4 + 4 * i))
            .collect::<Result<_, _>>()?;
        let a = u32_at(v, 24)?;
        let off34 = u32_at(v, 44)? as usize;
        let off12 = u32_at(v, 48)? as usize;
        let Some(&(t34, gs, ge)) = tags.get(&off34) else {
            return Err(format!("block {k}: geometry offset is no record"));
        };
        if t34 != 0x80f4 || ge - gs < 24 {
            return Err(format!("block {k}: geometry offset is no geometry record"));
        }
        let g = &img[gs..ge];
        if u32_at(g, 0)? != a || u32_at(g, 4)? != a {
            return Err(format!("block {k}: grid of the geometry differs"));
        }
        for (i, r) in rect.iter().enumerate() {
            if u32_at(g, 8 + 4 * i)? != *r {
                return Err(format!("block {k}: rectangle of the geometry differs"));
            }
        }
        let starts = geometry_starts(&g[24..], gs + 24)?;
        let mut q = off12;
        let mut layers = 0;
        while code(q) == Some(0x12) {
            let (_, dvs, _) = tags[&q];
            let d = &img[dvs..];
            let typ = d[0];
            let first = u32_at(d, 3)? as usize;
            let f7 = u32_at(d, 7)? as usize;
            if typ & 3 != 0 && f7 != off34 {
                return Err(format!("block {k}: layer f7 is not the geometry offset"));
            }
            let mut r = first;
            let mut recs = 0;
            loop {
                let Some(&(t, rvs, rve)) = tags.get(&r) else {
                    return Err(format!("block {k}: layer data is no record"));
                };
                if t == 0x8000 {
                    break;
                }
                let c = t & 0x3f;
                let ok = if typ & 3 == 0 {
                    matches!(c, 0x28 | 0x2a | 0x2c | 0x2d)
                } else {
                    matches!(c, 0x18 | 0x20)
                };
                if !ok {
                    return Err(format!(
                        "block {k}: record code {c:#x} in a layer of type {typ:#x}"
                    ));
                }
                if matches!(c, 0x18 | 0x20) {
                    check_refs(&img[rvs..rve], lsize(t), c == 0x18, &starts)
                        .map_err(|e| format!("block {k}: record at {r}: {e}"))?;
                }
                recs += 1;
                r = next(r).ok_or("layer data without terminator")?;
            }
            if recs == 0 {
                return Err(format!("block {k}: empty layer"));
            }
            layers += 1;
            q = next(q).ok_or("directory without terminator")?;
        }
        if layers == 0 || tags.get(&q).map(|t| t.0) != Some(0x8000) {
            return Err(format!("block {k}: directory without layers or terminator"));
        }
    }
    Ok(())
}

/// The inner field size of a record: its length field size.
fn lsize(tag: u16) -> usize {
    match tag & 0xC0 {
        0x00 => 1,
        0x40 => 2,
        _ => 4,
    }
}

/// The references of an area / line record point at geometry record starts, and the record
/// ends where its fields end.
fn check_refs(v: &[u8], s: usize, area: bool, starts: &[usize]) -> Result<(), String> {
    let rd = |at: usize| -> Result<usize, String> {
        let b = v.get(at..at + s).ok_or("record too short")?;
        let mut w = [0u8; 8];
        w[..s].copy_from_slice(b);
        Ok(u64::from_le_bytes(w) as usize)
    };
    let mut p = 10;
    p += s + rd(p)?;
    let nrefs = rd(p)?;
    p += s;
    for i in 0..nrefs {
        let r = u32_at(v, p + 4 * i)? as usize & 0x3FFF_FFFF;
        if starts.binary_search(&r).is_err() {
            return Err(format!("ref {r} is no geometry record start"));
        }
    }
    p += 4 * nrefs;
    if area {
        if rd(p)? != 0 {
            return Err("second reference list not empty".into());
        }
        p += s;
    }
    if p != v.len() {
        return Err("record length differs from its fields".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_and_time_stamp() {
        let o = |title: Option<&str>| WriteOptions {
            date: "20260102123456".into(),
            title: title.map(str::to_string),
            ..Default::default()
        };
        let h = header(&o(None), "X", (0, 0, 1, 1), false).unwrap();
        // 12:34 on 02.01.26, no expiry
        assert_eq!(
            h[0x80..0x84],
            (1_234_020_126u32 ^ HEADER_MASK).to_le_bytes()
        );
        assert_eq!(h[0x84..0x88], (u32::MAX ^ HEADER_MASK).to_le_bytes());
        assert_eq!(time_stamp("20991231235959"), Ok(2_359_311_299));
        assert!(time_stamp("2026010212xx00").is_err());
    }

    #[test]
    fn labels_by_class() {
        assert_eq!(label_zoom("SEAARE", 0x6b), Some(0x6b));
        assert_eq!(label_zoom("RESARE", 0x06), Some(0x05));
        assert_eq!(label_zoom("RESARE", 0x23), Some(0x23));
        assert_eq!(label_zoom("RESARE", 0x67), None);
    }

    #[test]
    fn label_anchor_is_inside() {
        let ring = |p: &[(f64, f64)]| Part::new(p.to_vec());
        // a U: its centre lies between the arms
        let u = [ring(&[
            (0.0, 0.0),
            (100.0, 0.0),
            (100.0, 100.0),
            (80.0, 100.0),
            (80.0, 20.0),
            (10.0, 20.0),
            (10.0, 100.0),
            (0.0, 100.0),
            (0.0, 0.0),
        ])];
        let bb = (0.0, 0.0, 100.0, 100.0);
        assert_eq!(inside_anchor(&u, bb, 50.0, 50.0), (90.0, 50.0));
        assert_eq!(inside_anchor(&u, bb, 90.0, 50.0), (90.0, 50.0));
        // two parts above and below the centre line
        let sq = |y: f64| {
            ring(&[
                (0.0, y),
                (100.0, y),
                (100.0, y + 30.0),
                (0.0, y + 30.0),
                (0.0, y),
            ])
        };
        assert_eq!(
            inside_anchor(&[sq(0.0), sq(70.0)], bb, 50.0, 50.0),
            (50.0, 25.0)
        );
    }

    #[test]
    fn geometry_commands() {
        let mut out = Vec::new();
        let g = [
            (10, 10),
            (13, 8),
            (113, 9),
            (114, 109),
            (214, 200),
            (214, 200),
            (9000, 1),
        ];
        encode_record(&g, &mut out);
        assert_eq!(
            out,
            vec![
                10, 0, 10, 0,    // first point
                0x3e, // (3, -2)
                0x81, 100, // (100, 1)
                0x18, 100, // (1, 100)
                0x89, 100, 91, // (100, 91)
                0x88, 0x28, 0x23, 1, 0, // absolute (9000, 1)
                0x00
            ]
        );
    }

    #[test]
    fn site_table_layout() {
        // the reference writer's table for a site at (1000, -2000)
        let want =
            "440000000100000004000d0044000000600000006c000000820000008e0000009e000000ae000000\
                    ca000000e40000000401000014010000200100002c010000ffffffff1c00000002000000080001\
                    000100600000001400456e676c697368000c0000000300010002000000160000000400000008\
                    000100010082000000ffffffff0c000000050001004a000000100000000600000006000000ff\
                    ffffff100000000700000006000000ffffffff1c000000080000000c000100e803000030f8ff\
                    ff0c000000ffffffff1a000000090000000c00010018000000000000000c0000000000200000\
                    000a0000000c000100180000000c0000000c0000002000000000000000100000000b00000004\
                    000000ffffffff0c0000000c000000080000000c0000000d00000006000000100000000e0000\
                    0006000000ffffffff";
        let want: Vec<u8> = (0..want.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&want[i..i + 2], 16).unwrap())
            .collect();
        assert_eq!(site_table(1000, -2000, false), want);
    }

    #[test]
    fn length_fields() {
        let mut o = Vec::new();
        rec_msg(0x18, &[0; 255], &mut o);
        assert_eq!(&o[..3], &[0x18, 0x80, 255]);
        let mut o = Vec::new();
        rec_msg(0x18, &[0; 256], &mut o);
        assert_eq!(&o[..4], &[0x58, 0x80, 0, 1]);
        assert_eq!(field(256, 1), None);
        assert_eq!(field(256, 2), Some(vec![0, 1]));
    }

    #[test]
    fn depth_flags() {
        // cut toward the safe side: dries 1.3 m, 7.97 m deep is 7.9 m
        assert_eq!(flagged_depth(&Value::Float(-1.25)), Ok(0x3FF3));
        assert_eq!(flagged_depth(&Value::Float(7.97)), Ok(79));
        assert_eq!(flagged_depth(&Value::Float(1000.0)), Ok(0x43E8));
        assert_eq!(flagged_depth(&Value::Float(8191.0)), Ok(0x5FFF));
        assert_eq!(flagged_depth(&Value::Float(8192.0)), Ok(0x8000 | 819));
        assert_eq!(flagged_depth(&Value::Float(10935.0)), Ok(0x8000 | 1093));
        assert!(flagged_depth(&Value::Null).is_err());
    }
}
