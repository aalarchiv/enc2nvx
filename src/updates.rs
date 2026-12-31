// SPDX-License-Identifier: AGPL-3.0-or-later
//! ENC update files (`.001`, `.002` ...): which ones belong to a cell, are they complete and
//! undamaged, and a copy of the cell with exactly these for GDAL.
//!
//! GDAL alone stops silently at a missing or cut-off update, draws a cell its producer has
//! withdrawn, skips the updates of a re-issued cell and applies files with damaged bytes.
//! Here every such case is found first:
//! * used are the updates after the cell's own update number (a re-issue holds the earlier
//!   ones), in sequence, of the cell's edition; those of an older edition are left aside;
//! * a cell cancelled by an update (edition 0) is withdrawn: it is left out;
//! * a gap, an unreadable or cut-off file, a wrong checksum (`CATALOG.031`), a number inside
//!   the file that is not its extension, a newer edition than the cell and an update without
//!   its cell are errors.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::feature::Age;
use crate::seal::crc32;

const CATALOG: &str = "CATALOG.031";

fn int(b: &[u8]) -> Option<usize> {
    if b.is_empty() || b.len() > 9 {
        return None;
    }
    std::str::from_utf8(b).ok()?.trim_start().parse().ok()
}

type Fields<'a> = Vec<(&'a [u8], &'a [u8])>;

/// The records of an ISO 8211 file: (leader identifier, fields).  None: not whole records.
fn records(b: &[u8]) -> Option<Vec<(u8, Fields<'_>)>> {
    let mut out = Vec::new();
    let mut p = 0;
    while p < b.len() {
        let lead = b.get(p..p + 24)?;
        let (n, base) = (int(&lead[..5])?, int(&lead[12..17])?);
        let (sl, sp, st) = (
            int(&lead[20..21])?,
            int(&lead[21..22])?,
            int(&lead[23..24])?,
        );
        if n == 0 {
            break; // a record over 99999 bytes does not give its length: stop here
        }
        let rec = b.get(p..p + n)?;
        if base <= 24 || base > n || sl == 0 || sp == 0 || st == 0 {
            return None;
        }
        let mut fields = Vec::new();
        for d in rec[24..base - 1].chunks_exact(sl + sp + st) {
            let (len, at) = (int(&d[st..st + sl])?, int(&d[st + sl..])?);
            let from = (base + at).min(n);
            fields.push((&d[..st], &rec[from..(from + len).min(n)]));
        }
        out.push((lead[6], fields));
        p += n;
    }
    Some(out)
}

fn field<'a>(f: &Fields<'a>, tag: &[u8]) -> Option<&'a [u8]> {
    f.iter().find(|(t, _)| *t == tag).map(|(_, v)| *v)
}

/// The identification of a cell or update file.
struct Ident {
    edition: usize,
    update: usize,
    issued: Vec<u8>,
}

/// None when the file is no S-57 data set.  `whole` false: only the records up to the
/// identification are read (a base cell).
fn ident(b: &[u8], whole: bool) -> Option<Ident> {
    let b = if whole {
        b
    } else {
        let n1 = int(b.get(..5)?)?;
        let n2 = int(b.get(n1..n1 + 5)?)?;
        b.get(..n1 + n2)?
    };
    let recs = records(b)?;
    let id = recs
        .iter()
        .filter(|(l, _)| *l == b'D')
        .find_map(|(_, f)| field(f, b"DSID"))?;
    let s: Vec<&[u8]> = id.get(7..)?.split(|c| *c == 0x1f).collect();
    let digits = |v: &[u8]| {
        if v.iter().all(u8::is_ascii_digit) {
            int(v)
        } else {
            None
        }
    };
    let dates = s.get(3)?;
    Some(Ident {
        edition: digits(s[1])?,
        update: digits(s[2])?,
        issued: dates[8.min(dates.len())..16.min(dates.len())].to_vec(),
    })
}

/// An error when the cell says (field DSPM: DUNI, HUNI) that its depths or heights are not in
/// metres.  An ENC always is in metres; feet read as metres would show three times the depth and
/// the clearance there is.  DSPM is one of the first records; a cell without it passes.
pub fn check_units(b: &[u8]) -> Result<(), String> {
    let mut p = 0;
    for _ in 0..8 {
        let rec = b.get(p..p + 5).and_then(int).and_then(|n| b.get(p..p + n));
        let Some(recs) = rec.and_then(records) else {
            return Ok(());
        };
        // the first record (leader L) only describes the fields
        let data = recs.iter().filter(|(l, _)| *l == b'D');
        let mut units = data.filter_map(|(_, f)| field(f, b"DSPM")?.get(12..14));
        if let Some(&[d, h]) = units.next() {
            return if (d, h) == (1, 1) {
                Ok(())
            } else {
                Err(format!(
                    "its depths and heights are not both in metres (DSPM: DUNI {d}, HUNI {h})"
                ))
            };
        }
        p += rec.map_or(0, <[u8]>::len);
    }
    Ok(())
}

/// Fewer records in a base cell than its DSSI field says: the file is cut off (between two
/// records, which GDAL does not notice).  Some producers leave the counts 0; then this says
/// nothing.  None: complete, or it cannot be told.
fn cut_off(b: &[u8]) -> Option<String> {
    // a record over 99999 bytes does not give its length: no counting past it
    let mut p = 0;
    while p < b.len() {
        match int(b.get(p..p + 5)?)? {
            0 => return None,
            n => p += n,
        }
    }
    let recs = records(b)?;
    let data = || recs.iter().filter(|(l, _)| *l == b'D').map(|(_, f)| f);
    let info = data().find_map(|f| field(f, b"DSSI"))?.get(..35)?;
    let said = |k: usize| {
        let at = 3 + 4 * k;
        u32::from_le_bytes([info[at], info[at + 1], info[at + 2], info[at + 3]]) as usize
    };
    // features: meta, cartographic, geo and collection objects together
    let features = data().filter(|f| field(f, b"FRID").is_some()).count();
    let mut counts = vec![((0..4).map(said).sum::<usize>(), features, "feature")];
    // the vector records by their record name
    for (k, name, what) in [
        (4, 110, "isolated node"),
        (5, 120, "connected node"),
        (6, 130, "edge"),
        (7, 140, "face"),
    ] {
        let there = data()
            .filter(|f| field(f, b"VRID").and_then(|v| v.first()) == Some(&name))
            .count();
        counts.push((said(k), there, what));
    }
    let short: Vec<String> = counts
        .iter()
        .filter(|(said, there, _)| there < said)
        .map(|(said, there, what)| format!("{there} of {said} {what} records"))
        .collect();
    (!short.is_empty()).then(|| short.join(", "))
}

type Sums = Arc<HashMap<String, u32>>;

/// The checksums of the exchange set catalogues (`CATALOG.031`) around the files asked for.
#[derive(Default)]
struct Catalogs(Mutex<HashMap<PathBuf, Sums>>);

impl Catalogs {
    fn read(&self, dir: &Path) -> Sums {
        let mut seen = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(s) = seen.get(dir) {
            return s.clone();
        }
        let mut sums = HashMap::new();
        let raw = std::fs::read(dir.join(CATALOG)).unwrap_or_default();
        for (lead, f) in records(&raw).unwrap_or_default() {
            let v = field(&f, b"CATD").and_then(|v| v.get(12..)).unwrap_or(b"");
            let s: Vec<&[u8]> = v.split(|c| *c == 0x1f).collect();
            let (b'D', Some(sum)) = (lead, s.get(7)) else {
                continue;
            };
            let sum = std::str::from_utf8(sum)
                .ok()
                .filter(|t| t.bytes().all(|c| c.is_ascii_hexdigit()));
            if let Some(sum) = sum.and_then(|t| u32::from_str_radix(t, 16).ok()) {
                let name: String = s[0].iter().map(|c| char::from(*c)).collect();
                sums.insert(name.replace('\\', "/").to_uppercase(), sum);
            }
        }
        let sums = Arc::new(sums);
        seen.insert(dir.to_path_buf(), sums.clone());
        sums
    }

    /// The checksum the catalogue in the file's directory or up to 3 above gives.
    fn sum(&self, file: &Path) -> Option<u32> {
        let mut rel = file.file_name()?.to_string_lossy().into_owned();
        let mut dir = file.parent()?;
        for _ in 0..4 {
            if let Some(s) = self.read(dir).get(&rel.to_uppercase()) {
                return Some(*s);
            }
            rel = format!("{}/{rel}", dir.file_name()?.to_string_lossy());
            dir = dir.parent()?;
        }
        None
    }
}

fn number(p: &Path) -> Option<usize> {
    let e = p.extension()?.to_str()?;
    (e.len() == 3 && e.bytes().all(|c| c.is_ascii_digit()))
        .then(|| e.parse().ok())
        .flatten()
}

fn name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// True for a file name with an update number (`.001` ... `.999`).
pub fn is_update_name(p: &Path) -> bool {
    number(p).is_some_and(|n| n > 0) && !name(p).eq_ignore_ascii_case(CATALOG)
}

/// The update files next to a cell given as a file.
pub fn siblings(cell: &Path) -> std::io::Result<Vec<PathBuf>> {
    let dir = match cell.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let q = cell.with_file_name(e?.file_name());
        if is_update_name(&q) && q.file_stem() == cell.file_stem() && q.is_file() {
            out.push(q);
        }
    }
    out.sort();
    Ok(out)
}

/// What the updates of one cell come to.
#[derive(Default)]
pub struct Plan {
    /// the update files to apply, in order
    pub updates: Vec<PathBuf>,
    /// the update number of the cell after them
    pub last: usize,
    /// updates of an older edition or already contained in the cell
    pub unused: usize,
    /// the name of the update that cancels the cell
    pub withdrawn: Option<String>,
    pub errors: Vec<String>,
    /// the issue dates: of the cell, then of each of `updates` (and of those GDAL refused)
    issued: Vec<Vec<u8>>,
}

impl Plan {
    /// None: not an S-57 cell with a readable identification.
    pub fn age(&self) -> Option<Age> {
        let last = self.issued.get(self.updates.len())?;
        Some(Age::new(&self.issued[0], self.last, last))
    }
}

fn damaged(p: &Path, sum: u32, want: u32) -> String {
    format!(
        "{} is damaged: its checksum is {sum:08X}, the catalogue says {want:08X}",
        p.display()
    )
}

fn check_cell(path: &Path, updates: &[PathBuf], cats: &Catalogs) -> Plan {
    let mut c = Plan::default();
    let shown = path.display();
    let unread = |p: &Path, e| format!("{} cannot be read: {e}", p.display());
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(e) => {
            c.errors.push(unread(path, e));
            return c;
        }
    };
    if let Some(want) = cats.sum(path).filter(|w| *w != crc32(&raw)) {
        c.errors.push(damaged(path, crc32(&raw), want));
    }
    let Some(base) = ident(&raw, false) else {
        if !updates.is_empty() {
            c.errors.push(format!(
                "{shown}: edition and update number are not readable, its {} update file(s) \
                 cannot be applied",
                updates.len()
            ));
        }
        return c;
    };
    if let Some(short) = cut_off(&raw) {
        c.errors.push(format!(
            "{shown} is cut off or its producer has miscounted: it holds {short}"
        ));
    }
    c.last = base.update;
    c.issued.push(base.issued.clone());
    let mut good: BTreeMap<usize, &PathBuf> = BTreeMap::new();
    let mut bad: BTreeMap<usize, String> = BTreeMap::new();
    let mut issued: HashMap<usize, Vec<u8>> = HashMap::new();
    for q in updates {
        let num = number(q).unwrap_or(0);
        let raw = match std::fs::read(q) {
            Ok(raw) => raw,
            Err(e) => {
                bad.insert(num, unread(q, e));
                continue;
            }
        };
        if good
            .get(&num)
            .is_some_and(|g| std::fs::read(g).is_ok_and(|g| g == raw))
        {
            continue; // the same file twice
        }
        let at = q.display();
        let Some(u) = ident(&raw, true) else {
            bad.insert(
                num,
                format!("{at} is damaged: not a complete S-57 update file"),
            );
            continue;
        };
        let sum = crc32(&raw);
        if (u.edition > 0 && u.edition < base.edition)
            || (u.edition == 0 && u.issued < base.issued)
            || (u.edition == base.edition && num <= c.last)
        {
            c.unused += 1;
        } else if let Some(want) = cats.sum(q).filter(|w| *w != sum) {
            bad.insert(num, damaged(q, sum, want));
        } else if u.update != num {
            bad.insert(
                num,
                format!(
                    "{at}: the file name says update {num}, the file itself update {}",
                    u.update
                ),
            );
        } else if u.edition > base.edition {
            bad.insert(
                num,
                format!(
                    "{at} is for edition {} of the cell, but {shown} is edition {}",
                    u.edition, base.edition
                ),
            );
        } else if let Some(g) = good.get(&num) {
            bad.insert(
                num,
                format!(
                    "update {num} is there twice with different contents: {} and {at}",
                    g.display()
                ),
            );
        } else {
            good.insert(num, q);
            issued.insert(num, u.issued);
            if u.edition == 0 {
                c.withdrawn = Some(name(q));
            }
        }
    }
    if c.withdrawn.is_some() {
        c.errors.clear();
        return c;
    }
    let top = good.keys().chain(bad.keys()).max().copied().unwrap_or(0);
    let first = c.last + 1;
    let mut stop = false;
    for n in first..=top {
        if let Some(e) = bad.get(&n) {
            c.errors.push(e.clone());
            stop = true;
        } else if let Some(q) = good.get(&n) {
            if !stop {
                c.updates.push((*q).clone());
                c.issued.push(issued.remove(&n).unwrap_or_default());
            }
        } else {
            c.errors.push(format!(
                "{shown}: update {n} is missing ({}.{n:03}), but there is a later one",
                crate::s57::stem(path)
            ));
            stop = true;
        }
    }
    c.errors.extend(bad.range(..first).map(|(_, e)| e.clone()));
    c.last += c.updates.len();
    c
}

/// The S-57 cells and the update files of the input -> (a plan per cell, the updates without
/// a cell as errors).  A cell's plan holds only updates GDAL has been seen to apply.
pub fn check(cells: &[&PathBuf], updates: &[PathBuf]) -> (Vec<Plan>, Vec<String>) {
    let mut by: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for u in updates {
        by.entry(crate::s57::stem(u)).or_default().push(u.clone());
    }
    let of: Vec<Vec<PathBuf>> = cells
        .iter()
        .map(|c| by.remove(&crate::s57::stem(c)).unwrap_or_default())
        .collect();
    let cats = Catalogs::default();
    let plans = crate::par::map(cells.len(), |items| {
        items
            .map(|k| {
                let mut c = check_cell(cells[k], &of[k], &cats);
                while let (Some(q), None) = (c.updates.last(), &c.withdrawn) {
                    match applied(cells[k], &c.updates) {
                        Ok(true) => break,
                        Ok(false) => {}
                        Err(e) => {
                            // not the fault of the files: reading the cell will fail, too
                            c.errors.push(format!(
                                "the update files of {} cannot be applied: {e}",
                                cells[k].display()
                            ));
                            c.last -= c.updates.len();
                            c.updates.clear();
                            break;
                        }
                    }
                    c.errors.push(format!(
                        "{}: GDAL cannot apply its update files up to {}",
                        cells[k].display(),
                        name(q)
                    ));
                    c.updates.pop();
                    c.last -= 1;
                }
                (k, c)
            })
            .collect()
    });
    let mut errors = Vec::new();
    for (stem, q) in &by {
        // else no S-57 file, or it cancels a cell that is not here
        let raw = match std::fs::read(&q[0]) {
            Ok(raw) => raw,
            Err(e) => {
                errors.push(format!("{} cannot be read: {e}", q[0].display()));
                continue;
            }
        };
        let id = ident(&raw, true);
        if id.is_some_and(|u| u.edition != 0) {
            errors.push(format!(
                "{} is an update, but its cell {stem}.000 is not in the input",
                q[0].display()
            ));
        }
    }
    (plans, errors)
}

/// True when GDAL gives the cell the number of the last of these update files.
/// An error when the files cannot be copied for GDAL.
fn applied(cell: &Path, updates: &[PathBuf]) -> Result<bool, String> {
    let want = updates.last().and_then(|q| number(q));
    let got = crate::s57::update_number(Staged::new(cell, updates)?.cell());
    Ok(got.is_some() && got == want)
}

/// A temporary directory with a copy of the cell and exactly the given updates, renumbered
/// from `.001`: GDAL applies what lies next to the cell from `.001` on.  Removed on drop.
pub struct Staged {
    dir: PathBuf,
    cell: PathBuf,
}

impl Staged {
    pub fn new(cell: &Path, updates: &[PathBuf]) -> Result<Staged, String> {
        Self::copy(cell, updates).map_err(|e| {
            format!(
                "copying it to the temporary directory {} failed: {e}",
                std::env::temp_dir().display()
            )
        })
    }

    fn copy(cell: &Path, updates: &[PathBuf]) -> std::io::Result<Staged> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let d = std::env::temp_dir().join(format!("enc2nvx-{}-{n}", std::process::id()));
            match std::fs::create_dir(&d) {
                Ok(()) => break d,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        };
        let s = Staged {
            cell: dir.join(name(cell)),
            dir,
        };
        std::fs::copy(cell, &s.cell)?;
        for (i, u) in updates.iter().enumerate() {
            std::fs::copy(u, s.cell.with_extension(format!("{:03}", i + 1)))?;
        }
        Ok(s)
    }

    pub fn cell(&self) -> &Path {
        &self.cell
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A data record with one field of `body` (ISO 8211 layout: leader, directory, fields).
    fn record(lead: char, tag: &str, body: &str) -> Vec<u8> {
        let body = format!("{body}\x1e");
        let base = 24 + 4 + 5 + 5 + 1;
        format!(
            "{:05} {lead}     {base:05}   5504{tag}{:05}{:05}\x1e{body}",
            base + body.len(),
            body.len(),
            0
        )
        .into_bytes()
    }

    /// A file with nothing but the identification of a cell or update.
    fn data_set(edition: usize, update: usize, issued: &str) -> Vec<u8> {
        let mut out = record('L', "0000", "");
        let id = format!("1234567X.000\x1f{edition}\x1f{update}\x1f{issued}{issued}");
        out.extend(record('D', "DSID", &id));
        out
    }

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The plan of X.000 (edition, update) with these update files.
    fn plan(test: &str, cell: (usize, usize), files: &[(usize, Vec<u8>)]) -> Plan {
        let d = std::env::temp_dir().join(format!("enc2nvx-test-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&d).expect("temporary directory");
        let d = Dir(d);
        let x = d.0.join("X.000");
        std::fs::write(&x, data_set(cell.0, cell.1, "20250101")).expect("cell");
        for (n, raw) in files {
            std::fs::write(d.0.join(format!("X.{n:03}")), raw).expect("update");
        }
        check_cell(&x, &siblings(&x).expect("listed"), &Catalogs::default())
    }

    fn up(edition: usize, n: usize) -> (usize, Vec<u8>) {
        (n, data_set(edition, n, "20250601"))
    }

    #[test]
    fn only_metres_are_accepted() {
        let cell = |d: char, h: char| {
            let mut b = record('L', "DSPM", "1600;&   Data set parameter field");
            b.extend(data_set(1, 0, "20260101"));
            let body = format!("123456789012{d}{h}\u{1}");
            b.extend(record('D', "DSPM", &body));
            b
        };
        assert_eq!(check_units(&cell('\u{1}', '\u{1}')), Ok(()));
        for (d, h) in [('\u{1}', '\u{2}'), ('\u{3}', '\u{1}'), ('\0', '\0')] {
            assert!(check_units(&cell(d, h)).unwrap_err().contains("not both"));
        }
        // no such field, no records: other checks judge these
        assert_eq!(check_units(&data_set(1, 0, "20260101")), Ok(()));
        assert_eq!(check_units(b"not a cell"), Ok(()));
    }

    #[test]
    fn updates_in_sequence_are_used() {
        let p = plan("seq", (2, 0), &[up(2, 1), up(2, 2)]);
        assert_eq!((p.updates.len(), p.last, p.errors.len()), (2, 2, 0));
        // a re-issue holds the first three; the old edition is left aside
        let p = plan("reissue", (2, 3), &[up(2, 1), up(2, 3), up(2, 4), up(1, 9)]);
        assert_eq!((p.updates.len(), p.last, p.unused), (1, 4, 3));
        assert!(p.errors.is_empty(), "{:?}", p.errors);
    }

    #[test]
    fn a_gap_and_damage_are_errors_and_end_the_sequence() {
        let p = plan("gap", (2, 0), &[up(2, 1), up(2, 3)]);
        assert_eq!((p.updates.len(), p.last), (1, 1));
        assert!(p.errors[0].contains("update 2 is missing (X.002)"));
        let mut cut = up(2, 2);
        cut.1.pop();
        let p = plan("cut", (2, 0), &[up(2, 1), cut, up(2, 3)]);
        assert_eq!(p.updates.len(), 1);
        assert!(p.errors[0].contains("not a complete S-57 update file"));
        let p = plan("number", (2, 0), &[(1, up(2, 2).1)]);
        assert!(p.errors[0].contains("the file itself update 2"));
        let p = plan("edition", (2, 0), &[up(3, 1)]);
        assert!(p.errors[0].contains("is for edition 3"));
    }

    #[test]
    fn a_cancelled_cell_is_withdrawn() {
        let p = plan("cancel", (2, 0), &[up(2, 1), up(0, 2)]);
        assert_eq!(p.withdrawn.as_deref(), Some("X.002"));
        // the cancellation of an earlier edition says nothing about this one
        let p = plan("old", (2, 0), &[(1, data_set(0, 1, "20240101"))]);
        assert_eq!((p.withdrawn, p.unused), (None, 1));
    }

    #[test]
    fn a_cell_cut_between_records_is_noticed() {
        // one geo object, one edge; the counts are binary, so no text but bytes
        let cell = |geo: u32, edges: u32| {
            let mut b = data_set(1, 0, "20250101");
            let mut info = record('D', "DSSI", &"\0".repeat(35));
            let at = info.len() - 36;
            info[at + 3 + 8..at + 3 + 12].copy_from_slice(&geo.to_le_bytes());
            info[at + 3 + 24..at + 3 + 28].copy_from_slice(&edges.to_le_bytes());
            b.extend(info);
            let mut edge = record('D', "VRID", "        ");
            let at = edge.len() - 9;
            edge[at] = 130;
            b.extend(edge);
            let whole = b.len();
            b.extend(record('D', "FRID", "            "));
            (b, whole)
        };
        let (b, last) = cell(1, 1);
        assert_eq!(cut_off(&b), None);
        assert_eq!(
            cut_off(&b[..last]).as_deref(),
            Some("0 of 1 feature records")
        );
        assert_eq!(
            cut_off(&cell(1, 2).0).as_deref(),
            Some("1 of 2 edge records")
        );
        // no counts given: nothing to compare
        assert_eq!(cut_off(&cell(0, 0).0[..last]), None);
        let d = std::env::temp_dir().join(format!("enc2nvx-test-short-{}", std::process::id()));
        std::fs::create_dir_all(&d).expect("temporary directory");
        let d = Dir(d);
        let x = d.0.join("X.000");
        std::fs::write(&x, &b[..last]).expect("cell");
        let p = check_cell(&x, &[], &Catalogs::default());
        assert!(p.errors[0].contains("is cut off or"), "{:?}", p.errors);
    }

    #[test]
    fn the_catalogue_checksum_is_compared() {
        let d = std::env::temp_dir().join(format!("enc2nvx-test-crc-{}", std::process::id()));
        std::fs::create_dir_all(d.join("X")).expect("temporary directory");
        let d = Dir(d);
        let raw = data_set(1, 0, "20250101");
        let x = d.0.join("X").join("X.000");
        std::fs::write(&x, &raw).expect("cell");
        for (sum, errors) in [(crc32(&raw), 0), (crc32(&raw) ^ 1, 1)] {
            let e = "\x1f";
            let id = format!("CD0000000001X\\X.000{e}{e}V{e}BIN{e}{e}{e}{e}{sum:08X}{e}");
            let cat = [record('L', "0000", ""), record('D', "CATD", &id)].concat();
            std::fs::write(d.0.join(CATALOG), cat).expect("catalogue");
            let p = check_cell(&x, &[], &Catalogs::default());
            assert_eq!(p.errors.len(), errors, "{:?}", p.errors);
        }
    }
}
