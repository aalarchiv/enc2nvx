// SPDX-License-Identifier: AGPL-3.0-or-later
//! `enc2nvx raster`: a layer of the user's own satellite or aerial pictures on a card.
//!
//! The pictures are in `Navionic/Charts/topdown`, and `raster.jsn` / `raster.txt` in the card root
//! list the layers.  A plotter looks for pictures only in the index of a chart that it shows, a
//! file with the name of the chart: so every chart that meets the area of a layer gets one.  The
//! area of a chart is that noted in the report of its conversion; without the report it is the one in
//! the open part of its header, which is that of all charts converted together.  No chart is decoded or
//! changed.
//! `raster.jsn` holds the places of all pictures, so the index files can be made again at any
//! time: [`refresh`] does it after new charts came to the card.
//!
//! A card without charts gets a small chart that draws nothing and only carries the index.  It
//! goes as soon as there are real charts, which it would hide.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::encode::{build_files, WriteOptions};
use crate::photogrid::{self as grid, Bbox, Photo, World};
use crate::photos::{self, Made};
use crate::tiles::{Source, Window};
use crate::{dateline, ontop, outdir, par, photofile, seal};

pub const LIST: &str = "raster.jsn";
pub const TEXT: &str = "raster.txt";
const KEY_FILE: &str = "PHOTO.ck";
const DEFAULT_NAME: &str = "PHOTO";
const MAGIC: [u8; 4] = [0xab, 0x73, 0x12, 0x08];
/// Each thread holds a picture of up to 4096 x 4096 px: more of them need too much memory.
const MAX_THREADS: usize = 8;
pub const HINT: &str =
    "switch the photo overlay on in the chart menu of the plotter; the card cannot do it";
/// Areas whose pictures a plotter has in its own memory; it prefers those.
const BUILT_IN: [(&str, Bbox); 2] = [
    ("San Francisco", [-122.633, 37.309, -122.044, 38.244]),
    ("Oslofjord", [9.897, 59.222, 11.516, 60.116]),
];

pub struct Options {
    pub bbox: Option<Bbox>,
    pub levels: Vec<u32>,
    pub name: Option<String>,
    pub attribution: Option<String>,
    pub max_mb: f64,
    pub overwrite: bool,
    /// YYYYMMDDHHMMSS
    pub date: String,
    pub seal_key: Vec<u8>,
    pub seal_mix: [u8; 4],
}

/// A layer as `raster.jsn` holds it.
#[derive(Clone)]
struct Layer {
    source: String,
    attribution: String,
    bbox: Bbox,
    photos: Vec<Photo>,
    tiles: usize,
    bytes: u64,
    coverage: f64,
    /// the charts with an index, as `NAME` or `FOLDER/NAME`
    cells: Vec<String>,
    /// the layer has its own small chart, called like the layer
    small: bool,
    time: String,
}

type Layers = BTreeMap<String, Layer>;

fn charts(out: &Path) -> PathBuf {
    outdir::charts_dir(out)
}

fn read_layers(out: &Path) -> Result<Layers, String> {
    let path = out.join(LIST);
    let text = match std::fs::read(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Layers::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let parsed = || -> Option<Layers> {
        let j: Value = serde_json::from_slice(&text).ok()?;
        let mut all = Layers::new();
        for (name, y) in j["layers"].as_object()? {
            let text = |k: &str| y[k].as_str().map(str::to_string);
            let list = |k: &str| -> Option<Vec<String>> {
                let l = y[k].as_array()?.iter();
                l.map(|v| v.as_str().map(str::to_string)).collect()
            };
            let mut photos = Vec::new();
            for p in y["photos"].as_array()? {
                let n = |k: usize| p[k].as_i64();
                let stem = p[0].as_str()?;
                // the names become paths: nothing but a name may be in them
                if stem.len() != 8 || !stem.bytes().all(|b| b.is_ascii_alphanumeric()) {
                    return None;
                }
                photos.push(Photo {
                    stem: stem.to_string(),
                    level: u32::try_from(n(1)?).ok()?,
                    x0: n(2)?,
                    y0: n(3)?,
                    x1: n(4)?,
                    y1: n(5)?,
                    width: usize::try_from(n(6)?).ok()?,
                    height: usize::try_from(n(7)?).ok()?,
                });
            }
            let bbox: Vec<f64> = y["bbox"]
                .as_array()?
                .iter()
                .filter_map(Value::as_f64)
                .collect();
            let cells = list("cells")?;
            let plain =
                |c: &String| !c.contains(['\\', ':']) && !c.contains("..") && !c.starts_with('/');
            if !cells.iter().all(plain) || !is_name(name) || photos.is_empty() {
                return None;
            }
            all.insert(
                name.clone(),
                Layer {
                    source: text("source")?,
                    attribution: text("attribution")?,
                    bbox: bbox.try_into().ok()?,
                    photos,
                    tiles: y["tiles"].as_u64()? as usize,
                    bytes: y["bytes"].as_u64()?,
                    coverage: y["coverage"].as_f64()?,
                    cells,
                    small: y["small"].as_bool()?,
                    time: text("time")?,
                },
            );
        }
        Some(all)
    };
    parsed().ok_or_else(|| {
        format!(
            "{} is damaged or was written by another program: this card takes no pictures",
            path.display()
        )
    })
}

fn levels_of(photos: &[Photo]) -> Vec<u32> {
    let all: BTreeSet<u32> = photos.iter().map(|p| p.level).collect();
    all.into_iter().collect()
}

fn list_files(out: &Path, layers: &Layers) -> [(PathBuf, Vec<u8>); 2] {
    let mut j = serde_json::Map::new();
    let mut t = format!(
        "Picture layers of this card (enc2nvx raster)\n\nOn the plotter: {HINT}.\n\
         NOT FOR NAVIGATION.\n"
    );
    for (name, y) in layers {
        let photos: Vec<Value> = y
            .photos
            .iter()
            .map(|p| json!([p.stem, p.level, p.x0, p.y0, p.x1, p.y1, p.width, p.height]))
            .collect();
        let files: Vec<String> = y.photos.iter().map(file_name).collect();
        let levels = levels_of(&y.photos);
        j.insert(
            name.clone(),
            json!({"source": y.source, "attribution": y.attribution, "bbox": y.bbox,
                   "levels": levels, "files": files, "tiles": y.tiles, "bytes": y.bytes,
                   "coverage": y.coverage, "cells": y.cells, "small": y.small, "time": y.time,
                   "photos": photos}),
        );
        let credit = if y.attribution.is_empty() {
            "none given"
        } else {
            &y.attribution
        };
        let join = |v: Vec<String>| v.join(" ");
        t += &format!(
            "\n{name}: {}\n  attribution: {credit}\n  area {} (west south east north), levels {}\n  \
             {} files, {} tiles, {} bytes, {:.1} % of the area has pictures\n  charts: {}\n  made {}\n",
            y.source,
            join(y.bbox.iter().map(f64::to_string).collect()),
            join(levels.iter().map(u32::to_string).collect()),
            files.len(),
            y.tiles,
            y.bytes,
            y.coverage,
            if y.cells.is_empty() { "none in the area".into() } else { y.cells.join(" ") },
            y.time
        );
    }
    let j = json!({"program": format!("enc2nvx {}", crate::VERSION), "layers": j});
    [
        (out.join(LIST), (j.to_string() + "\n").into_bytes()),
        (out.join(TEXT), t.into_bytes()),
    ]
}

fn file_name(p: &Photo) -> String {
    format!("{}.TPG", p.stem)
}

/// An area in world units with the finest view level at which a chart draws it.
type Area = (i64, World);

/// A chart file of the card: its name as in [`Layer::cells`] and what it covers.
struct Chart {
    cell: String,
    areas: Vec<Area>,
}

/// The coarsest view level at which pictures of these levels are drawn, one more because a plotter
/// rounds.  Charts that begin at a coarser one need no index.
fn coarsest(levels: impl Iterator<Item = u32>) -> i64 {
    i64::from(levels.max().unwrap_or(0) + 1).max(6)
}

impl Chart {
    fn meets(&self, b: &World, limit: i64) -> bool {
        // an area at the date line may go on beyond 180 degrees
        let turn = dateline::TURN as f64;
        let meets = |e: &World| {
            let x = [-turn, 0.0, turn];
            let wide = x.iter().any(|t| e[0] + t < b[2] && e[2] + t > b[0]);
            wide && e[1] < b[3] && e[3] > b[1]
        };
        self.areas.iter().any(|(z, e)| *z <= limit && meets(e))
    }
}

const AREAS: &str = "chart_areas";
/// The length of the header of a chart file.
const HEAD: usize = seal::HEADER_END;

/// Names a chart file as it is now: another one of the same name has another mark.
fn mark(head: &[u8]) -> String {
    format!("{:08x}", seal::crc32(head))
}

/// The entry of a conversion report that says which area each chart file covers.
pub fn chart_areas(
    folder: Option<&str>,
    files: &[(String, Vec<u8>)],
    areas: &[Vec<[i64; 5]>],
) -> (String, crate::feature::Value) {
    use crate::feature::Value as V;
    let all = files.iter().zip(areas).map(|((n, img), a)| {
        let n = folder.map_or(n.clone(), |f| format!("{f}/{n}"));
        let mut v = vec![V::Str(mark(&img[..HEAD]))];
        v.extend(
            a.iter()
                .map(|a| V::List(a.iter().map(|c| V::Int((*c).into())).collect())),
        );
        (n, V::List(v))
    });
    (AREAS.to_string(), V::Map(all.collect()))
}

/// The areas that the reports in the card root name: (file, mark) -> area.
fn noted_areas(out: &Path) -> BTreeMap<(String, String), Vec<Area>> {
    let mut v = BTreeMap::new();
    for n in outdir::names(out).unwrap_or_default() {
        let low = n.to_ascii_lowercase();
        if !low.starts_with("report") || !low.ends_with(".jsn") {
            continue;
        }
        let text = std::fs::read(out.join(&n)).unwrap_or_default();
        let j: Value = serde_json::from_slice(&text).unwrap_or_default();
        for (file, a) in j[AREAS].as_object().into_iter().flatten() {
            let Some([Value::String(m), rest @ ..]) = a.as_array().map(Vec::as_slice) else {
                continue;
            };
            let area = |a: &Value| -> Option<Area> {
                let n = |k: usize| a[k].as_f64();
                Some((a[0].as_i64()?, [n(1)?, n(2)?, n(3)?, n(4)?]))
            };
            if let Some(areas) = rest.iter().map(area).collect() {
                v.insert((file.clone(), m.clone()), areas);
            }
        }
    }
    v
}

/// The folders below the card root a chart with an index can be in, and the way from one's
/// pictures to those of the charts folder.
const FOLDERS: [(&str, &str); 2] = [("", ""), (ontop::FOLDER, "../../topdown/")];

/// The chart files of the card with their areas.
fn chart_list(out: &Path) -> Result<Vec<Chart>, String> {
    use std::io::Read;
    let noted = noted_areas(out);
    let mut v = Vec::new();
    for (folder, _) in FOLDERS {
        let dir = charts(out).join(folder);
        for n in outdir::names(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let Some((base, ext)) = n.rsplit_once('.') else {
                continue;
            };
            if !["nv2", "nv3"].contains(&ext.to_ascii_lowercase().as_str()) {
                continue;
            }
            let path = dir.join(&n);
            let mut h = Vec::new();
            std::fs::File::open(&path)
                .and_then(|f| f.take(HEAD as u64).read_to_end(&mut h))
                .map_err(|e| format!("{}: {e}", path.display()))?;
            if h.len() < HEAD || h[0..2] != [0x50, 0x80] || h[4..8] != MAGIC {
                return Err(format!("{} is no chart file", path.display()));
            }
            let at = |k: usize| {
                let b = h[0x2d + 4 * k..0x31 + 4 * k].try_into().expect("4 bytes");
                f64::from(i32::from_le_bytes(b))
            };
            let on_card = |n: &str| match folder {
                "" => n.to_string(),
                f => format!("{f}/{n}"),
            };
            let area = noted.get(&(on_card(&n), mark(&h)));
            v.push(Chart {
                cell: on_card(base),
                areas: area
                    .cloned()
                    .unwrap_or_else(|| vec![(0, [at(0), at(1), at(2), at(3)])]),
            });
        }
    }
    v.sort_by(|a, b| a.cell.cmp(&b.cell));
    v.dedup_by(|a, b| a.cell == b.cell);
    Ok(v)
}

fn index_path(out: &Path, cell: &str) -> PathBuf {
    charts(out).join(format!("{cell}.ap"))
}

/// Sets which charts carry which layer, and makes the index file of each.
fn index_files(
    out: &Path,
    layers: &mut Layers,
    list: &[Chart],
    day: &str,
) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
    let mut per_cell: BTreeMap<String, Vec<Photo>> = BTreeMap::new();
    for (name, y) in layers.iter_mut() {
        if y.small {
            y.cells = vec![name.clone()];
        } else {
            let area = grid::to_world(&y.bbox)?;
            let limit = coarsest(y.photos.iter().map(|p| p.level));
            let hit = list.iter().filter(|c| c.meets(&area, limit));
            y.cells = hit.map(|c| c.cell.clone()).collect();
        }
        for c in &y.cells {
            per_cell
                .entry(c.clone())
                .or_default()
                .extend(y.photos.iter().cloned());
        }
    }
    let mut files = Vec::new();
    for (cell, photos) in per_cell {
        if photos.len() > photofile::MAX_PHOTOS {
            return Err(format!(
                "{} picture files are too many for one chart: take a smaller area or fewer levels",
                photos.len()
            ));
        }
        let (up, base) = match cell.split_once('/') {
            Some((folder, base)) => (
                FOLDERS.iter().find(|f| f.0 == folder).map_or("", |f| f.1),
                base,
            ),
            None => ("", cell.as_str()),
        };
        files.push((
            index_path(out, &cell),
            photofile::index(&photos, base, up, day),
        ));
    }
    Ok(files)
}

/// The key file for each folder with charts.
fn key_files(out: &Path, layers: &Layers) -> Vec<(PathBuf, Vec<u8>)> {
    let on_top = |c: &String| c.contains('/');
    let mut v = vec![(charts(out).join(KEY_FILE), photofile::key_file())];
    if layers.values().flat_map(|y| &y.cells).any(on_top) {
        v.push((
            charts(out).join(ontop::FOLDER).join(KEY_FILE),
            photofile::key_file(),
        ));
    }
    v
}

fn remove(p: &Path) -> Result<(), String> {
    match std::fs::remove_file(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", p.display())),
        _ => Ok(()),
    }
}

/// Writes the lists, keys and index files.  `old`: the charts that had an index before.
fn write_lists(
    out: &Path,
    layers: &Layers,
    extra: Vec<(PathBuf, Vec<u8>)>,
    index: Vec<(PathBuf, Vec<u8>)>,
    old: &BTreeSet<String>,
) -> Result<(), String> {
    for c in old {
        let p = index_path(out, c);
        if !index.iter().any(|f| f.0 == p) {
            remove(&p)?;
        }
    }
    let mut files = key_files(out, layers);
    if files.len() > 1 {
        // the way to the pictures leads through this folder
        let d = charts(out).join(ontop::FOLDER).join("topdown");
        std::fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    files.extend(extra);
    files.extend(list_files(out, layers));
    files.extend(index); // last: without an index nothing is drawn
    outdir::write_all(out, &files)
}

/// After new charts came to the card: gives those in the area of a picture layer their index.
/// `new`: the files just written.  Returns what to tell the user.
pub fn refresh(out: &Path, new: &[PathBuf], date: &str) -> Result<Vec<String>, String> {
    let mut layers = read_layers(out)?;
    if layers.is_empty() {
        return Ok(Vec::new());
    }
    let mut list = chart_list(out)?;
    let old: BTreeSet<String> = layers.values().flat_map(|y| y.cells.clone()).collect();
    let mut said = Vec::new();
    let is_new = |c: &str| {
        let stem = charts(out).join(c);
        new.iter().any(|p| p.with_extension("") == stem)
    };
    let small: Vec<String> = layers
        .iter()
        .filter(|(n, y)| y.small && !is_new(n))
        .map(|(n, _)| n.clone())
        .collect();
    list.retain(|c| !small.contains(&c.cell));
    if !list.is_empty() {
        for y in layers.values_mut() {
            y.small = false;
        }
        for n in &small {
            remove(&charts(out).join(format!("{n}.nv2")))?;
            said.push(format!(
                "{n}.nv2, which only carried the pictures, is removed: the new charts carry them"
            ));
        }
    }
    let index = index_files(out, &mut layers, &list, &date[..8])?;
    write_lists(out, &layers, Vec::new(), index, &old)?;
    for (n, y) in &layers {
        said.push(if y.cells.is_empty() {
            format!("warning: no chart meets picture layer {n}: the plotter will not show it")
        } else {
            format!("picture layer {n}: index at {} chart(s)", y.cells.len())
        });
    }
    Ok(said)
}

fn is_name(n: &str) -> bool {
    (1..=8).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The name of the layer in the list of the card.
fn pick_name(wanted: Option<&str>, layers: &Layers, overwrite: bool) -> Result<String, String> {
    if let Some(w) = wanted {
        if !is_name(w) {
            return Err("--name needs 1 to 8 letters, digits or _".into());
        }
        let name = layers
            .keys()
            .find(|n| n.eq_ignore_ascii_case(w))
            .map_or(w, String::as_str);
        if layers.contains_key(name) && !overwrite {
            return Err(format!(
                "the card already has a picture layer {name}: --overwrite replaces it, another \
                 --name adds one"
            ));
        }
        return Ok(name.to_string());
    }
    let have: Vec<&str> = layers.keys().map(String::as_str).collect();
    match have[..] {
        [] => Ok(DEFAULT_NAME.into()),
        [one] if overwrite => Ok(one.into()),
        _ if overwrite => Err(format!(
            "the card has the picture layers {}: say with --name which one to replace",
            have.join(", ")
        )),
        _ => Err(format!(
            "the card already has the picture layer {}: --overwrite replaces it, --name adds one",
            have.join(", ")
        )),
    }
}

/// How many of the chart files in `out` only carry pictures.
pub fn count_small(out: &Path) -> usize {
    read_layers(out).map_or(0, |l| l.values().filter(|y| y.small).count())
}

/// Any other key file: the plotter takes the first one it can read, which would be chance.
fn check_keys(out: &Path) -> Result<(), String> {
    for (folder, _) in FOLDERS {
        let dir = charts(out).join(folder);
        for n in outdir::names(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            if n.to_ascii_lowercase().ends_with(".ck") && !n.eq_ignore_ascii_case(KEY_FILE) {
                return Err(format!(
                    "{} is a key file of another program: pictures go only onto a card with charts \
                     of enc2nvx",
                    dir.join(n).display()
                ));
            }
        }
    }
    Ok(())
}

/// A chart that draws nothing, over the whole area.
fn small_chart(name: &str, b: &Bbox, o: &Options) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
    let [w, s, e, n] = *b;
    let ring = json!([[w, s], [e, s], [e, n], [w, n], [w, s]]);
    let gj = json!({"type": "Feature", "properties": {"s57": "M_COVR", "CATCOV": 1},
                    "geometry": {"type": "Polygon", "coordinates": [ring]}});
    let dir = std::env::temp_dir().join(format!("enc2nvx-raster-{}", std::process::id()));
    let io = |e: std::io::Error| format!("{}: {e}", dir.display());
    std::fs::create_dir(&dir).map_err(io)?;
    let path = dir.join(format!("{name}.geojson"));
    let made = std::fs::write(&path, gj.to_string())
        .map_err(io)
        .and_then(|()| {
            let l = crate::layout::Options::default();
            let (lay, _) = crate::layout::plan_input(std::slice::from_ref(&path), &l, true)
                .map_err(|e| e.to_string())?;
            let w = WriteOptions {
                date: o.date.clone(),
                title: Some(format!("Pictures {name}")),
                seal_key: o.seal_key.clone(),
                seal_mix: o.seal_mix,
                ..WriteOptions::default()
            };
            build_files(&lay, &w).map_err(|e| e.to_string())
        });
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(&dir);
    let files = made?;
    match files.as_slice() {
        [(n, img)] if *n == format!("{name}.nv2") => Ok(vec![(PathBuf::from(n), img.clone())]),
        _ => Err("the small chart for the pictures was split".into()),
    }
}

/// What [`add`] did.
pub struct Done {
    pub name: String,
    pub files: usize,
    pub bytes: u64,
    pub levels: Vec<u32>,
    pub coverage: f64,
    pub cells: Vec<String>,
    pub attribution: String,
}

/// Writes a picture layer onto the card `out`.  After an error the card is as it was before,
/// unless the error says otherwise.
pub fn add(out: &Path, mut src: Source, o: &Options) -> Result<Done, String> {
    outdir::check(out, &o.seal_key, &o.seal_mix)?;
    check_keys(out)?;
    let mut layers = read_layers(out)?;
    let name = pick_name(o.name.as_deref(), &layers, o.overwrite)?;

    let bbox = match (o.bbox, src.bounds) {
        (Some(b), _) => b,
        (None, Some([w, s, e, n])) => [w, s.max(-grid::MAX_LAT), e, n.min(grid::MAX_LAT)],
        (None, None) => {
            return Err(format!(
                "{} does not say which area it covers: give it with --bbox WEST SOUTH EAST NORTH",
                src.name
            ))
        }
    };
    let world = grid::to_world(&bbox)?;
    if let Some(b) = o.bbox.and(src.bounds) {
        if b[0] >= bbox[2] || b[2] <= bbox[0] || b[1] >= bbox[3] || b[3] <= bbox[1] {
            return Err(format!(
                "{} has no pictures in the area; it covers {} {} {} {}",
                src.name, b[0], b[1], b[2], b[3]
            ));
        }
    }
    src.locate(&bbox)?;
    let zooms = src.zooms();
    let (levels, lost): (Vec<u32>, Vec<u32>) = o
        .levels
        .iter()
        .partition(|l| grid::zoom_for(**l, zooms).is_some());
    let words = |v: &[u32]| v.iter().map(u32::to_string).collect::<Vec<_>>().join(" ");
    if levels.is_empty() {
        return Err(format!(
            "{} ends at zoom {}: too coarse for level(s) {}",
            src.name,
            zooms.1,
            words(&lost)
        ));
    }
    if !lost.is_empty() {
        crate::say!(
            "[raster] level(s) {} left out: {} ends at zoom {}",
            words(&lost),
            src.name,
            zooms.1
        );
    }
    // an estimate, before millions of squares are listed
    let tiles: i64 = levels.iter().map(|l| grid::count_tiles(&world, *l)).sum();
    let mb = tiles as f64 * grid::TILE_BYTES / 1e6;
    crate::say!("[raster] {tiles} tiles, about {mb:.0} MB");
    if mb > o.max_mb {
        return Err(format!(
            "about {mb:.0} MB, more than --max-size {}: take a smaller --bbox or fewer --levels",
            o.max_mb
        ));
    }
    for (place, q) in BUILT_IN {
        if q[0] < bbox[2] && q[2] > bbox[0] && q[1] < bbox[3] && q[3] > bbox[1] {
            crate::say_err!(
                "enc2nvx: warning: a plotter may have built-in pictures of the {place} area and show \
                 those instead"
            );
        }
    }

    let small: Vec<String> = layers
        .iter()
        .filter(|l| l.1.small)
        .map(|l| l.0.clone())
        .collect();
    let mut list = chart_list(out)?;
    let real = list.iter().any(|c| !small.contains(&c.cell));
    list.retain(|c| !small.contains(&c.cell));
    let limit = coarsest(levels.iter().copied());
    if real && !list.iter().any(|c| c.meets(&world, limit)) {
        return Err(
            "no chart of the card is in the area: a plotter shows pictures only where the card has a chart"
                .into(),
        );
    }
    let ours: BTreeSet<String> = layers.values().flat_map(|y| y.cells.clone()).collect();
    let with_index = list
        .iter()
        .filter(|c| c.meets(&world, limit))
        .map(|c| &c.cell);
    for c in with_index.chain(std::iter::once(&name).filter(|_| !real)) {
        if !ours.contains(c) && index_path(out, c).exists() {
            return Err(format!(
                "{} is of another program",
                index_path(out, c).display()
            ));
        }
    }

    let old_files: BTreeSet<String> = layers.get(&name).map_or_else(BTreeSet::new, |y| {
        y.photos.iter().map(|p| p.stem.clone()).collect()
    });
    let topdown = charts(out).join("topdown");
    // every other picture on the card keeps its name
    let taken: BTreeSet<String> = outdir::names(&topdown)
        .map_err(|e| format!("{}: {e}", topdown.display()))?
        .iter()
        .filter_map(|n| Some(n.to_ascii_uppercase().strip_suffix(".TPG")?.to_string()))
        .filter(|n| !old_files.contains(n))
        .collect();

    let folders = [
        out.to_path_buf(),
        out.join("Navionic"),
        charts(out),
        topdown.clone(),
    ];
    let new_folders: Vec<&PathBuf> = folders.iter().filter(|d| !d.exists()).collect();
    outdir::clean(out)?;
    std::fs::create_dir_all(&topdown).map_err(|e| format!("{}: {e}", topdown.display()))?;
    let undo = |e: String| {
        let _ = outdir::clean(out);
        for d in new_folders.iter().rev() {
            let _ = std::fs::remove_dir(d); // only an empty one goes
        }
        e
    };
    let made = pictures(&src, &world, &levels, &topdown, &taken, o.max_mb).map_err(undo)?;
    if made.photos.is_empty() {
        return Err(undo(format!("{} has no pictures in the area", src.name)));
    }
    let coverage = if made.covered == made.wanted {
        100.0
    } else {
        (100.0 * made.covered as f64 / made.wanted as f64).min(99.99)
    };
    let d = &o.date;
    let attribution = o
        .attribution
        .clone()
        .unwrap_or_else(|| src.attribution.clone());
    let done_levels = levels_of(&made.photos);
    let (files, bytes) = (made.photos.len(), made.bytes);
    let stems: BTreeSet<String> = made.photos.iter().map(|p| p.stem.clone()).collect();
    layers.insert(
        name.clone(),
        Layer {
            source: src.name.clone(),
            attribution: attribution.clone(),
            bbox,
            photos: made.photos,
            tiles: made.tiles,
            bytes,
            coverage,
            cells: Vec::new(),
            small: !real,
            time: format!(
                "{}-{}-{}T{}:{}:{}Z",
                &d[..4],
                &d[4..6],
                &d[6..8],
                &d[8..10],
                &d[10..12],
                &d[12..14]
            ),
        },
    );
    let mut extra = Vec::new();
    if real {
        for y in layers.values_mut() {
            y.small = false;
        }
    } else {
        extra = small_chart(&name, &bbox, o).map_err(undo)?;
        for f in &mut extra {
            f.0 = charts(out).join(&f.0);
        }
    }
    let index = index_files(out, &mut layers, &list, &d[..8]).map_err(undo)?;

    // from here on the card changes: no index names a picture that is being replaced
    let half = |e: String| {
        format!(
            "{e} -- the picture layers of the card are incomplete: run it again with --overwrite"
        )
    };
    if !old_files.is_empty() {
        for c in &ours {
            remove(&index_path(out, c)).map_err(half)?;
        }
    }
    for s in &stems {
        let to = topdown.join(format!("{s}.TPG"));
        std::fs::rename(outdir::part(&to), &to)
            .map_err(|e| half(format!("{}: {e}", to.display())))?;
    }
    write_lists(out, &layers, extra, index, &ours).map_err(half)?;
    for s in old_files.difference(&stems) {
        remove(&topdown.join(format!("{s}.TPG"))).map_err(half)?;
    }
    if real {
        for n in &small {
            remove(&charts(out).join(format!("{n}.nv2"))).map_err(half)?;
        }
    }
    Ok(Done {
        cells: layers[&name].cells.clone(),
        name,
        files,
        bytes,
        levels: done_levels,
        coverage,
        attribution,
    })
}

/// Makes all pictures of an area as unfinished files (see [`outdir::part`]).
fn pictures(
    src: &Source,
    world: &World,
    levels: &[u32],
    dir: &Path,
    taken: &BTreeSet<String>,
    max_mb: f64,
) -> Result<Made, String> {
    let plan = grid::plan(world, levels)?;
    let (stop, bytes, done) = (
        AtomicBool::new(false),
        AtomicU64::new(0),
        AtomicUsize::new(0),
    );
    let said = Mutex::new(Instant::now());
    let save = |stem: &str, data: &[u8]| {
        let all = bytes.fetch_add(data.len() as u64, Ordering::Relaxed) + data.len() as u64;
        if all as f64 > max_mb * 1e6 {
            return Err(format!("more than --max-size {max_mb} MB of pictures"));
        }
        let p = outdir::part(&dir.join(format!("{stem}.TPG")));
        let write = || {
            use std::io::Write;
            let mut f = std::fs::File::create_new(&p)?;
            f.write_all(data)?;
            f.sync_all()
        };
        write().map_err(|e| format!("{}: {e}", p.display()))
    };
    let results = par::map_at_most(MAX_THREADS, plan.len(), |it| {
        let mut win = Window::new(src);
        it.map(|i| {
            if stop.load(Ordering::Relaxed) {
                return (i, Ok(Made::default()));
            }
            let q = &plan[i];
            let zoom = grid::zoom_for(q.photo.level, src.zooms()).expect("checked before");
            let r = photos::make(
                q,
                world,
                zoom,
                &mut win,
                &|n| taken.contains(n),
                &mut |n, d| save(n, d),
            );
            if r.is_err() {
                stop.store(true, Ordering::Relaxed);
            }
            let n = done.fetch_add(1, Ordering::Relaxed) + 1;
            if let Ok(mut t) = said.try_lock() {
                if t.elapsed() > Duration::from_secs(5) {
                    *t = Instant::now();
                    let mb = bytes.load(Ordering::Relaxed) as f64 / 1e6;
                    crate::say!("[raster] {n} of {} squares, {mb:.0} MB", plan.len());
                }
            }
            (i, r)
        })
        .collect()
    });
    let mut all = Made::default();
    for r in results {
        let r = r?;
        all.photos.extend(r.photos);
        all.tiles += r.tiles;
        all.bytes += r.bytes;
        all.wanted += r.wanted;
        all.covered += r.covered;
    }
    Ok(all)
}
