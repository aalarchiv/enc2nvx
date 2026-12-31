// SPDX-License-Identifier: AGPL-3.0-or-later
//! The output directory: what may be written where.
//!
//! Charts go into a new or empty directory, or into one that already holds charts sealed with
//! the same key.  A plotter opens a card with one key, so charts of two keys never share a
//! directory.  A file that exists is replaced only when the user says so.
//!
//! Nothing of a chart that is already there is decoded: its seal is compared with the seal
//! the new charts get, byte by byte.

use crate::seal;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

/// The chart files in `dir` and the folders below it, sorted.  A name counts without regard to
/// upper and lower case, as on an SD card.
fn chart_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut v = Vec::new();
    for n in names(dir)? {
        let p = dir.join(&n);
        // links to folders are not followed: they could lead back
        if std::fs::symlink_metadata(&p)?.is_dir() {
            v.extend(chart_files(&p)?);
        } else if [".nv2", ".nv3"]
            .iter()
            .any(|e| n.to_ascii_lowercase().ends_with(e))
        {
            v.push(p);
        }
    }
    v.sort();
    Ok(v)
}

fn names(dir: &Path) -> std::io::Result<Vec<String>> {
    match std::fs::read_dir(dir) {
        Ok(d) => d
            .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect(),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// The directory of the chart files in a card directory.
pub fn charts_dir(out: &Path) -> PathBuf {
    out.join("Navionic").join("Charts")
}

/// The number of chart files of the card directory `out`.
pub fn count_charts(out: &Path) -> Result<usize, String> {
    chart_files(&charts_dir(out))
        .map(|v| v.len())
        .map_err(|e| format!("cannot inspect {}: {e}", out.display()))
}

/// May charts sealed with `key` and `mix` be written into `out`?  Returns the number of charts
/// that are there already (0: new or empty directory), or why not.  Changes nothing.
pub fn check(out: &Path, key: &[u8], mix: &[u8; 4]) -> Result<usize, String> {
    let shown = out.display();
    let unreadable = |e: std::io::Error| format!("cannot inspect --out {shown}: {e}");
    match std::fs::metadata(out) {
        Ok(m) if !m.is_dir() => return Err(format!("--out {shown} exists and is not a directory")),
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {
            // a link to nowhere is there, but leads to no directory
            return match std::fs::symlink_metadata(out) {
                Ok(_) => Err(format!("--out {shown} exists and is not a directory")),
                Err(_) => Ok(0),
            };
        }
        Err(e) => return Err(unreadable(e)),
    }
    let mut there = names(out).map_err(unreadable)?;
    if there.is_empty() {
        return Ok(0);
    }
    let dir = charts_dir(out);
    let charts = chart_files(&dir).map_err(unreadable)?;
    if charts.is_empty() {
        there.sort();
        there.truncate(8);
        return Err(format!(
            "--out {shown} is not empty ({}) and holds no charts in Navionic/Charts -- choose a \
             new or empty directory, or one with charts of the same key",
            there.join(", ")
        ));
    }
    let want = seal::signature(key, mix);
    for p in &charts {
        let mut head = Vec::new();
        std::fs::File::open(p)
            .and_then(|f| f.take(seal::HEADER_END as u64).read_to_end(&mut head))
            .map_err(|e| format!("cannot read {}: {e}", p.display()))?;
        if seal::stored(&head) != Some(&want[..]) {
            return Err(format!(
                "{} has another key than the new charts (or is damaged) -- a plotter reads only \
                 charts of one key on a card; choose a new or empty directory, or give the key \
                 of that card (--seal-cid, --seal-key)",
                p.display()
            ));
        }
    }
    Ok(charts.len())
}

/// The name in `dir` that is `name` without regard to upper and lower case.
fn taken(there: &[String], name: &str) -> Option<String> {
    let same = |n: &&String| n.eq_ignore_ascii_case(name);
    there
        .iter()
        .find(|n| *n == name)
        .or_else(|| there.iter().find(same))
        .cloned()
}

/// The names for the reports of this run: `names` as they are, or all with the first free number
/// (`report2.txt`) when one of them is taken.  With `overwrite` always as they are.
pub fn report_names(out: &Path, wanted: &[&str], overwrite: bool) -> Result<Vec<String>, String> {
    let there = names(out).map_err(|e| format!("cannot inspect {}: {e}", out.display()))?;
    let numbered = |k: usize| -> Vec<String> {
        wanted
            .iter()
            .map(|n| match n.split_once('.') {
                Some((stem, ext)) if k > 1 => format!("{stem}{k}.{ext}"),
                _ => (*n).to_string(),
            })
            .collect()
    };
    let free = |v: &Vec<String>| v.iter().all(|n| taken(&there, n).is_none());
    if overwrite {
        return Ok(numbered(1));
    }
    // 8.3 names: "report99.txt" is the last one
    (1..100)
        .map(numbered)
        .find(free)
        .ok_or_else(|| format!("{} holds 99 reports: delete old ones", out.display()))
}

/// Where the files go: a file that is there under the same name (upper and lower case do not
/// count) is an error, or with `overwrite` the target -> (path, replaces a file).
pub fn targets(
    dir: &Path,
    files: &[String],
    overwrite: bool,
) -> Result<Vec<(PathBuf, bool)>, String> {
    let there = names(dir).map_err(|e| format!("cannot inspect {}: {e}", dir.display()))?;
    let mut hit = Vec::new();
    let mut to = Vec::new();
    for f in files {
        let old = taken(&there, f);
        let path = dir.join(old.as_ref().unwrap_or(f));
        if old.is_some() {
            if std::fs::metadata(&path).is_ok_and(|m| !m.is_file()) {
                return Err(format!("{} is not a file", path.display()));
            }
            hit.push(f.as_str());
        }
        to.push((path, old.is_some()));
    }
    if !hit.is_empty() && !overwrite {
        let more = hit.len().saturating_sub(8);
        hit.truncate(8);
        return Err(format!(
            "{} already holds {}{} -- pass --overwrite to replace {}",
            dir.display(),
            hit.join(", "),
            if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            },
            if hit.len() + more == 1 { "it" } else { "them" }
        ));
    }
    Ok(to)
}

/// Write all files or none: each one first under a temporary name next to its place, then all
/// are renamed.  A full disk thus neither leaves half a card nor costs an existing file.
pub fn write_all(files: &[(PathBuf, Vec<u8>)]) -> Result<(), String> {
    let temp = |p: &Path| {
        let mut n = p.file_name().unwrap_or_default().to_os_string();
        n.push(".part");
        p.with_file_name(n)
    };
    for (i, (path, bytes)) in files.iter().enumerate() {
        let t = temp(path);
        let made = std::fs::File::create_new(&t);
        let mine = i + usize::from(made.is_ok());
        if let Err(e) = made.and_then(|mut f| f.write_all(bytes)) {
            for (p, _) in &files[..mine] {
                let _ = std::fs::remove_file(temp(p));
            }
            return Err(format!("{}: {e} -- no charts written", t.display()));
        }
    }
    for (i, (path, _)) in files.iter().enumerate() {
        if let Err(e) = std::fs::rename(temp(path), path) {
            for (p, _) in &files[i..] {
                let _ = std::fs::remove_file(temp(p));
            }
            return Err(format!(
                "{}: {e} -- {i} of {} files were written",
                path.display(),
                files.len()
            ));
        }
    }
    Ok(())
}
