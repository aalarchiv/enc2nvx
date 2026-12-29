// SPDX-License-Identifier: AGPL-3.0-or-later
//! Every tests/data/<case>.geojson gives the committed reference output tests/data/<case>/:
//! the chart files byte for byte and the report (without its tool / version / date head).

use std::fs;

use enc2nvx::encode::{build_files, build_unsealed, check_image, WriteOptions, DEFAULT_PRODUCER};
use enc2nvx::layout::{plan_input, plan_sonar, CardLayout, Options};
use enc2nvx::report::Report;

const DATE: &str = "20260101000000";

fn opts(date: &str) -> WriteOptions {
    WriteOptions {
        date: date.into(),
        producer: DEFAULT_PRODUCER.into(),
        ..WriteOptions::default()
    }
}

fn plan(input: &str, o: &Options) -> (CardLayout, Report) {
    // relative to the package root, where cargo runs the tests: the report names the path
    plan_input(&[format!("tests/data/{input}.geojson").into()], o, true).expect("layout")
}

fn check(input: &str, case: &str, o: &Options) {
    check_plan(plan(input, o), case);
}

fn check_plan((lay, rep): (CardLayout, Report), case: &str) {
    let dir = format!("tests/data/{case}");
    let files = build_files(&lay, &opts(DATE)).expect("write");
    for (name, img) in &files {
        let want = fs::read(format!("{dir}/{name}")).expect("reference chart");
        assert!(*img == want, "{case}: {name} differs");
    }
    // the charts and report.jsn, nothing else
    assert_eq!(fs::read_dir(&dir).unwrap().count(), files.len() + 1);
    let mut got = String::new();
    enc2nvx::pyfmt::json_pretty(&rep.to_value(Vec::new()), 0, &mut got);
    let want = fs::read_to_string(format!("{dir}/report.jsn")).expect("reference report");
    assert_eq!(got, want.trim_end(), "{case}: report");
}

/// GeoJSON edge cases: geometry kinds, missing classes, odd values.
#[test]
fn edge() {
    check("edge", "edge", &Options::default());
}

/// A sonar chart file: chart depths replaced inside the survey, land kept, no overview (so the
/// replaced depths are in no tile: `replaced-by-sonar`).
#[test]
fn sonar() {
    let o = Options {
        overview: 0,
        ..Options::default()
    };
    let file = |n: &str| [format!("tests/data/{n}.geojson").into()];
    let used = ["sonar".to_string()].into();
    let p = plan_sonar(&file("sonar"), &file("survey"), &o, true, &used).expect("layout");
    assert!(p
        .1
        .rows
        .iter()
        .any(|r| r.reason == Some("replaced-by-sonar")));
    check_plan(p, "sonar");
}

/// Attributes: every storage form, values that do not fit, points and soundings.
#[test]
fn attrs() {
    check("attrs", "attrs", &Options::default());
}

/// Radio reporting points: the direction a plotter draws from TRAFIC and ORIENT.
#[test]
fn reporting() {
    check("reporting", "reporting", &Options::default());
}

/// Wind parks: turbines, platforms and farm areas, every spelling of a list attribute.
#[test]
fn wind() {
    check("wind", "wind", &Options::default());
}

/// The direction of one-way tracks, two-way lanes and recommended traffic lane points.
#[test]
fn routes() {
    check("routes", "routes", &Options::default());
}

/// Sea areas: the name without an outline, except with an information text.
#[test]
fn sea_areas() {
    check("sea_areas", "sea_areas", &Options::default());
}

/// Roads: areas as their outline, the category in the road class.
#[test]
fn roads() {
    check("roads", "roads", &Options::default());
}

/// A direction arrow beyond the outermost charted point: the extent is rounded outward.
#[test]
fn arrow_edge() {
    check("arrow_edge", "arrow_edge", &Options::default());
}

/// Distance marks with their distance as text; names that look like numbers stay names.
#[test]
fn distance() {
    check("distance", "distance", &Options::default());
}

/// Buoys and beacons with light and topmark as one object, named by light and name.
#[test]
fn aids() {
    check("aids", "aids", &Options::default());
}

/// Names and texts with Polish, Russian and other letters outside Latin-1.
#[test]
fn letters() {
    check("letters", "letters", &Options::default());
}

/// Depth bands, water over land, nested water, lane arrows.
#[test]
fn areas() {
    check("areas", "areas", &Options::default());
}

/// Tile borders, coastlines from land, labels, parts collapsed on the grid.
#[test]
fn layout() {
    check("layout", "layout", &Options::default());
}

/// The same with smaller tiles, split into files of two blocks.
#[test]
fn layout_split() {
    let o = Options {
        zmin: 5,
        max_blocks: Some(2),
        ..Options::default()
    };
    check("layout", "layout_split", &o);
}

/// Clearances, depths, names, kinds of bottom and lights as text; values cut to the safe side.
#[test]
fn texts() {
    check("texts", "texts", &Options::default());
}

/// The outline of an area: not drawn along the shore, on the tile border, between two areas of one
/// zone and at the end of the charted data; drawn everywhere else.
#[test]
fn limits() {
    check("limits", "limits", &Options::default());
}

/// Objects below one grid step are stored one step long; a depth area of that size is left out.
#[test]
fn small() {
    check("small", "small", &Options::default());
}

/// The self-check passes the unsealed image and rejects it with a broken offset, reference or
/// length.
#[test]
fn self_check_rejects_broken_images() {
    let (lay, _rep) = plan("layout", &Options::default());
    let f = &lay.files[0];
    let (good, first, last) = build_unsealed(&lay, &f.blocks, &f.cell, &opts(DATE)).unwrap();
    assert_eq!(check_image(&good), Ok(()));
    // sealing the checked image gives the reference file
    let mut sealed = good.clone();
    enc2nvx::seal::seal(&mut sealed, first, last, 0).unwrap();
    assert!(sealed == fs::read("tests/data/layout/layout.nv2").unwrap());
    let find = |pat: &[u8]| good.windows(pat.len()).position(|w| w == pat).unwrap();
    let broken = |at: usize| {
        let mut b = good.clone();
        b[at] ^= 1;
        check_image(&b)
    };
    // the site table offset (0x8006 value), the language record's string offset
    assert!(broken(find(&[0x06, 0x80, 0x04]) + 3).is_err());
    assert!(broken(find(&[0x05, 0x80, 0x07]) + 6).is_err());
    // the first block header: its geometry offset, its directory offset
    assert!(broken(first + 3 + 44).is_err());
    assert!(broken(first + 3 + 48).is_err());
    // the first geometry reference of the first record of the first layer (an area: the
    // coverage area comes first), one byte later
    let u32_at = |at: usize| u32::from_le_bytes(good[at..at + 4].try_into().unwrap()) as usize;
    let dir = u32_at(first + 3 + 48);
    let rec = u32_at(dir + 3 + 3);
    assert_eq!(&good[rec..rec + 2], &[0x18, 0x80]);
    let blob_len = good[rec + 3 + 10] as usize;
    assert!(broken(rec + 3 + 10 + 1 + blob_len + 1).is_err());
    // the file cut short
    assert!(check_image(&good[..good.len() - 1]).is_err());
}
