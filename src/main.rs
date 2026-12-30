// SPDX-License-Identifier: AGPL-3.0-or-later
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // --help counts anywhere on the line, not only as the first argument
    if args.iter().any(|a| a == "--help" || a == "-h") {
        args = vec!["--help".to_string()];
    }
    if let Some(k) = args.iter().position(|a| a == "--threads") {
        match args.get(k + 1).and_then(|v| v.parse::<usize>().ok()) {
            Some(n) if n >= 1 => enc2nvx::par::set_threads(n),
            _ => {
                enc2nvx::say_err!("enc2nvx: --threads needs a number >= 1 (see --help)");
                return ExitCode::from(1);
            }
        }
        args.drain(k..k + 2);
    }
    match args.first().map(String::as_str) {
        Some("--version") | Some("-V") => {
            enc2nvx::say!("enc2nvx {}", enc2nvx::VERSION);
            ExitCode::SUCCESS
        }
        Some("--help") | None => {
            enc2nvx::say!("enc2nvx {} -- {HELP}", enc2nvx::VERSION);
            ExitCode::SUCCESS
        }
        Some(_) => convert(&args),
    }
}

/// The command line of a conversion.
struct Args {
    input: Vec<PathBuf>,
    sonar: Vec<PathBuf>,
    out: PathBuf,
    force: bool,
    layout: enc2nvx::layout::Options,
    nested: bool,
    date: Option<String>,
    producer: String,
    seal_key: Vec<u8>,
    seal_mix: [u8; 4],
}

/// Parse a hex string into bytes.  Forgiving: an optional `0x`/`0X` prefix, any spaces, and
/// upper or lower case are all accepted.  `what` names the option in errors; the value itself
/// is never echoed (the seal value stays out of messages and reports).
fn parse_hex(what: &str, v: &str) -> Result<Vec<u8>, String> {
    let packed: String = v.chars().filter(|c| !c.is_whitespace()).collect();
    let digits = packed
        .strip_prefix("0x")
        .or_else(|| packed.strip_prefix("0X"))
        .unwrap_or(&packed);
    if digits.is_empty() || digits.len() % 2 != 0 || !digits.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(format!(
            "{what} needs an even number of hex digits (0-9, a-f), \
             spaces and a leading 0x optional"
        ));
    }
    Ok((0..digits.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&digits[i..i + 2], 16).expect("checked hex"))
        .collect())
}

/// `--seal-mix`: exactly four bytes.
fn parse_seal_mix(v: &str) -> Result<[u8; 4], String> {
    let b = parse_hex("--seal-mix", v)?;
    <[u8; 4]>::try_from(b.as_slice())
        .map_err(|_| "--seal-mix needs exactly 4 bytes (8 hex digits), e.g. fa12340b".to_string())
}

/// `--seal-key`: a Blowfish key, 4..=56 bytes.
fn parse_seal_key(v: &str) -> Result<Vec<u8>, String> {
    let b = parse_hex("--seal-key", v)?;
    if !(4..=56).contains(&b.len()) {
        return Err(
            "--seal-key needs 4 to 56 bytes (8 to 112 hex digits); the default demo key is \
             20 bytes"
                .to_string(),
        );
    }
    Ok(b)
}

/// `--seal-cid`: a card's 16-byte identifier, as the operating system reports it.  Its last
/// byte (a CRC-7 check byte) is recomputed to the value the chart engine expects, so it need
/// not be adjusted by hand; the result is the 16-byte chart key.
fn parse_seal_cid(v: &str) -> Result<Vec<u8>, String> {
    let b = parse_hex("--seal-cid", v)?;
    let id = <[u8; 16]>::try_from(b.as_slice()).map_err(|_| {
        "--seal-cid needs exactly 16 bytes (32 hex digits): the card's own identifier".to_string()
    })?;
    Ok(enc2nvx::seal::normalize_id(&id).to_vec())
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut input = Vec::new();
    let mut sonar = Vec::new();
    let mut out = None;
    let mut force = false;
    let mut layout = enc2nvx::layout::Options::default();
    let mut nested = true;
    let mut date = None;
    let mut producer = enc2nvx::encode::DEFAULT_PRODUCER.to_string();
    let mut seal_key = enc2nvx::seal::KEY.to_vec();
    let mut seal_mix = enc2nvx::seal::MIX;
    let mut seal_key_given = false;
    let mut seal_cid_given = false;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{arg} needs a value"));
        let int = |v: &String| {
            v.parse::<i64>()
                .map_err(|_| format!("{arg} needs a number, not {v:?}"))
        };
        match arg.as_str() {
            "-o" | "--out" => out = Some(PathBuf::from(value()?)),
            "--sonar" => sonar.push(PathBuf::from(value()?)),
            "--force" => force = true,
            "--date" => date = Some(value()?.clone()),
            "--producer" => producer = value()?.clone(),
            "--seal-key" => {
                seal_key = parse_seal_key(value()?)?;
                seal_key_given = true;
            }
            "--seal-cid" => {
                seal_key = parse_seal_cid(value()?)?;
                seal_cid_given = true;
            }
            "--seal-mix" => seal_mix = parse_seal_mix(value()?)?,
            "--zmin" => layout.zmin = int(value()?)?,
            "--overview" => layout.overview = int(value()?)?,
            "--max-blocks" => {
                let n = usize::try_from(int(value()?)?);
                layout.max_blocks = Some(n.map_err(|_| format!("{arg} must be >= 0"))?);
            }
            "--no-usage-bands" => layout.usage_bands = false,
            "--ignore-errors" => layout.ignore_errors = true,
            "--promote-marks" => layout.promote_marks = true,
            "--nested-areas" => {
                nested = match value()?.as_str() {
                    "cut" => true,
                    "keep" => false,
                    v => return Err(format!("{arg} is cut or keep, not {v:?}")),
                }
            }
            a if a.starts_with('-') => return Err(format!("unknown option {arg:?}")),
            _ => input.push(arg.into()),
        }
    }
    if input.is_empty() {
        return Err("no input given".into());
    }
    if seal_key_given && seal_cid_given {
        return Err(
            "--seal-key and --seal-cid cannot be used together: --seal-key gives the \
                    chart key verbatim, --seal-cid gives a card identifier to recompute into \
                    one; pass only one"
                .into(),
        );
    }
    Ok(Args {
        input,
        sonar,
        out: out.ok_or("no --out DIR given")?,
        force,
        layout,
        nested,
        date,
        producer,
        seal_key,
        seal_mix,
    })
}

/// The guard of the output directory: it must not exist or be empty.  A non-empty one is
/// refused unless `force`; then it is moved aside to `<out>.backup-<UTC time>` (nothing is
/// deleted) -> the backup path.  Runs before the conversion; the move happens after it.
fn out_dir_guard(out: &Path, force: bool) -> Result<Option<PathBuf>, String> {
    let shown = out.display();
    let meta = match std::fs::symlink_metadata(out) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot inspect --out {shown}: {e}")),
    };
    if !meta.is_dir() {
        return Err(format!("--out {shown} exists and is not a directory"));
    }
    let mut entries: Vec<String> = std::fs::read_dir(out)
        .and_then(|d| {
            d.map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
                .collect()
        })
        .map_err(|e| format!("cannot inspect --out {shown} ({e}) -- refusing to write"))?;
    if entries.is_empty() {
        return Ok(None);
    }
    entries.sort();
    if !force {
        entries.truncate(8);
        return Err(format!(
            "--out {shown} is not empty ({}) -- pass --force to move it aside to \
             {shown}.backup-<time> and write a new card",
            entries.join(", ")
        ));
    }
    let Some(name) = out.file_name() else {
        return Err(format!("--force needs a named directory, not {shown}"));
    };
    let stamp: String = enc2nvx::report::now_stamp()
        .chars()
        .filter(char::is_ascii_digit)
        .collect();
    let backup = out.with_file_name(format!(
        "{}.backup-{}-{}",
        name.to_string_lossy(),
        &stamp[..8],
        &stamp[8..]
    ));
    if backup.exists() {
        return Err(format!(
            "{} exists already -- try again in a second",
            backup.display()
        ));
    }
    Ok(Some(backup))
}

fn convert_usage(why: &str) -> ExitCode {
    enc2nvx::say_err!("enc2nvx: {why}\nusage: {USAGE}\ntry: enc2nvx --help");
    ExitCode::from(1)
}

const USAGE: &str = "enc2nvx INPUT... --out DIR [options]";

/// The text of `--help` after the version.  Every option is explained here;
/// `tests/smoke.sh` holds the list.
const HELP: &str = "\
converts electronic charts (S-57 ENC) into nv2 chart files

usage: enc2nvx INPUT... --out DIR [options]

examples:
  enc2nvx ENC_ROOT --out card
  enc2nvx ENC_ROOT harbour.S57 notes.geojson --out card

INPUT: one or more files or directories, formats mixed as you like:
  ENC cells (.000) with their update files (.001, .002 ...), which are applied; a
    missing or damaged one is an error; a cell withdrawn by its producer is left out
  OpenCPN SENC cells
  GeoJSON files (.geojson); together with cells they are drawn on all zoom levels
  directories, such as ENC_ROOT: everything of the above in them is converted

Sonar charts: with --sonar the survey data in INPUT also goes into sonar chart files
(.nv3), which a plotter draws when its sonar chart option is on. They are complete
charts; where the depth areas of the survey data cover them, their depth areas,
contours and soundings come from the survey data (ENC, SENC or GeoJSON with the
classes DEPARE, DEPCNT, SOUNDG; other classes are ignored). Only the area around the
survey is written: elsewhere, and zoomed out, a plotter shows its built-in map until
the sonar chart option is switched off.

The chart files are written to DIR/Navionic/Charts. DIR/report.txt lists what was
converted and what was left out (DIR/report.jsn: the same for programs);
DIR/sonar.txt and sonar.jsn are the reports of the sonar chart files.

options:
  -o, --out DIR      output directory (required); must be new or empty
  --sonar INPUT      survey data for sonar chart files (experimental); switch the
                     sonar chart option off away from the survey: detailed charts are
                     hidden there; repeat it for more inputs
  --force            if DIR is not empty, rename it to DIR.backup-<time> first
  --ignore-errors    convert although update files are missing or damaged or a cell
                     cannot be read: such a cell is as of its last good update or
                     left out; report.txt names every error (exit code 2)
  -h, --help         show this help
  -V, --version      show the version

advanced options (normally not needed):
  --date YYYYMMDDHHMMSS
                     chart date, UTC (default: now); the same input, options,
                     program version and date always give the same files
  --producer TEXT    producer name stored in the charts (default: enc2nvx)
  --threads N        number of CPU threads (default: all); does not change the result
  --max-blocks N     split a chart into several files of at most N map tiles each
                     (default: no split)
  --zmin N           zoom level of the detailed tiles (default: 6); higher = larger
                     tiles; not used if the input has several usage bands
  --overview N       coarsest zoom level with an overview (default: 11, 0 = none)
  --no-usage-bands   treat all cells as one scale; by default each S-57 usage band
                     (overview ... berthing) gets its own zoom levels
  --promote-marks    show rocks, wrecks, obstructions, buoys, beacons and lights one
                     zoom step earlier when zooming in. Benefit: dangers and marked
                     channels are already visible on the wider view used for planning
                     and coastal passages, where the coarser chart often leaves them
                     out. Coastline and depths stay those of the coarser chart, and
                     marks the source reserves for larger scales stay hidden: water
                     without a mark is not proven clear. Needs cells of several usage
                     bands. Off by default: the view gets busier, and good coarse
                     charts already hold the marks that matter
  --nested-areas cut|keep
                     a depth area inside another one: cut it out of the outer area
                     (default) or keep both as they are
  --seal-key HEX     chart key for the seal (hex), used verbatim. Default: the public demo
                     key, twenty ASCII '0' (3030...30); with it the chart loads in the chart
                     engine with no card. Mutually exclusive with --seal-cid
  --seal-cid HEX     bind the chart to one SD card: the card's own 16-byte identifier, exactly
                     as the operating system reports it (32 hex digits). Its last byte is a
                     check byte, recomputed for you, so the value needs no adjustment by hand.
                     The chart then loads only on that card. Mutually exclusive with --seal-key.
                     Per-card distribution is otherwise outside this tool's scope
  --seal-mix HEX     mix constant for the seal (hex, 4 bytes). Default: fa12340b, derived
                     from the demo cell's own clear bytes (S_tail XOR K_tail). It is a
                     fixed interoperability constant the chart engine uses, the same for
                     every card; normally leave it unset. Accepts spaces and a leading 0x,
                     any case

The charts are NOT FOR NAVIGATION: use official charts to navigate.

exit codes:
  0  charts written, nothing left out
  2  charts written, but some features were left out or errors ignored
     (see report.txt)
  1  error, no charts written

license: AGPL-3.0-or-later (GNU Affero General Public License, version 3 or
  later), <https://www.gnu.org/licenses/agpl-3.0.html>. This is free software: you
  may change and redistribute it under that license. There is no warranty.";

/// `<input>... --out DIR [options]`: the card directory -- DIR/Navionic/Charts/*.nv2 sealed
/// with the constant key (header mask 0), DIR/report.txt + report.jsn, both dated --date (or
/// now): the same input, version and date give the same bytes.  Exit 0: written, nothing
/// dropped; 2: written, the report names dropped features (a warning on stderr says so);
/// 1: nothing written.
fn convert(args: &[String]) -> ExitCode {
    let a = match parse_args(args) {
        Ok(a) => a,
        Err(e) => return convert_usage(&e),
    };
    let out = &a.out;
    let fail = |e: String| {
        enc2nvx::say_err!("enc2nvx: error: {e}");
        ExitCode::from(1)
    };
    let date = match &a.date {
        Some(d) => match enc2nvx::clock::check_date(d) {
            Ok(()) => d.clone(),
            Err(e) => return fail(e),
        },
        None => enc2nvx::clock::now_utc(),
    };
    if let Err(e) = enc2nvx::clock::check_producer(&a.producer) {
        return fail(e);
    }
    if let Some(p) = a.sonar.iter().find(|p| !p.exists()) {
        return fail(format!("sonar input not found: {}", p.display()));
    }
    if !a.sonar.is_empty() && date.as_str() < enc2nvx::sonar::MIN_DATE {
        return fail(
            "--sonar needs a --date after 2002-11-25: plotters load no older .nv3 file".into(),
        );
    }
    // fail fast on the output guard, before the conversion
    let backup = match out_dir_guard(out, a.force) {
        Ok(b) => b,
        Err(e) => return fail(e),
    };
    let o = enc2nvx::encode::WriteOptions {
        date,
        producer: a.producer,
        seal_key: a.seal_key,
        seal_mix: a.seal_mix,
    };
    let (lay, rep) = match enc2nvx::layout::plan_input(&a.input, &a.layout, a.nested) {
        Ok(v) => v,
        Err(e) => return fail(e.to_string()),
    };
    let mut files = match enc2nvx::encode::build_files(&lay, &o) {
        Ok(f) => f,
        Err(e) => return fail(e.to_string()),
    };
    drop(lay);
    let mut reports = vec![(REPORT_TXT, REPORT_JSN, rep)];
    if !a.sonar.is_empty() {
        let base = |n: &str| n.trim_end_matches(".nv2").to_string();
        let used = files.iter().map(|(n, _)| base(n)).collect();
        let made = enc2nvx::layout::plan_sonar(&a.input, &a.sonar, &a.layout, a.nested, &used)
            .map_err(|e| e.to_string())
            .and_then(|(lay, rep)| {
                let f = enc2nvx::encode::build_files(&lay, &o).map_err(|e| e.to_string())?;
                Ok((f, rep))
            });
        match made {
            Ok((f, rep)) => {
                files.extend(f);
                reports.push((SONAR_TXT, SONAR_JSN, rep));
            }
            Err(e) => return fail(e),
        }
    }
    let stamp = enc2nvx::report::date_stamp(&o.date);
    let mut written = Vec::new();
    let mut totals = Vec::new();
    for (txt, jsn, rep) in &reports {
        match rep.check() {
            Ok(t) => totals.push((*txt, t)),
            Err(e) => return fail(e),
        }
        let mut j = String::new();
        enc2nvx::pyfmt::json_pretty(&rep.to_value(enc2nvx::report::head_at(&stamp)), 0, &mut j);
        written.push((out.join(txt), rep.to_text("enc2nvx", &stamp).into_bytes()));
        written.push((out.join(jsn), j.into_bytes()));
    }
    if let Some(b) = &backup {
        if let Err(e) = std::fs::rename(out, b) {
            return fail(format!(
                "moving {} aside to {}: {e}",
                out.display(),
                b.display()
            ));
        }
        enc2nvx::say!(
            "[enc2nvx] the existing {} moved to {}",
            out.display(),
            b.display()
        );
    }
    let charts = out.join("Navionic").join("Charts");
    if let Err(e) = std::fs::create_dir_all(&charts) {
        return fail(format!("{}: {e}", charts.display()));
    }
    for (name, img) in files {
        enc2nvx::say!(
            "[enc2nvx] chart file {}: {} bytes",
            charts.join(&name).display(),
            img.len()
        );
        written.push((charts.join(name), img));
    }
    for (i, (path, bytes)) in written.iter().enumerate() {
        if let Err(e) = std::fs::write(path, bytes) {
            // a full disk, for example: leave no half card that looks like a good one
            // (the directory was new or empty, so these files are all from this run)
            for (p, _) in &written[..=i] {
                let _ = std::fs::remove_file(p);
            }
            return fail(format!("{}: {e} -- no charts written", path.display()));
        }
    }
    for (txt, t) in &totals {
        enc2nvx::say!(
            "[enc2nvx] {}: {} -- input {} = written {} + dropped {} + skipped {}",
            if *txt == SONAR_TXT {
                "sonar chart report"
            } else {
                "report"
            },
            out.join(txt).display(),
            t.all.input,
            t.all.written,
            t.all.dropped,
            t.all.skipped
        );
    }
    if totals[0]
        .1
        .by_class
        .iter()
        .any(|(c, n)| c == "SBDARE" && n.written > 0)
    {
        enc2nvx::say!("[enc2nvx] plotter hint: {}", enc2nvx::report::SEABED_HINT);
    }
    let mut said: Vec<&str> = Vec::new();
    for w in reports.iter().flat_map(|(_, _, r)| &r.warnings) {
        let shown = [enc2nvx::report::INPUT_ERROR, enc2nvx::report::WITHDRAWN];
        if shown.contains(&w.kind.as_str()) && !said.contains(&w.detail.as_str()) {
            enc2nvx::say_err!("enc2nvx: warning: {}", w.detail);
            said.push(&w.detail);
        }
    }
    for (txt, t) in &totals {
        if t.all.dropped > 0 {
            enc2nvx::say_err!(
                "enc2nvx: warning: {} input feature(s) dropped -- they are listed in {} (exit code 2)",
                t.all.dropped,
                out.join(txt).display()
            );
        }
    }
    ExitCode::from(
        reports
            .iter()
            .map(|(_, _, r)| r.exit_code())
            .max()
            .unwrap_or(0),
    )
}

/// The report files in the card root (8.3 names).
const REPORT_TXT: &str = "report.txt";
const REPORT_JSN: &str = "report.jsn";
/// The reports of the sonar chart files.
const SONAR_TXT: &str = "sonar.txt";
const SONAR_JSN: &str = "sonar.jsn";
