// SPDX-License-Identifier: AGPL-3.0-or-later
//! Picture tiles of every kind give the right colours at the right place.

use std::path::{Path, PathBuf};

use enc2nvx::tiles::{Rows, Source, Window};

const DATA: &str = "tests/data/raster";
const TILE: (u32, i64, i64) = (13, 4324, 2629);

/// The colour of the field in column `i` and row `j` of the 4 x 4 fields of the test picture.
fn field(i: i64, j: i64) -> [i64; 3] {
    [40 + 50 * i, 40 + 50 * j, 200 - 40 * i]
}

fn check(what: &str, path: &Path, rows: Option<Rows>, off: i64) {
    let src = Source::open(path, rows).unwrap();
    assert_eq!(src.zooms(), (TILE.0, TILE.0), "{what}");
    let (x, y) = (TILE.1 * 256, TILE.2 * 256);
    // the tile and 100 pixels around it
    let w = 456;
    let win = (x - 100, y - 100, x + 356, y + 356);
    let px = Window::new(&src).read(TILE.0, win).unwrap().unwrap();
    let at = |cx: i64, cy: i64| &px[4 * (cy * w + cx) as usize..][..4];
    for j in 0..4 {
        for i in 0..4 {
            let p = at(100 + 64 * i + 32, 100 + 64 * j + 32);
            let want = field(i, j);
            let far = want.iter().zip(p).map(|(a, b)| (a - i64::from(*b)).abs());
            assert!(
                far.max() <= Some(off) && p[3] == 255,
                "{what} {i} {j}: {p:?}"
            );
        }
    }
    for (cx, cy) in [(99, 200), (356, 200), (200, 99), (200, 356)] {
        assert_eq!(at(cx, cy)[3], 0, "{what}: beside the tile");
    }
    // no tile at all
    let none = Window::new(&src).read(TILE.0, (0, 0, 300, 300)).unwrap();
    assert!(none.is_none(), "{what}");
}

fn folder(name: &str, file: &str, row: i64) -> PathBuf {
    let ext = file.rsplit('.').next().unwrap();
    let d = std::env::temp_dir().join(format!("enc2nvx-tiles-{}-{name}", std::process::id()));
    let column = d.join(format!("{}/{}", TILE.0, TILE.1));
    std::fs::create_dir_all(&column).unwrap();
    std::fs::copy(
        format!("{DATA}/{file}"),
        column.join(format!("{row}.{ext}")),
    )
    .unwrap();
    d
}

#[test]
fn every_source_and_picture_format() {
    check("MBTiles", &Path::new(DATA).join("pics.mbtiles"), None, 0);
    check("PMTiles", &Path::new(DATA).join("pics.pmtiles"), None, 0);
    for (file, off) in [("tile.png", 0), ("tile.webp", 0), ("tile.jpg", 3)] {
        let d = folder(file, file, TILE.2);
        check(file, &d, Some(Rows::Xyz), off);
        std::fs::remove_dir_all(d).unwrap();
    }
    let d = folder("south", "tile.png", (1 << TILE.0) - 1 - TILE.2);
    check("rows from the south", &d, Some(Rows::Tms), 0);
    // without a word about the rows, the area tells them
    let mut src = Source::open(&d, None).unwrap();
    src.locate(&[10.03, 54.01, 10.05, 54.03]).unwrap();
    let win = (
        TILE.1 * 256,
        TILE.2 * 256,
        TILE.1 * 256 + 9,
        TILE.2 * 256 + 9,
    );
    assert!(Window::new(&src).read(TILE.0, win).unwrap().is_some());
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn the_files_beside_the_tiles_count() {
    let d = folder("beside", "tile.png", TILE.2);
    std::fs::write(
        d.join("metadata.json"),
        r#"{"scheme": "xyz", "attribution": "me"}"#,
    )
    .unwrap();
    assert_eq!(Source::open(&d, None).unwrap().attribution, "me");
    check("scheme xyz", &d, None, 0);
    let xml = |p: &str| {
        let t = format!("<TileMap><TileSets profile=\"{p}\"></TileSets></TileMap>");
        std::fs::write(d.join("tilemapresource.xml"), t).unwrap();
    };
    xml("geodetic");
    let e = Source::open(&d, None).err().unwrap();
    assert!(e.contains("geodetic") && e.contains("WebMercator"), "{e}");
    xml("mercator");
    let mut s = Source::open(&d, None).unwrap();
    let e = s.locate(&[10.03, 54.01, 10.05, 54.03]).unwrap_err();
    assert!(e.contains("--rows xyz"), "{e}");
    std::fs::remove_dir_all(d).unwrap();
}
