// SPDX-License-Identifier: AGPL-3.0-or-later
//! Picture tiles in WebMercator: MBTiles files, PMTiles files (version 3) and directories
//! `zoom/column/row.png`.
//!
//! [`Window::read`] gives any rectangle of the pixels of a zoom.  A zoom always means a world of
//! 256 * 2^zoom pixels: tiles of 512 px count one zoom finer.

use std::collections::{HashMap, VecDeque};
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::photogrid::{merc_lat, Bbox};
use crate::sqlite::Db;

const VECTOR: &str = "holds vector tiles; pictures (png, jpeg, webp) are needed";
/// The largest tile file, and the largest directory of a PMTiles file, that is read.
const MAX_BYTES: u64 = 64 << 20;

/// The order of the rows in a directory of tiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rows {
    /// from the north
    Xyz,
    /// from the south
    Tms,
}

impl Rows {
    fn name(self) -> &'static str {
        match self {
            Rows::Xyz => "xyz",
            Rows::Tms => "tms",
        }
    }
}

enum Kind {
    MbTiles(Mutex<Db>),
    PmTiles(Box<PmTiles>),
    Folder(Folder),
}

/// A set of picture tiles.
pub struct Source {
    /// the name of the file or directory
    pub name: String,
    pub attribution: String,
    /// the area the source says it covers
    pub bounds: Option<Bbox>,
    kind: Kind,
    /// pixels per side of a tile
    size: usize,
    /// the zooms of the source's own tiles
    own: (u32, u32),
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A picture of 4 bytes per pixel.
struct Rgba {
    w: usize,
    h: usize,
    data: Vec<u8>,
}

fn decode(data: &[u8]) -> Result<Rgba, String> {
    let (w, h, channels, px) = if data.starts_with(b"\x89PNG") {
        let mut d = png::Decoder::new(Cursor::new(data));
        d.set_transformations(png::Transformations::normalize_to_color8());
        let mut r = d.read_info().map_err(|e| e.to_string())?;
        check_size(r.info().width as usize, r.info().height as usize)?;
        let mut px = vec![0; r.output_buffer_size().ok_or("it is too large")?];
        let i = r.next_frame(&mut px).map_err(|e| e.to_string())?;
        px.truncate(i.buffer_size());
        (
            i.width as usize,
            i.height as usize,
            i.color_type.samples(),
            px,
        )
    } else if data.starts_with(b"\xff\xd8") {
        use zune_jpeg::zune_core::{colorspace::ColorSpace, options::DecoderOptions};
        let o = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
        let mut d = zune_jpeg::JpegDecoder::new_with_options(Cursor::new(data), o);
        d.decode_headers().map_err(|e| e.to_string())?;
        let (w, h) = d.dimensions().ok_or("it has no size")?;
        check_size(w, h)?;
        (w, h, 3, d.decode().map_err(|e| e.to_string())?)
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        let mut d = image_webp::WebPDecoder::new(Cursor::new(data)).map_err(|e| e.to_string())?;
        let (w, h) = d.dimensions();
        check_size(w as usize, h as usize)?;
        let mut px = vec![0; d.output_buffer_size().ok_or("it is too large")?];
        d.read_image(&mut px).map_err(|e| e.to_string())?;
        (
            w as usize,
            h as usize,
            if d.has_alpha() { 4 } else { 3 },
            px,
        )
    } else {
        return Err("it is neither PNG nor JPEG nor WebP".into());
    };
    if px.len() != w * h * channels {
        return Err("it is cut off".into());
    }
    let data = match channels {
        4 => px,
        3 => px
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        2 => px
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        _ => px.iter().flat_map(|&p| [p, p, p, 255]).collect(),
    };
    Ok(Rgba { w, h, data })
}

fn check_size(w: usize, h: usize) -> Result<(), String> {
    if w != h || !(w == 256 || w == 512) {
        return Err(format!(
            "it has {w} x {h} px, only 256 and 512 are possible"
        ));
    }
    Ok(())
}

impl Source {
    /// Opens a file or a directory.  `rows`: the order of the rows in a directory, if it is known.
    pub fn open(path: &Path, rows: Option<Rows>) -> Result<Source, String> {
        let name = path
            .canonicalize()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| path.display().to_string());
        let io = |e: std::io::Error| format!("{}: {e}", path.display());
        let meta = std::fs::metadata(path).map_err(io)?;
        let made = if meta.is_dir() {
            Folder::open(path, rows)
        } else {
            let mut head = Vec::new();
            let f = std::fs::File::open(path).map_err(io)?;
            f.take(16).read_to_end(&mut head).map_err(io)?;
            if head.starts_with(b"SQLite format 3") {
                open_mbtiles(path)
            } else if head.starts_with(b"PM") {
                PmTiles::open(path)
            } else {
                Err("is neither an MBTiles nor a PMTiles file nor a directory of tiles".into())
            }
        };
        let (kind, own, bounds, attribution) = made.map_err(|e| format!("{name} {e}"))?;
        let mut s = Source {
            name,
            attribution,
            bounds,
            kind,
            size: 256,
            own,
        };
        s.size = s.probe()?;
        Ok(s)
    }

    /// The first and last zoom of the source.
    pub fn zooms(&self) -> (u32, u32) {
        let d = u32::from(self.size == 512);
        (self.own.0 + d, self.own.1 + d)
    }

    /// The size of one of the tiles.
    fn probe(&self) -> Result<usize, String> {
        let first = match &self.kind {
            Kind::MbTiles(db) => lock(db)
                .rows("SELECT tile_data FROM tiles LIMIT 1", &[], 1)
                .map_err(|e| self.damaged(&e))?
                .pop()
                .and_then(|mut r| r.pop().flatten()),
            Kind::PmTiles(p) => p.first().map_err(|e| self.damaged(&e))?,
            Kind::Folder(f) => f.first().map_err(|e| self.damaged(&e))?,
        };
        let first = first.ok_or_else(|| format!("{} has no tiles", self.name))?;
        let im =
            decode(&first).map_err(|e| format!("{}: a tile cannot be read: {e}", self.name))?;
        Ok(im.w)
    }

    fn damaged(&self, e: &str) -> String {
        format!("{}: damaged file ({e})", self.name)
    }

    /// Looks at the area that is wanted: an unknown order of the rows of a directory follows from it.
    pub fn locate(&mut self, b: &Bbox) -> Result<(), String> {
        let z = self.own.1;
        match &mut self.kind {
            Kind::Folder(f) => f.locate(z, b).map_err(|e| format!("{} {e}", self.name)),
            _ => Ok(()),
        }
    }

    /// The file of a tile, `y` from the north.
    fn data(&self, z: u32, x: i64, y: i64) -> Result<Option<Vec<u8>>, String> {
        let south = (1i64 << z) - 1 - y;
        let got = match &self.kind {
            Kind::MbTiles(db) => lock(db)
                .rows(
                    "SELECT tile_data FROM tiles WHERE zoom_level=? AND tile_column=? AND tile_row=?",
                    &[i64::from(z), x, south],
                    1,
                )
                .map(|mut r| r.pop().and_then(|mut r| r.pop().flatten())),
            Kind::PmTiles(p) => p.data(z, x as u64, y as u64),
            Kind::Folder(f) => f.data(z, x, if f.rows == Some(Rows::Tms) { south } else { y }),
        };
        // an empty file stands for a tile without a picture
        got.map(|d| d.filter(|d| !d.is_empty()))
            .map_err(|e| self.damaged(&e))
    }

    fn tile(&self, z: u32, x: i64, y: i64) -> Result<Option<Rgba>, String> {
        let Some(d) = self.data(z, x, y)? else {
            return Ok(None);
        };
        let im = decode(&d)
            .and_then(|im| match im.w {
                w if w == self.size => Ok(im),
                w => Err(format!("it has {w} px, another one {}", self.size)),
            })
            .map_err(|e| format!("{}: tile {z}/{x}/{y} cannot be read: {e}", self.name))?;
        debug_assert_eq!(im.w, im.h);
        Ok(Some(im))
    }
}

/// So many bytes of unpacked tiles are kept for the next reads.
const CACHE: usize = 48 << 20;

/// Reads rectangles of a source; every thread has its own.
pub struct Window<'s> {
    src: &'s Source,
    cache: HashMap<(u32, i64, i64), Option<Rc<Rgba>>>,
    order: VecDeque<(u32, i64, i64)>,
}

impl<'s> Window<'s> {
    pub fn new(src: &'s Source) -> Self {
        Window {
            src,
            cache: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn tile(&mut self, k: (u32, i64, i64)) -> Result<Option<Rc<Rgba>>, String> {
        if let Some(t) = self.cache.get(&k) {
            return Ok(t.clone());
        }
        let t = self.src.tile(k.0, k.1, k.2)?.map(Rc::new);
        self.cache.insert(k, t.clone());
        self.order.push_back(k);
        while self.order.len() > CACHE / (4 * self.src.size * self.src.size) {
            if let Some(old) = self.order.pop_front() {
                self.cache.remove(&old);
            }
        }
        Ok(t)
    }

    /// The pixels from (x0, y0) up to (x1, y1) of a zoom, y down from the north, 4 bytes each;
    /// None when there is no tile at all.  Places without a tile are transparent.
    pub fn read(
        &mut self,
        zoom: u32,
        (x0, y0, x1, y1): (i64, i64, i64, i64),
    ) -> Result<Option<Vec<u8>>, String> {
        let s = self.src.size as i64;
        let z = zoom - u32::from(s == 512);
        let last = (1i64 << z) - 1;
        let w = (x1 - x0) as usize;
        let mut out = None;
        for ty in y0.div_euclid(s).max(0)..=(y1 - 1).div_euclid(s).min(last) {
            for tx in x0.div_euclid(s).max(0)..=(x1 - 1).div_euclid(s).min(last) {
                let Some(t) = self.tile((z, tx, ty))? else {
                    continue;
                };
                let out = out.get_or_insert_with(|| vec![0u8; 4 * w * (y1 - y0) as usize]);
                let (a, c) = (x0.max(tx * s), x1.min(tx * s + s));
                let n = 4 * (c - a) as usize;
                for y in y0.max(ty * s)..y1.min(ty * s + s) {
                    let from = 4 * ((y - ty * s) * s + a - tx * s) as usize;
                    let to = 4 * ((y - y0) as usize * w + (a - x0) as usize);
                    out[to..to + n].copy_from_slice(&t.data[from..from + n]);
                }
            }
        }
        Ok(out)
    }
}

type Opened = (Kind, (u32, u32), Option<Bbox>, String);

fn open_mbtiles(path: &Path) -> Result<Opened, String> {
    let bad = |e: String| format!("is not a readable MBTiles file ({e})");
    let mut db = Db::open(path).map_err(bad)?;
    let text =
        |v: &Option<Vec<u8>>| String::from_utf8_lossy(v.as_deref().unwrap_or(b"")).into_owned();
    let meta: HashMap<String, String> = db
        .rows("SELECT name, value FROM metadata", &[], 10_000)
        .map_err(bad)?
        .iter()
        .map(|r| (text(&r[0]), text(&r[1])))
        .collect();
    let get = |k: &str| meta.get(k).map_or("", String::as_str);
    if ["pbf", "mvt"].contains(&get("format").to_lowercase().as_str()) {
        return Err(VECTOR.into());
    }
    let zooms = db
        .rows("SELECT min(zoom_level), max(zoom_level) FROM tiles", &[], 1)
        .map_err(bad)?;
    let z: Vec<u32> = zooms[0]
        .iter()
        .filter_map(|v| text(v).parse().ok())
        .collect();
    let [lo, hi] = z[..] else {
        return Err("has no tiles".into());
    };
    if hi > MAX_ZOOM {
        return Err(bad(format!("zoom {hi}")));
    }
    let b: Vec<f64> = get("bounds")
        .split(',')
        .filter_map(|v| v.trim().parse().ok())
        .collect();
    Ok((
        Kind::MbTiles(Mutex::new(db)),
        (lo, hi),
        b.try_into().ok(),
        get("attribution").to_string(),
    ))
}

const MAX_ZOOM: u32 = 26;

/// An entry of a directory of a PMTiles file; `run` 0: it leads to another directory.
#[derive(Clone, Copy)]
struct Entry {
    id: u64,
    offset: u64,
    len: u64,
    run: u64,
}

struct PmTiles {
    file: Mutex<std::fs::File>,
    root: Arc<Vec<Entry>>,
    leaf_at: u64,
    tiles_at: u64,
    /// directories and tiles are packed with gzip
    packed: (bool, bool),
    leaves: Mutex<HashMap<u64, Arc<Vec<Entry>>>>,
}

fn unpack(b: Vec<u8>, packed: bool) -> Result<Vec<u8>, String> {
    if !packed {
        return Ok(b);
    }
    let mut out = Vec::new();
    flate2::read::MultiGzDecoder::new(&b[..])
        .take(MAX_BYTES)
        .read_to_end(&mut out)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// The number of a tile: all tiles of the coarser zooms, then its place on the Hilbert curve.
fn tile_id(z: u32, mut x: u64, mut y: u64) -> u64 {
    let mut d = ((1u64 << (2 * z)) - 1) / 3;
    let mut s = (1u64 << z) >> 1;
    while s > 0 {
        let (rx, ry) = (u64::from(x & s > 0), u64::from(y & s > 0));
        d += s * s * ((3 * rx) ^ ry);
        if ry == 0 {
            if rx == 1 {
                x = s - 1 - (x & (s - 1));
                y = s - 1 - (y & (s - 1));
            }
            std::mem::swap(&mut x, &mut y);
        }
        s >>= 1;
    }
    d
}

fn directory(raw: &[u8]) -> Result<Vec<Entry>, String> {
    let mut at = 0;
    let mut number = || -> Result<u64, String> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = *raw.get(at).ok_or("a directory is cut off")?;
            at += 1;
            v |= u64::from(b & 127) << shift;
            if b < 128 {
                return Ok(v);
            }
        }
        Err("a number in a directory is too long".into())
    };
    let n = number()? as usize;
    if n > raw.len() {
        return Err("a directory is cut off".into());
    }
    let mut out = vec![
        Entry {
            id: 0,
            offset: 0,
            len: 0,
            run: 0
        };
        n
    ];
    let mut id = 0u64;
    for e in &mut out {
        id = id
            .checked_add(number()?)
            .ok_or("a tile number is too large")?;
        e.id = id;
    }
    for e in &mut out {
        e.run = number()?;
    }
    for e in &mut out {
        e.len = number()?;
    }
    for i in 0..n {
        let v = number()?;
        out[i].offset = match v {
            0 if i == 0 => return Err("a directory has no first offset".into()),
            0 => out[i - 1]
                .offset
                .checked_add(out[i - 1].len)
                .ok_or("an offset is too large")?,
            v => v - 1,
        };
    }
    Ok(out)
}

impl PmTiles {
    fn open(path: &Path) -> Result<Opened, String> {
        let broken = |e: String| format!("is damaged ({e})");
        let mut f = std::fs::File::open(path).map_err(|e| broken(e.to_string()))?;
        let mut h = Vec::new();
        (&mut f)
            .take(127)
            .read_to_end(&mut h)
            .map_err(|e| broken(e.to_string()))?;
        let version = if h.starts_with(b"PMTiles") {
            h.get(7).copied().unwrap_or(0)
        } else {
            2
        };
        if version != 3 {
            return Err(format!(
                "is PMTiles version {version} or older; version 3 is needed (`pmtiles convert` updates it)"
            ));
        }
        if h.len() < 127 {
            return Err(broken("the header is cut off".into()));
        }
        let long =
            |k: usize| u64::from_le_bytes(h[8 + 8 * k..16 + 8 * k].try_into().expect("8 bytes"));
        let (dirs, tiles, kind) = (h[97], h[98], h[99]);
        if kind == 1 {
            return Err(VECTOR.into());
        }
        if ![1, 2].contains(&dirs) || ![0, 1, 2].contains(&tiles) {
            return Err(
                "is packed with another method than gzip; `pmtiles convert` can change that".into(),
            );
        }
        let (lo, hi) = (u32::from(h[100]), u32::from(h[101]));
        if lo > hi || hi > MAX_ZOOM {
            return Err(broken(format!("zooms {lo} to {hi}")));
        }
        let deg = |k: usize| {
            let b = h[102 + 4 * k..106 + 4 * k].try_into().expect("4 bytes");
            f64::from(i32::from_le_bytes(b)) / 1e7
        };
        let mut p = PmTiles {
            file: Mutex::new(f),
            root: Arc::default(),
            leaf_at: long(4),
            tiles_at: long(6),
            packed: (dirs == 2, tiles == 2),
            leaves: Mutex::default(),
        };
        p.root = Arc::new(p.entries(long(0), long(1)).map_err(broken)?);
        let meta = p
            .bytes(long(2), long(3))
            .and_then(|b| unpack(b, p.packed.0))
            .map_err(broken)?;
        let meta: serde_json::Value = serde_json::from_slice(&meta).unwrap_or_default();
        let attribution = meta["attribution"].as_str().unwrap_or("").to_string();
        let bounds = [deg(0), deg(1), deg(2), deg(3)];
        Ok((
            Kind::PmTiles(Box::new(p)),
            (lo, hi),
            Some(bounds),
            attribution,
        ))
    }

    fn bytes(&self, at: u64, n: u64) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        let mut f = lock(&self.file);
        if n <= MAX_BYTES && f.seek(SeekFrom::Start(at)).is_ok() {
            (&mut *f)
                .take(n)
                .read_to_end(&mut out)
                .map_err(|e| e.to_string())?;
        }
        if out.len() as u64 != n {
            return Err(format!("{n} bytes at {at} are missing"));
        }
        Ok(out)
    }

    fn entries(&self, at: u64, n: u64) -> Result<Vec<Entry>, String> {
        directory(&unpack(self.bytes(at, n)?, self.packed.0)?)
    }

    fn leaf(&self, e: Entry) -> Result<Arc<Vec<Entry>>, String> {
        if let Some(d) = lock(&self.leaves).get(&e.offset) {
            return Ok(d.clone());
        }
        let d = Arc::new(self.entries(self.leaf_at.saturating_add(e.offset), e.len)?);
        lock(&self.leaves).insert(e.offset, d.clone());
        Ok(d)
    }

    fn picture(&self, e: Entry) -> Result<Vec<u8>, String> {
        let b = self.bytes(self.tiles_at.saturating_add(e.offset), e.len)?;
        unpack(b, self.packed.1)
    }

    /// The tile that `choose` finds in the directories.
    fn find(&self, choose: impl Fn(&[Entry]) -> Option<Entry>) -> Result<Option<Entry>, String> {
        let mut d = self.root.clone();
        for _ in 0..4 {
            match choose(&d) {
                None => return Ok(None),
                Some(e) if e.run > 0 => return Ok(Some(e)),
                Some(e) => d = self.leaf(e)?,
            }
        }
        Err("its directories are nested too deep".into())
    }

    fn data(&self, z: u32, x: u64, y: u64) -> Result<Option<Vec<u8>>, String> {
        let id = tile_id(z, x, y);
        let e = self.find(|d| d[..d.partition_point(|e| e.id <= id)].last().copied())?;
        match e {
            Some(e) if id - e.id < e.run => self.picture(e).map(Some),
            _ => Ok(None),
        }
    }

    fn first(&self) -> Result<Option<Vec<u8>>, String> {
        let e = self.find(|d| d.first().copied())?;
        e.map(|e| self.picture(e)).transpose()
    }
}

/// A directory `zoom/column/row.png`, as gdal2tiles, QGIS and MOBAC write it.
struct Folder {
    /// None until it is known
    rows: Option<Rows>,
    /// (zoom, column) -> row -> file
    columns: HashMap<(u32, i64), HashMap<i64, PathBuf>>,
}

const PICTURES: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

/// (number, path) of everything in a directory whose name is a number, its extension left out.
fn numbered(dir: &Path) -> Result<Vec<(i64, PathBuf)>, String> {
    let io = |e: std::io::Error| format!("cannot be read ({}: {e})", dir.display());
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).map_err(io)? {
        let p = e.map_err(io)?.path();
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        if !stem.is_empty() && stem.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(n) = stem.parse() {
                out.push((n, p));
            }
        }
    }
    out.sort();
    Ok(out)
}

impl Folder {
    fn open(path: &Path, rows: Option<Rows>) -> Result<Opened, String> {
        let mut columns = HashMap::new();
        let mut vector = false;
        let mut zooms = Vec::new();
        for (z, dir) in numbered(path)? {
            let Ok(z) = u32::try_from(z) else { continue };
            if z > MAX_ZOOM || !dir.is_dir() {
                continue;
            }
            let mut any = false;
            for (x, dir) in numbered(&dir)? {
                if !dir.is_dir() {
                    continue;
                }
                let mut c = HashMap::new();
                for (y, file) in numbered(&dir)? {
                    let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("");
                    let ext = ext.to_ascii_lowercase();
                    vector |= ext == "pbf" || ext == "mvt";
                    if PICTURES.contains(&ext.as_str()) {
                        c.insert(y, file);
                    }
                }
                any |= !c.is_empty();
                columns.insert((z, x), c);
            }
            if any {
                zooms.push(z);
            }
        }
        let Some(&hi) = zooms.last() else {
            return Err(if vector {
                VECTOR.into()
            } else {
                "has no tiles: folders zoom/column with row.png, .jpg or .webp are expected".into()
            });
        };
        // the zooms down to the first gap
        let mut lo = hi;
        while lo > 0 && zooms.contains(&(lo - 1)) {
            lo -= 1;
        }
        let (said, attribution) = Self::described(path)?;
        let f = Folder {
            rows: rows.or(said),
            columns,
        };
        Ok((Kind::Folder(f), (lo, hi), None, attribution))
    }

    /// The order of the rows and the attribution from the files beside the tiles.
    fn described(path: &Path) -> Result<(Option<Rows>, String), String> {
        let (mut rows, mut attribution) = (None, String::new());
        if let Ok(t) = std::fs::read_to_string(path.join("tilemapresource.xml")) {
            let set = t.split_once("<TileSets").map_or("", |(_, r)| r);
            let set = set.split('>').next().unwrap_or("");
            let profile = set
                .split_once("profile=")
                .and_then(|(_, v)| v.get(1..)?.split(['"', '\'']).next())
                .unwrap_or("");
            if !profile.is_empty() && !profile.contains("mercator") {
                return Err(format!(
                    "has the tile grid {profile:?}; WebMercator is needed (gdal2tiles.py --profile=mercator)"
                ));
            }
            rows = Some(Rows::Tms);
        }
        for n in ["metadata.json", "tile.json", "tilejson.json", "tiles.json"] {
            let t = std::fs::read(path.join(n)).unwrap_or_default();
            let j: serde_json::Value = serde_json::from_slice(&t).unwrap_or_default();
            if attribution.is_empty() {
                attribution = j["attribution"].as_str().unwrap_or("").to_string();
            }
            rows = rows.or(match j["scheme"].as_str() {
                Some("xyz") => Some(Rows::Xyz),
                Some("tms") => Some(Rows::Tms),
                _ => None,
            });
        }
        Ok((rows, attribution))
    }

    /// The wrong order shows the area mirrored at the equator, so usually only one of them has
    /// tiles there.
    fn locate(&mut self, z: u32, b: &Bbox) -> Result<(), String> {
        let last = (1i64 << z) - 1;
        let n = (1i64 << z) as f64;
        let col = |lon: f64| (((lon / 360.0 + 0.5) * n) as i64).clamp(0, last);
        let row = |lat: f64| ((merc_lat(lat, z) / 256.0) as i64).clamp(0, last);
        let (x0, x1, y0, y1) = (col(b[0]), col(b[2]), row(b[3]), row(b[1]));
        let (mut north, mut south) = (false, false);
        for ((cz, x), c) in &self.columns {
            if *cz == z && (x0..=x1).contains(x) {
                north |= c.keys().any(|y| (y0..=y1).contains(y));
                south |= c.keys().any(|y| (y0..=y1).contains(&(last - y)));
            }
        }
        match self.rows {
            None if north && south => Err(
                "has tiles for both orders of the rows in this area: say --rows xyz (from the \
                 north) or --rows tms (from the south)"
                    .into(),
            ),
            None => {
                self.rows = Some(if south { Rows::Tms } else { Rows::Xyz });
                Ok(())
            }
            Some(r) => {
                let (here, there, other) = match r {
                    Rows::Xyz => (north, south, Rows::Tms),
                    Rows::Tms => (south, north, Rows::Xyz),
                };
                if !here && there {
                    return Err(format!(
                        "has no tiles in the area with --rows {}, but with --rows {}",
                        r.name(),
                        other.name()
                    ));
                }
                Ok(())
            }
        }
    }

    fn data(&self, z: u32, x: i64, row: i64) -> Result<Option<Vec<u8>>, String> {
        match self.columns.get(&(z, x)).and_then(|c| c.get(&row)) {
            None => Ok(None),
            Some(p) => std::fs::read(p)
                .map(Some)
                .map_err(|e| format!("{}: {e}", p.display())),
        }
    }

    fn first(&self) -> Result<Option<Vec<u8>>, String> {
        let p = self.columns.values().flat_map(HashMap::values).min();
        p.map(|p| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display())))
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_numbers_of_the_specification() {
        let ids = [
            (0, 0, 0),
            (1, 0, 0),
            (1, 0, 1),
            (1, 1, 1),
            (1, 1, 0),
            (2, 0, 0),
        ];
        assert_eq!(ids.map(|(z, x, y)| tile_id(z, x, y)), [0, 1, 2, 3, 4, 5]);
        assert_eq!(tile_id(12, 3423, 1763), 19_078_479);
    }

    #[test]
    fn damaged_directories_are_errors() {
        // two entries: ids 5 and 7, runs 1 and 1, 10 and 20 bytes, offsets 0 and behind the first
        let good = [2, 5, 2, 1, 1, 10, 20, 1, 0];
        let d = directory(&good).unwrap();
        assert_eq!((d[1].id, d[1].offset, d[1].len), (7, 10, 20));
        for n in 0..good.len() {
            assert!(directory(&good[..n]).is_err(), "{n}");
        }
        assert!(directory(&[1, 5, 1, 10, 0]).is_err());
        assert!(directory(&[255; 20]).is_err());
    }

    #[test]
    fn a_tile_that_is_no_picture() {
        for d in [
            &b"x"[..],
            b"\x89PNG\r\n\x1a\n",
            b"\xff\xd8\xff",
            b"RIFF\0\0\0\0WEBP",
        ] {
            assert!(decode(d).is_err());
        }
    }
}
