// SPDX-License-Identifier: AGPL-3.0-or-later
#![forbid(unsafe_code)]

use enc2nvx::outdir;
use std::path::PathBuf;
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
    if !enc2nvx::is_release() {
        enc2nvx::say_err!(
            "enc2nvx: warning: this is a development build ({}), not a release",
            enc2nvx::VERSION
        );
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
        Some("activate") => activate(&args[1..]),
        Some("raster") => raster(&args[1..]),
        Some(_) => convert(&args),
    }
}

/// The command line of a conversion.
struct Args {
    input: Vec<PathBuf>,
    sonar: Vec<PathBuf>,
    out: PathBuf,
    overwrite: bool,
    layout: enc2nvx::layout::Options,
    nested: bool,
    date: Option<String>,
    producer: String,
    title: Option<String>,
    seal_key: Vec<u8>,
    seal_mix: [u8; 4],
    /// the SD card the validity file is made for
    card_id: Option<[u8; 16]>,
    valid_until: Option<String>,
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

/// `--card-id`: the id of an SD card, or `auto` = that of the card in the reader.
fn parse_card_id(v: &str) -> Result<[u8; 16], String> {
    let v = if v.eq_ignore_ascii_case("auto") {
        enc2nvx::card::read_id(std::path::Path::new("/sys/block"))?
    } else {
        v.to_string()
    };
    let b = parse_hex("--card-id", &v)?;
    let id = <[u8; 16]>::try_from(b.as_slice())
        .map_err(|_| "--card-id needs exactly 16 bytes (32 hex digits), or auto".to_string())?;
    Ok(enc2nvx::seal::normalize_id(&id))
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut input = Vec::new();
    let mut sonar = Vec::new();
    let mut out = None;
    let mut overwrite = false;
    let mut layout = enc2nvx::layout::Options::default();
    let mut nested = true;
    let mut date = None;
    let mut producer = enc2nvx::encode::DEFAULT_PRODUCER.to_string();
    let mut title = None;
    let mut seal_key = enc2nvx::seal::KEY.to_vec();
    let mut seal_mix = enc2nvx::seal::MIX;
    let mut seal_key_given = false;
    let mut seal_cid_given = false;
    let mut card_id = None;
    let mut valid_until = None;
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
            "--force" | "--overwrite" => overwrite = true,
            "--date" => date = Some(value()?.clone()),
            "--vendor" | "--producer" => producer = value()?.clone(),
            "--chart-title" => {
                let v = value()?;
                title = (!v.is_empty()).then(|| v.clone());
            }
            "--seal-key" => {
                seal_key = parse_seal_key(value()?)?;
                seal_key_given = true;
            }
            "--seal-cid" => {
                seal_key = parse_seal_cid(value()?)?;
                seal_cid_given = true;
            }
            "--card-id" | "--sub-cid" => card_id = Some(parse_card_id(value()?)?),
            "--valid-until" | "--expiration" => valid_until = Some(value()?.clone()),
            "--seal-mix" => seal_mix = parse_seal_mix(value()?)?,
            "--zmin" => layout.zmin = int(value()?)?,
            "--overview" => layout.overview = int(value()?)?,
            "--max-blocks" => {
                let n = usize::try_from(int(value()?)?);
                layout.max_blocks = Some(n.map_err(|_| format!("{arg} must be >= 0"))?);
            }
            "--no-usage-bands" => layout.usage_bands = false,
            "--ignore-errors" => layout.ignore_errors = true,
            "--default-class" => {
                let v = value()?.to_uppercase();
                if !enc2nvx::tables::get().classes.contains_key(&v) {
                    return Err(format!(
                        "{arg} needs an S-57 class such as LNDARE, not {v:?}"
                    ));
                }
                layout.default_class = Some(v);
            }
            "--promote-marks" => layout.promote_marks = true,
            "--on-top" => layout.on_top = true,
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
    if layout.on_top && !sonar.is_empty() {
        return Err(
            "--on-top and --sonar do not go together: with the sonar chart option on, a plotter \
             draws the .nv3 files only"
                .into(),
        );
    }
    if let Some(d) = &valid_until {
        enc2nvx::clock::check_day("--valid-until", d)?;
        if card_id.is_none() {
            return Err(
                "--valid-until needs --card-id: the validity is stored for one SD card".into(),
            );
        }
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
        overwrite,
        layout,
        nested,
        date,
        producer,
        title,
        seal_key,
        seal_mix,
        card_id,
        valid_until,
    })
}

fn convert_usage(why: &str) -> ExitCode {
    enc2nvx::say_err!("enc2nvx: {why}\nusage: {USAGE}\ntry: enc2nvx --help");
    ExitCode::from(1)
}

const USAGE: &str = "enc2nvx INPUT... --out DIR [options]";
const USAGE_RASTER: &str = "enc2nvx raster SOURCE --out DIR [--bbox W S E N] [options]";
const USAGE_ACTIVATE: &str =
    "enc2nvx activate DIR --card-id HEX|auto [--valid-until YYYY-MM-DD] [--vendor TEXT] [--chart-title TEXT]";

/// The text of `--help` after the version.  Every option is explained here;
/// `tests/smoke.sh` holds the list.
const HELP: &str = "\
converts electronic charts (S-57 ENC) into nv2 chart files

usage: enc2nvx INPUT... --out DIR [options]
       enc2nvx activate DIR --card-id HEX|auto [--valid-until YYYY-MM-DD]
                        [--vendor TEXT] [--chart-title TEXT]
       enc2nvx raster SOURCE --out DIR [--bbox W S E N] [options]

examples:
  enc2nvx ENC_ROOT --out card
  enc2nvx ENC_ROOT harbour.S57 notes.geojson --out card
  enc2nvx ENC_ROOT --out card --card-id auto
  enc2nvx raster harbour.mbtiles --out card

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

Validity: charts get old. With --card-id, DIR also gets a file that tells the plotter
until when the charts are valid (one year, or --valid-until). While they are valid, a
plotter offers its depth options, such as shallow water; afterwards it asks for an
update. The file is made for one SD card and does not work on another one; the charts
do not depend on it. The command activate writes it for charts converted before
(DIR: the card directory, or the SD card itself) and changes no chart.

Pictures: the command raster puts your own satellite or aerial pictures onto a card with
charts of this program, as the photo layer of the plotter. SOURCE is an MBTiles file, a
PMTiles file (version 3) or a directory zoom/column/row.png (also .jpg, .webp) of
WebMercator tiles, as gdal2tiles, QGIS or MOBAC write it. The charts are not changed.
Charts added later get the pictures, too. Without charts in DIR a small empty one is
made. DIR/raster.txt lists the layers.

options of raster (output directory, date, threads and seal options are as below):
  --bbox W S E N     the area: west, south, east, north in degrees (default: the area the
                     file says it covers; a directory does not say it)
  --levels A-B       detail of the pictures: 1 (about 1.2 m per pixel in the middle
                     latitudes) to 9 (300 m), each twice as coarse as the one before
                     (default: 1-4). With 1-9 they also show when zoomed out; the
                     source needs its coarse zooms for that
  --name NAME        name of the layer, up to 8 letters, digits or _ (default: PHOTO); a
                     card can hold several
  --attribution TEXT who made the pictures (default: what the source says); it is kept in
                     raster.txt, the plotter does not show it
  --rows auto|xyz|tms
                     directory: rows count from the north (xyz) or from the south (tms);
                     auto finds it out (default)
  --max-size MB      stop if the pictures need more (default: 2000)

options:
  -o, --out DIR      output directory (required): new, empty, or with charts of the same key
                     in DIR/Navionic/Charts; the new charts are added to those
  --sonar INPUT      survey data for sonar chart files (experimental); switch the
                     sonar chart option off away from the survey: detailed charts are
                     hidden there; repeat it for more inputs
  --on-top           for a directory (a card) that also holds other charts of the same
                     waters: show the new charts over them wherever they have data.
                     Without it the plotter picks one of the charts, which also hides
                     the others beside its own data. The new charts go into
                     DIR/Navionic/Charts/ENCMBM. At the edge of their coverage, and
                     zoomed out until it is small on the screen, the other charts stay
                     visible. Not together with --sonar
  --overwrite        replace charts and reports of the same name in DIR; without it
                     nothing that exists is changed. Other files stay in any case
  --force            the same as --overwrite
  --default-class CLASS
                     the S-57 class of the GeoJSON features that name none, for example
                     LNDARE. Default: such features are left out, and a file in which no
                     feature names its class is refused
  --ignore-errors    convert although update files are missing or damaged or a cell
                     cannot be read: such a cell is as of its last good update or
                     left out; report.txt names every error (exit code 2)
  --vendor TEXT      vendor name stored in the chart files (default: enc2nvx)
  --chart-title TEXT title stored in the chart files (default: the corners
                     of the chart area)
  --card-id HEX|auto store until when the charts are valid, for this SD card: its id, 32
                     hex digits as the operating system reports them, or auto = read
                     it from the card in the built-in reader (Linux)
  --valid-until YYYY-MM-DD
                     last day the charts are valid (default: one year after --date)
  -h, --help         show this help
  -V, --version      show the version

advanced options (normally not needed):
  --date YYYYMMDDHHMMSS
                     chart date, UTC (default: now); the same input, options,
                     program version and date always give the same files
  --producer TEXT    the same as --vendor
  --sub-cid HEX|auto the same as --card-id
  --expiration YYYY-MM-DD
                     the same as --valid-until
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
     (see report.txt); raster: a part of the area has no pictures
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
    let title = a.title.as_deref().unwrap_or("");
    for (option, text) in [("--vendor", a.producer.as_str()), ("--chart-title", title)] {
        if let Err(e) = enc2nvx::clock::check_text(option, text) {
            return fail(e);
        }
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
    let before = match outdir::check(out, &a.seal_key, &a.seal_mix) {
        Ok(n) => n,
        Err(e) => return fail(e),
    };
    let o = enc2nvx::encode::WriteOptions {
        date,
        producer: a.producer,
        title: a.title,
        seal_key: a.seal_key,
        seal_mix: a.seal_mix,
    };
    let (lay, rep) = match enc2nvx::layout::plan_input(&a.input, &a.layout, a.nested) {
        Ok(v) => v,
        Err(e) => return fail(e.to_string()),
    };
    let card_title = match (&o.title, lay.cells.as_slice()) {
        (Some(t), _) => t.clone(),
        (None, [one]) => format!("Converted chart {one}"),
        (None, all) => format!("Converted charts ({} cells)", all.len()),
    };
    let mut files = match enc2nvx::encode::build_files(&lay, &o) {
        Ok(f) => f,
        Err(e) => return fail(e.to_string()),
    };
    let mut areas = lay.file_areas();
    drop(lay);
    let mut reports = vec![(REPORT_TXT, REPORT_JSN, rep)];
    if !a.sonar.is_empty() {
        let base = |n: &str| n.trim_end_matches(".nv2").to_string();
        let used = files.iter().map(|(n, _)| base(n)).collect();
        let made = enc2nvx::layout::plan_sonar(&a.input, &a.sonar, &a.layout, a.nested, &used)
            .map_err(|e| e.to_string())
            .and_then(|(lay, rep)| {
                let f = enc2nvx::encode::build_files(&lay, &o).map_err(|e| e.to_string())?;
                Ok((f, rep, lay.file_areas()))
            });
        match made {
            Ok((f, rep, a)) => {
                files.extend(f);
                areas.extend(a);
                reports.push((SONAR_TXT, SONAR_JSN, rep));
            }
            Err(e) => return fail(e),
        }
    }
    // where everything goes, before anything is written
    let mut charts = outdir::charts_dir(out);
    if a.layout.on_top {
        charts.push(enc2nvx::ontop::FOLDER);
    }
    let names: Vec<String> = files.iter().map(|(n, _)| n.clone()).collect();
    let to = match outdir::targets(&charts, &names, a.overwrite) {
        Ok(t) => t,
        Err(e) => return fail(e),
    };
    let wanted: Vec<&str> = reports.iter().flat_map(|r| [r.0, r.1]).collect();
    let report_to = match outdir::report_names(out, &wanted, a.overwrite)
        .and_then(|n| outdir::targets(out, &n, a.overwrite))
    {
        Ok(t) => t,
        Err(e) => return fail(e),
    };
    let until = a
        .valid_until
        .unwrap_or_else(|| enc2nvx::clock::year_after(&o.date));
    let validity = a.card_id.map(|id| (id, card_title, until));
    let mut card_files = Vec::new();
    if let Some((id, title, until)) = &validity {
        match card_root_files(out, *id, title, until, &o.producer, a.overwrite) {
            Ok(f) => card_files = f,
            Err(e) => return fail(e),
        }
    }
    let replaced = to.iter().filter(|(_, old)| *old).count();
    let before = before.saturating_sub(enc2nvx::raster::count_small(out));
    let stamp = enc2nvx::report::date_stamp(&o.date);
    for (_, _, rep) in &mut reports {
        rep.check_age(&o.date);
    }
    let mut texts = Vec::new();
    let mut totals = Vec::new();
    for (i, (txt, _, rep)) in reports.iter().enumerate() {
        let (p_txt, p_jsn) = (&report_to[2 * i].0, &report_to[2 * i + 1].0);
        match rep.check() {
            Ok(t) => totals.push((*txt, p_txt.clone(), t)),
            Err(e) => return fail(e),
        }
        let mut j = String::new();
        let mut head = enc2nvx::report::head_at(&stamp);
        if i == 0 {
            let folder = a.layout.on_top.then_some(enc2nvx::ontop::FOLDER);
            head.push(enc2nvx::raster::chart_areas(folder, &files, &areas));
        }
        enc2nvx::pyfmt::json_pretty(&rep.to_value(head), 0, &mut j);
        texts.push((p_txt.clone(), rep.to_text("enc2nvx", &stamp).into_bytes()));
        texts.push((p_jsn.clone(), j.into_bytes()));
    }
    if let Err(e) = std::fs::create_dir_all(&charts) {
        return fail(format!("{}: {e}", charts.display()));
    }
    // the charts first: a run that ends between two names leaves no reports without charts
    let new: Vec<bool> = to.iter().map(|(_, old)| !old).collect();
    let mut written: Vec<(PathBuf, Vec<u8>)> = files
        .into_iter()
        .zip(to)
        .map(|((_, img), (path, _))| (path, img))
        .collect();
    written.extend(texts);
    written.extend(card_files);
    if let Err(e) = outdir::write_all(out, &written) {
        return fail(e);
    }
    for (new, (path, img)) in new.into_iter().zip(&written) {
        enc2nvx::say!(
            "[enc2nvx] chart file {}: {} bytes{}",
            path.display(),
            img.len(),
            if new { "" } else { " (replaces the old one)" }
        );
    }
    let charts_written: Vec<PathBuf> = written.iter().map(|(p, _)| p.clone()).collect();
    let mut pictures_bad = false;
    match enc2nvx::raster::refresh(out, &charts_written, &o.date) {
        Ok(said) => said.iter().for_each(|t| enc2nvx::say!("[enc2nvx] {t}")),
        Err(e) => {
            pictures_bad = true;
            enc2nvx::say_err!(
                "enc2nvx: warning: the charts are written, but not the picture layers: {e}"
            );
        }
    }
    if let Some((_, _, until)) = &validity {
        say_validity(out, until);
    }
    if before > replaced {
        enc2nvx::say_err!(
            "enc2nvx: warning: {} other chart(s) were in {} before; where they cover the same waters as the \
             new ones, the plotter shows only one of them, not always the better one{}",
            before - replaced,
            outdir::charts_dir(out).display(),
            if a.layout.on_top {
                ""
            } else {
                " (--on-top shows the new ones)"
            }
        );
    }
    if let Some(t) = reports[0].2.age_text() {
        enc2nvx::say!("[enc2nvx] chart data: {t}");
    }
    for (txt, path, t) in &totals {
        enc2nvx::say!(
            "[enc2nvx] {}: {} -- input {} = written {} + dropped {} + skipped {}",
            if *txt == SONAR_TXT {
                "sonar chart report"
            } else {
                "report"
            },
            path.display(),
            t.all.input,
            t.all.written,
            t.all.dropped,
            t.all.skipped
        );
    }
    if totals[0]
        .2
        .by_class
        .iter()
        .any(|(c, n)| c == "SBDARE" && n.written > 0)
    {
        enc2nvx::say!("[enc2nvx] plotter hint: {}", enc2nvx::report::SEABED_HINT);
    }
    let mut said: Vec<&str> = Vec::new();
    for w in reports.iter().flat_map(|(_, _, r)| &r.warnings) {
        use enc2nvx::report::{INPUT_ERROR, OLD_CHARTS, WITHDRAWN};
        let shown = [INPUT_ERROR, WITHDRAWN, OLD_CHARTS];
        if shown.contains(&w.kind.as_str()) && !said.contains(&w.detail.as_str()) {
            enc2nvx::say_err!("enc2nvx: warning: {}", w.detail);
            said.push(&w.detail);
        }
    }
    for ((_, path, t), (_, _, rep)) in totals.iter().zip(&reports) {
        say_unsafe(rep, path);
        if t.all.dropped > 0 {
            enc2nvx::say_err!(
                "enc2nvx: warning: {} input feature(s) dropped -- they are listed in {} (exit code 2)",
                t.all.dropped,
                path.display()
            );
        }
    }
    if enc2nvx::card::is_removable(out, std::path::Path::new("/sys/dev/block")) {
        enc2nvx::say!(
            "[enc2nvx] {} is on a removable medium: eject it before you pull it out",
            out.display()
        );
    }
    ExitCode::from(
        reports
            .iter()
            .map(|(_, _, r)| r.exit_code())
            .max()
            .unwrap_or(0)
            .max(if pictures_bad { 2 } else { 0 }),
    )
}

/// So many lost depths and dangers are named on the console.
const MAX_NAMED: usize = 10;

/// On the console: the depths, dangers and marks that are not in the chart, and the depths left out
/// because they cannot be right.
fn say_unsafe(rep: &enc2nvx::report::Report, path: &std::path::Path) {
    let say = |head: String, lines: Vec<String>| {
        if lines.is_empty() {
            return;
        }
        enc2nvx::say_err!("enc2nvx: warning: {head}");
        for l in lines.iter().take(MAX_NAMED) {
            enc2nvx::say_err!("  {l}");
        }
        if lines.len() > MAX_NAMED {
            let more = lines.len() - MAX_NAMED;
            enc2nvx::say_err!("  ... and {more} more in {}", path.display());
        }
    };
    let lost: Vec<String> = rep
        .lost()
        .map(|r| {
            let name = r.name.as_ref().map_or(String::new(), |n| format!(" {n:?}"));
            format!(
                "{} #{} of {}{name} at {}: {}",
                r.cls,
                r.index,
                r.source,
                r.position(),
                r.reason.unwrap_or("")
            )
        })
        .collect();
    say(
        format!(
            "NOT IN THE CHART: {} depth(s), danger(s) or mark(s) of the input",
            lost.len()
        ),
        lost,
    );
    let bad: Vec<String> = rep
        .warnings
        .iter()
        .filter(|w| w.kind == enc2nvx::report::UNUSABLE_DEPTH)
        .map(|w| w.detail.clone())
        .collect();
    say(format!("{} unusable depth(s)", bad.len()), bad);
}

/// The validity file for the SD card `id`, and the config file where there is none -> [(path, bytes)].
fn card_root_files(
    out: &std::path::Path,
    id: [u8; 16],
    title: &str,
    until: &str,
    vendor: &str,
    overwrite: bool,
) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
    use enc2nvx::card;
    let to = outdir::targets(out, &[card::VALIDITY.into()], overwrite)?;
    let tag = card::tag_of(out);
    let file = card::validity_file(&card::Validity {
        id,
        tag: &tag,
        title,
        until,
    });
    let mut v = vec![(to[0].0.clone(), file)];
    let config = outdir::targets(out, &[card::CONFIG.into()], true)?;
    if !config[0].1 {
        v.push((config[0].0.clone(), card::config_file(vendor)));
    }
    Ok(v)
}

fn say_validity(out: &std::path::Path, until: &str) {
    let over = until.replace('-', "").as_str() < &enc2nvx::clock::now_utc()[..8];
    enc2nvx::say!(
        "[enc2nvx] {}: charts valid until {until}, for this SD card only",
        out.join(enc2nvx::card::VALIDITY).display()
    );
    if over {
        enc2nvx::say_err!(
            "enc2nvx: warning: the validity is over since {until}: the plotter will not offer its \
             depth options"
        );
    }
}

/// `activate DIR --card-id HEX|auto`: the validity file for charts that are there already.
fn activate(args: &[String]) -> ExitCode {
    let usage = |why: &str| {
        enc2nvx::say_err!("enc2nvx: {why}\nusage: {USAGE_ACTIVATE}\ntry: enc2nvx --help");
        ExitCode::from(1)
    };
    let parse = || -> Result<_, String> {
        let (mut dir, mut id, mut until, mut vendor, mut title) = (None, None, None, None, None);
        let mut it = args.iter();
        while let Some(arg) = it.next() {
            let mut value = || it.next().ok_or_else(|| format!("{arg} needs a value"));
            match arg.as_str() {
                "--card-id" | "--sub-cid" => id = Some(parse_card_id(value()?)?),
                "--valid-until" | "--expiration" => {
                    let d = value()?;
                    enc2nvx::clock::check_day("--valid-until", d)?;
                    until = Some(d.clone());
                }
                "--vendor" | "--producer" | "--chart-title" => {
                    let v = value()?;
                    enc2nvx::clock::check_text(arg, v)?;
                    *(if arg == "--chart-title" {
                        &mut title
                    } else {
                        &mut vendor
                    }) = Some(v.clone());
                }
                a if a.starts_with('-') => return Err(format!("unknown option {arg:?}")),
                _ if dir.is_none() => dir = Some(PathBuf::from(arg)),
                _ => return Err("activate takes one directory".into()),
            }
        }
        Ok((
            dir.ok_or("activate needs the directory of a card")?,
            id.ok_or("activate needs --card-id HEX|auto")?,
            until.unwrap_or_else(|| enc2nvx::clock::year_after(&enc2nvx::clock::now_utc())),
            vendor.unwrap_or_else(|| enc2nvx::encode::DEFAULT_PRODUCER.to_string()),
            title
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "Converted charts".into()),
        ))
    };
    let (dir, id, until, vendor, title) = match parse() {
        Ok(v) => v,
        Err(e) => return usage(&e),
    };
    let done = outdir::count_charts(&dir).and_then(|n| {
        if n == 0 {
            return Err(format!(
                "{} holds no charts in Navionic/Charts",
                dir.display()
            ));
        }
        let files = card_root_files(&dir, id, &title, &until, &vendor, true)?;
        outdir::write_all(&dir, &files)
    });
    if let Err(e) = done {
        enc2nvx::say_err!("enc2nvx: error: {e}");
        return ExitCode::from(1);
    }
    say_validity(&dir, &until);
    ExitCode::SUCCESS
}

/// `raster SOURCE --out DIR`: the user's own pictures as the photo layer of a card.
fn raster(args: &[String]) -> ExitCode {
    use enc2nvx::tiles::{Rows, Source};
    let usage = |why: &str| {
        enc2nvx::say_err!("enc2nvx: {why}\nusage: {USAGE_RASTER}\ntry: enc2nvx --help");
        ExitCode::from(1)
    };
    let parse = || -> Result<_, String> {
        let (mut source, mut out, mut rows) = (None, None, None);
        let (mut by_key, mut by_cid) = (None, None);
        let mut o = enc2nvx::raster::Options {
            bbox: None,
            levels: vec![1, 2, 3, 4],
            name: None,
            attribution: None,
            max_mb: 2000.0,
            overwrite: false,
            date: enc2nvx::clock::now_utc(),
            seal_key: enc2nvx::seal::KEY.to_vec(),
            seal_mix: enc2nvx::seal::MIX,
        };
        let mut it = args.iter();
        while let Some(arg) = it.next() {
            let mut value = || it.next().ok_or_else(|| format!("{arg} needs a value"));
            let number = |v: &String| {
                let n = v.parse::<f64>().ok().filter(|n| n.is_finite());
                n.ok_or_else(|| format!("{arg} needs a number, not {v:?}"))
            };
            match arg.as_str() {
                "-o" | "--out" => out = Some(PathBuf::from(value()?)),
                "--bbox" => {
                    let mut b = [0.0; 4];
                    for v in &mut b {
                        let n = value().ok().and_then(|t| t.parse::<f64>().ok());
                        *v = n.ok_or("--bbox needs four numbers: west south east north")?;
                    }
                    o.bbox = Some(b);
                }
                "--levels" => {
                    let v = value()?;
                    o.levels = enc2nvx::photogrid::parse_levels(v)
                        .ok_or_else(|| format!("--levels is a range within 1-9, not {v:?}"))?;
                }
                "--rows" => {
                    rows = match value()?.as_str() {
                        "auto" => None,
                        "xyz" => Some(Rows::Xyz),
                        "tms" => Some(Rows::Tms),
                        v => return Err(format!("--rows is auto, xyz or tms, not {v:?}")),
                    }
                }
                "--name" => o.name = Some(value()?.clone()),
                "--attribution" => o.attribution = Some(value()?.clone()),
                "--max-size" => o.max_mb = number(value()?)?,
                "--force" | "--overwrite" => o.overwrite = true,
                "--date" => {
                    o.date = value()?.clone();
                    enc2nvx::clock::check_date(&o.date)?;
                }
                "--seal-key" => by_key = Some(parse_seal_key(value()?)?),
                "--seal-cid" => by_cid = Some(parse_seal_cid(value()?)?),
                "--seal-mix" => o.seal_mix = parse_seal_mix(value()?)?,
                a if a.starts_with('-') => {
                    return Err(format!("unknown option {arg:?} of the command raster"))
                }
                _ if source.is_none() => source = Some(PathBuf::from(arg)),
                _ => return Err("raster takes one source".into()),
            }
        }
        if by_key.is_some() && by_cid.is_some() {
            return Err("--seal-key and --seal-cid cannot be used together".into());
        }
        if let Some(k) = by_key.or(by_cid) {
            o.seal_key = k;
        }
        Ok((
            source.ok_or("raster needs a source: an MBTiles or PMTiles file or a directory")?,
            out.ok_or("no --out DIR given")?,
            rows,
            o,
        ))
    };
    let (source, out, rows, o) = match parse() {
        Ok(v) => v,
        Err(e) => return usage(&e),
    };
    let done = Source::open(&source, rows).and_then(|s| enc2nvx::raster::add(&out, s, &o));
    let d = match done {
        Ok(d) => d,
        Err(e) => {
            enc2nvx::say_err!("enc2nvx: error: {e}");
            return ExitCode::from(1);
        }
    };
    let levels: Vec<String> = d.levels.iter().map(u32::to_string).collect();
    enc2nvx::say!(
        "[raster] layer {}: {} files, {:.1} MB, level(s) {}; index at {} chart(s)",
        d.name,
        d.files,
        d.bytes as f64 / 1e6,
        levels.join(" "),
        d.cells.len()
    );
    let credit = match d.attribution.as_str() {
        "" => "none given (--attribution)",
        a => a,
    };
    enc2nvx::say!(
        "[raster] attribution: {credit}; list: {}",
        out.join(enc2nvx::raster::TEXT).display()
    );
    enc2nvx::say!("[raster] {}", enc2nvx::raster::HINT);
    if d.coverage < 100.0 {
        enc2nvx::say_err!(
            "enc2nvx: warning: only {:.2} % of the area has pictures (exit code 2)",
            d.coverage
        );
        return ExitCode::from(2);
    }
    ExitCode::SUCCESS
}

/// The report files in the card root (8.3 names).
const REPORT_TXT: &str = "report.txt";
const REPORT_JSN: &str = "report.jsn";
/// The reports of the sonar chart files.
const SONAR_TXT: &str = "sonar.txt";
const SONAR_JSN: &str = "sonar.jsn";
