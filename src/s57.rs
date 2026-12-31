// SPDX-License-Identifier: AGPL-3.0-or-later
//! S-57 ENC input through GDAL's S57 driver (default open options), and the input walk.
//!
//! The input is one or more files and directories, formats mixed.  A `.000` file is one cell; a
//! directory gives every `*.000`, SENC cell and `*.geojson` below it, sorted by path
//! components, each a cell named after the file stem.  Update files (`.001` ...) are
//! applied (src/updates.rs).  OpenCPN SENC files (recognised by content) are read by
//! src/senc.rs.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use gdal::vector::{FieldValue, LayerAccess};
use gdal::{Dataset, DatasetOptions, GdalOpenFlags};

use crate::feature::{Cell, Feature, Input, Prim, Record, Source, Value};
use crate::updates::{self, Plan, Staged};
use crate::world::checked_world;
use crate::{geojson, ogr, report, wkb};

/// GDAL's own per-feature fields (not S-57 attributes).
pub const GDAL_FIELDS: [&str; 11] = [
    "RCID",
    "PRIM",
    "GRUP",
    "OBJL",
    "RVER",
    "AGEN",
    "FIDN",
    "FIDS",
    "LNAM",
    "LNAM_REFS",
    "FFPT_RIND",
];

#[derive(Debug)]
pub struct InputError(pub String);

impl std::fmt::Display for InputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// True when the file opens with an OpenCPN SENC version record.
pub fn is_senc(p: &Path) -> bool {
    probe_senc(p).unwrap_or(false)
}

/// [`is_senc`]; an error when the file cannot be opened.
fn probe_senc(p: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let mut h = [0u8; 8];
    if std::fs::File::open(p)?.read_exact(&mut h).is_err() {
        return Ok(false); // shorter than the record
    }
    Ok(u16::from_le_bytes([h[0], h[1]]) == 1
        && u32::from_le_bytes([h[2], h[3], h[4], h[5]]) == 8
        && matches!(u16::from_le_bytes([h[6], h[7]]), 200 | 201))
}

fn suffix_is(p: &Path, ext: &str) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

/// Every entry below `dir` (files and directories).  What cannot be listed is an error, and so
/// is a symbolic link to a directory: it is not followed (it may lead anywhere, or in a circle).
fn walk(dir: &Path, out: &mut Vec<PathBuf>, errors: &mut Vec<String>) {
    let unlisted = |e| format!("{} cannot be listed: {e}", dir.display());
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => return errors.push(unlisted(e)),
    };
    for e in rd {
        let e = match e {
            Ok(e) => e,
            Err(e) => {
                errors.push(unlisted(e));
                continue;
            }
        };
        let p = e.path();
        out.push(p.clone());
        match e.file_type() {
            Ok(t) if t.is_dir() => walk(&p, out, errors),
            Ok(t) if t.is_symlink() && p.is_dir() => errors.push(format!(
                "{} is a link to a directory, which is not followed: give that directory as input",
                p.display()
            )),
            Ok(_) => {}
            Err(e) => errors.push(format!("{}: {e}", p.display())),
        }
    }
}

/// The files of an input path; for a cell file with the updates next to it.  What cannot be
/// looked at is in the errors.
fn find_files(p: &Path) -> Files {
    let mut out = Files::default();
    if p.is_file() {
        if suffix_is(p, "geojson") || suffix_is(p, "json") {
            out.geojsons.push(p.to_path_buf());
        } else if is_senc(p) {
            out.cells.push(p.to_path_buf());
        } else if suffix_is(p, "000") {
            out.cells.push(p.to_path_buf());
            match updates::siblings(p) {
                Ok(u) => out.updates = u,
                Err(e) => out.errors.push(format!(
                    "the update files next to {} cannot be listed: {e}",
                    p.display()
                )),
            }
        }
        return out;
    }
    let mut all = Vec::new();
    walk(p, &mut all, &mut out.errors);
    all.sort();
    for q in all {
        if suffix_is(&q, "000") {
            out.cells.push(q);
        } else if suffix_is(&q, "geojson") && !q.is_dir() {
            out.geojsons.push(q);
        } else if q.is_file() {
            match probe_senc(&q) {
                Ok(true) => out.cells.push(q),
                Ok(false) if updates::is_update_name(&q) => out.updates.push(q),
                Ok(false) => {}
                Err(e) => out
                    .errors
                    .push(format!("{} cannot be read: {e}", q.display())),
            }
        }
    }
    out
}

/// A file stem (name without its last suffix).
pub fn stem(p: &Path) -> String {
    p.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// A real attribute value: an integral one as an integer (the readers deliver S-57 reals so).
pub fn real(f: f64) -> Value {
    if f.is_finite() && f == f.trunc() && f.abs() < 1e30 {
        Value::Int(f as i128)
    } else {
        Value::Float(f)
    }
}

fn s57_value(v: FieldValue) -> Value {
    match v {
        FieldValue::IntegerValue(i) => Value::Int(i.into()),
        FieldValue::Integer64Value(i) => Value::Int(i.into()),
        FieldValue::RealValue(f) => real(f),
        FieldValue::StringValue(s) => Value::Str(s),
        FieldValue::StringListValue(l) => Value::List(l.into_iter().map(Value::Str).collect()),
        FieldValue::IntegerListValue(l) => {
            Value::List(l.into_iter().map(|i| Value::Str(i.to_string())).collect())
        }
        FieldValue::Integer64ListValue(l) => {
            Value::List(l.into_iter().map(|i| Value::Str(i.to_string())).collect())
        }
        FieldValue::RealListValue(l) => Value::List(
            l.into_iter()
                .map(|f| Value::Str(crate::pyfmt::float_repr(f)))
                .collect(),
        ),
        other => Value::Str(format!("{other:?}")),
    }
}

/// Geographic parts -> world parts (area rings closed; parts too short are left out).  An error
/// when a position is not on the globe.
pub fn world_parts(
    prim: Prim,
    parts: &[Vec<(f64, f64)>],
) -> Result<Vec<Vec<(i64, i64)>>, InputError> {
    let min = if prim == Prim::Point { 1 } else { 2 };
    let mut out = Vec::new();
    for part in parts {
        let mut ln = part
            .iter()
            .map(|p| {
                checked_world(p.0, p.1).ok_or_else(|| {
                    InputError(format!("position {}, {} is not on the globe", p.0, p.1))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        if prim == Prim::Area && !ln.is_empty() && ln[0] != ln[ln.len() - 1] {
            ln.push(ln[0]);
        }
        if ln.len() >= min {
            out.push(ln);
        }
    }
    Ok(out)
}

/// GDAL's class and attribute tables with the inland classes it lacks (data/gdal_s57/README.md): without
/// them the lateral buoys and beacons of rivers come without class and attributes.
fn class_tables() {
    static DONE: std::sync::Once = std::sync::Once::new();
    const DIR: &str = "/vsimem/enc2nvx-s57";
    DONE.call_once(|| {
        let files: [(&str, &[u8]); 2] = [
            (
                "s57objectclasses.csv",
                include_bytes!("../data/gdal_s57/s57objectclasses.csv"),
            ),
            (
                "s57attributes.csv",
                include_bytes!("../data/gdal_s57/s57attributes.csv"),
            ),
        ];
        let made = files.iter().all(|(name, text)| {
            gdal::vsi::create_mem_file(format!("{DIR}/{name}"), text.to_vec()).is_ok()
        });
        if made {
            let _ = gdal::config::set_config_option("S57_CSV", DIR);
        }
    });
}

/// How GDAL opens a cell: with its S-57 driver only.  Any other driver would be chosen by the
/// content of the file, and some (VRT) read further files or network addresses named in it.
fn s57_only() -> DatasetOptions<'static> {
    class_tables();
    DatasetOptions {
        open_flags: GdalOpenFlags::GDAL_OF_VECTOR | GdalOpenFlags::GDAL_OF_READONLY,
        allowed_drivers: Some(&["S57"]),
        ..Default::default()
    }
}

/// The update number GDAL gives the cell, its update files applied.
pub fn update_number(path: &Path) -> Option<usize> {
    let ds = Dataset::open_ex(path, s57_only()).ok()?;
    let mut l = ds.layer_by_name("DSID").ok()?;
    let f = l.features().next()?;
    let k = f.field_index("DSID_UPDN").ok()?;
    f.field_as_string(k).ok()??.parse().ok()
}

/// One cell with the given update files applied.
pub fn read_cell(path: &Path, updates: &[PathBuf]) -> Result<Cell, InputError> {
    if is_senc(path) {
        return crate::senc::read_cell(path);
    }
    let bytes = std::fs::read(path).map_err(|e| InputError(e.to_string()))?;
    crate::updates::check_units(&bytes).map_err(InputError)?;
    drop(bytes);
    let copy = Staged::new(path, updates).map_err(InputError)?;
    read_s57(copy.cell())
}

fn read_s57(path: &Path) -> Result<Cell, InputError> {
    // GDAL itself says on stderr what is wrong with the file
    let ds = Dataset::open_ex(path, s57_only())
        .map_err(|_| InputError("it is damaged or no chart cell".into()))?;
    let mut cell = Cell {
        name: stem(path),
        file: path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default(),
        source: Source::S57,
        records: Vec::new(),
        layer_names: Vec::new(),
        age: Default::default(),
    };
    let mut index = 0usize;
    for mut layer in ds.layers() {
        let cls = layer.name().to_uppercase();
        if cls == "DSID" {
            continue; // GDAL's dataset record, not a feature
        }
        if !cell.layer_names.iter().any(|(c, _)| *c == cls) {
            cell.layer_names.push((cls.clone(), layer.name()));
        }
        let names: Vec<String> = layer.defn().fields().map(|f| f.name()).collect();
        for f in layer.features() {
            let i = index;
            index += 1;
            let drop = |reason, detail: &str| Record::Drop {
                cls: cls.clone(),
                reason,
                detail: detail.to_string(),
                early: false,
                attrs: Vec::new(),
            };
            let Some(g) = f.geometry() else {
                // the fields with LNAM_REFS: what the report keeps of a collection object
                let mut attrs = Vec::new();
                for (k, name) in names.iter().enumerate() {
                    let ku = name.to_uppercase();
                    if (ku != "LNAM_REFS" && GDAL_FIELDS.contains(&ku.as_str()))
                        || !ogr::field_has_value(&f, k)
                    {
                        continue;
                    }
                    if let Ok(Some(v)) = f.field(k) {
                        attrs.push((ku, s57_value(v)));
                    }
                }
                let mut rec = drop("no-geometry", "");
                if let Record::Drop { attrs: a, .. } = &mut rec {
                    *a = attrs;
                }
                cell.records.push((i, rec));
                continue;
            };
            let parsed = g
                .wkb()
                .map_err(|e| wkb::WkbError(e.to_string()))
                .and_then(|b| wkb::parse(&b));
            let geom = match parsed {
                Ok(geom) => geom,
                Err(e) => {
                    let detail = format!("unreadable WKB: {}", e.0);
                    cell.records.push((i, drop("geometry-type", &detail)));
                    continue;
                }
            };
            let Some((prim, parts, z)) = wkb::parts(&geom) else {
                cell.records
                    .push((i, drop("geometry-type", "degenerate geometry")));
                continue;
            };
            let wparts = world_parts(prim, &parts)?;
            if wparts.is_empty() {
                cell.records
                    .push((i, drop("degenerate-geometry", "no world points")));
                continue;
            }
            let z = if prim == Prim::Point {
                z.map(|v| {
                    v.into_iter()
                        .map(|x| x.map_or(Value::Null, Value::Float))
                        .collect()
                })
            } else {
                None
            };
            let mut attrs = Vec::new();
            for (k, name) in names.iter().enumerate() {
                let ku = name.to_uppercase();
                if GDAL_FIELDS.contains(&ku.as_str()) || !ogr::field_has_value(&f, k) {
                    continue;
                }
                if let Ok(Some(v)) = f.field(k) {
                    attrs.push((ku, s57_value(v)));
                }
            }
            cell.records.push((
                i,
                Record::Feature(Feature {
                    cls: cls.clone(),
                    prim,
                    parts: wparts,
                    z,
                    attrs,
                }),
            ));
        }
    }
    Ok(cell)
}

/// The files of one or more inputs: the cells, the GeoJSON files and the update files, and what
/// could not be looked at.
#[derive(Default)]
struct Files {
    cells: Vec<PathBuf>,
    geojsons: Vec<PathBuf>,
    updates: Vec<PathBuf>,
    errors: Vec<String>,
}

/// Collect the files of the inputs (files and directories of any supported format, mixed):
/// sorted by path within a directory, the inputs in the order given.  A file reached twice is
/// taken once.  An input that gives nothing is an error.
fn find_inputs<Q: AsRef<Path>>(paths: &[Q]) -> Result<Files, InputError> {
    let mut out = Files::default();
    let mut seen = HashSet::new();
    let mut new = |q: &PathBuf| seen.insert(q.canonicalize().unwrap_or_else(|_| q.clone()));
    for p in paths.iter().map(AsRef::as_ref) {
        if !p.exists() {
            return Err(InputError(format!("input not found: {}", p.display())));
        }
        let f = find_files(p);
        if f.cells.is_empty() && f.geojsons.is_empty() {
            let mut text = format!("no S-57 cell (*.000) and no GeoJSON below {}", p.display());
            for e in f.errors.iter().take(MAX_ERRORS) {
                text += &format!("\n  {e}");
            }
            return Err(InputError(text));
        }
        out.cells.extend(f.cells.into_iter().filter(&mut new));
        out.updates.extend(f.updates.into_iter().filter(&mut new));
        out.geojsons.extend(f.geojsons.into_iter().filter(&mut new));
        for e in f.errors {
            if !out.errors.contains(&e) {
                out.errors.push(e);
            }
        }
    }
    Ok(out)
}

/// So many input errors are named in the error text.
const MAX_ERRORS: usize = 20;

/// Checks the update files of the cells -> a plan per cell.  Withdrawn cells are taken out of
/// `files`; what is to be said about it goes into the notes of the input.
fn plan_updates(
    files: &mut Files,
    input: &mut Input,
    ignore_errors: bool,
) -> Result<Vec<Plan>, InputError> {
    let enc: Vec<&PathBuf> = files.cells.iter().filter(|c| !is_senc(c)).collect();
    let (checked, orphans) = updates::check(&enc, &files.updates);
    let mut errors = std::mem::take(&mut files.errors);
    errors.extend(orphans);
    errors.extend(checked.iter().flat_map(|p| p.errors.iter().cloned()));
    if !errors.is_empty() && !ignore_errors {
        let n = errors.len();
        if n > MAX_ERRORS {
            errors.truncate(MAX_ERRORS);
            errors.push(format!("... and {} more", n - MAX_ERRORS));
        }
        return Err(InputError(format!(
            "the input has {n} error(s):\n  {}\nNothing was converted. Get the files again, or \
             convert what is there with --ignore-errors (the chart is then out of date or \
             incomplete)",
            errors.join("\n  ")
        )));
    }
    let mut of: HashMap<PathBuf, Plan> = enc.into_iter().cloned().zip(checked).collect();
    let mut plans = Vec::new();
    let (mut done, mut gone, mut unused) = (Vec::new(), Vec::new(), 0);
    files.cells.retain(|c| {
        let p = of.remove(c).unwrap_or_default();
        unused += p.unused;
        if let Some(w) = p.withdrawn {
            gone.push(w);
            return false;
        }
        if !p.updates.is_empty() {
            done.push(format!("{}.{:03}", stem(c), p.last));
        }
        plans.push(p);
        true
    });
    let notes = &mut input.notes;
    notes.extend(errors.into_iter().map(|e| (report::INPUT_ERROR, e)));
    if !done.is_empty() {
        let text = format!(
            "update files applied to {} cell(s), the last one of each: {}",
            done.len(),
            done.join(", ")
        );
        notes.push(("updates-applied", text));
    }
    if unused > 0 {
        let text = format!(
            "{unused} update file(s) are of an older edition than their cell or already \
             contained in it"
        );
        notes.push(("updates-not-needed", text));
    }
    if !gone.is_empty() {
        let names = gone.join(", ");
        if files.cells.is_empty() && files.geojsons.is_empty() {
            return Err(InputError(format!(
                "nothing to convert: every cell is withdrawn by its producer ({names})"
            )));
        }
        let text = format!(
            "{} cell(s) left out, withdrawn by their producer (cancelled by the update named \
             here): {names}",
            gone.len()
        );
        notes.push((report::WITHDRAWN, text));
    }
    input.notes_first = notes.len();
    Ok(plans)
}

/// The whole input, one or more files and directories: one cell per S-57 / SENC cell, then one
/// per GeoJSON file.  Two different files of the same cell are refused (both would be drawn); a
/// GeoJSON file whose name is taken is called `<name>-2`, `-3` ...
///
/// Update files are applied.  A bad update or an unreadable file is an error that names what is
/// wrong; with `ignore_errors` it is a note of the input instead: the cell stands as of its
/// last good update, an unreadable one is left out.
///
/// `default_class`: the class of the GeoJSON features that name none.
pub fn read_input<Q: AsRef<Path>>(
    paths: &[Q],
    ignore_errors: bool,
    default_class: Option<&str>,
) -> Result<Input, InputError> {
    let mut files = find_inputs(paths)?;
    let mut input = Input::default();
    let mut used: HashMap<String, &PathBuf> = HashMap::new();
    for c in &files.cells {
        if let Some(first) = used.insert(stem(c), c) {
            return Err(InputError(format!(
                "the cell {} is in the input twice: {} and {} -- give only one of them",
                stem(c),
                first.display(),
                c.display()
            )));
        }
    }
    drop(used);
    let plans = plan_updates(&mut files, &mut input, ignore_errors)?;
    let mut used: HashMap<String, &PathBuf> = files.cells.iter().map(|c| (stem(c), c)).collect();
    let mut unreadable = |text: String| {
        if !ignore_errors {
            return Err(InputError(text));
        }
        let note = format!("{text} -- left out");
        input.notes.push((report::INPUT_ERROR, note));
        Ok(())
    };
    // one GDAL dataset per cell, read in parallel; the first error in cell order wins
    let read = crate::par::map(files.cells.len(), |items| {
        items
            .map(|k| (k, read_cell(&files.cells[k], &plans[k].updates)))
            .collect()
    });
    for ((c, path), plan) in read.into_iter().zip(&files.cells).zip(&plans) {
        match c {
            Ok(mut c) => {
                if let Some(age) = plan.age() {
                    c.age = age;
                }
                input.cells.push(c);
            }
            Err(e) => unreadable(format!("{} cannot be read: {e}", path.display()))?,
        }
    }
    let mut empty = Vec::new();
    for g in &files.geojsons {
        let mut cell = match geojson::read(g, default_class) {
            Ok(c) => c,
            Err(e) => {
                unreadable(format!("{} cannot be read: {e}", g.display()))?;
                continue;
            }
        };
        if cell.records.is_empty() {
            let text = format!("{} holds no features", g.display());
            empty.push(("empty-input", text));
        }
        let (base, mut n) = (cell.name.clone(), 1);
        while used.contains_key(&cell.name) {
            n += 1;
            cell.name = format!("{base}-{n}");
        }
        if n > 1 {
            input.renamed.push(format!(
                "the name {base} is taken: {} is called {} here",
                g.display(),
                cell.name
            ));
        }
        used.insert(cell.name.clone(), g);
        input.cells.push(cell);
    }
    input.notes.extend(empty);
    Ok(input)
}

#[cfg(test)]
mod tests {
    /// GDAL looks a class up by its number and refuses a row with a very long attribute list
    /// without a word: the objects would lose class and attributes again.
    #[test]
    fn gdal_class_table() {
        let table = include_str!("../data/gdal_s57/s57objectclasses.csv");
        let rows: Vec<&str> = table.lines().skip(1).collect();
        let code = |l: &str| l.split(',').next().and_then(|c| c.parse::<u32>().ok());
        let known: Vec<u32> = rows.iter().filter_map(|l| code(l)).collect();
        assert_eq!(known.len(), rows.len());
        assert!(rows.iter().all(|l| l.matches(';').count() <= 150));
        for l in include_str!("../data/s57_classes.tsv").lines() {
            let mut f = l.split('\t');
            let (Some(Ok(n)), Some(acr)) = (f.next().map(str::parse::<u32>), f.next()) else {
                continue;
            };
            if (17000..20000).contains(&n) {
                let row = rows.iter().find(|l| code(l) == Some(n));
                let row = row.unwrap_or_else(|| panic!("class {n} {acr} is missing"));
                assert!(row.replace('"', "").contains(&format!(",{acr},")), "{row}");
            }
        }
    }
}
