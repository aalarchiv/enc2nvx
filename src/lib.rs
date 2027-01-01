// SPDX-License-Identifier: AGPL-3.0-or-later
//! enc2nvx: converts S-57 ENC and GeoJSON chart data into nv2 chart cells.
#![deny(unsafe_code)] // exceptions: src/ogr.rs (an OGR call gdal 0.19 does not wrap), src/geos.rs, src/sqlite.rs

/// `println!` that goes on when nobody reads the output (`enc2nvx ... | head`): the standard
/// macro panics then, which would stop a conversion.
#[macro_export]
macro_rules! say {
    ($($arg:tt)*) => {{
        use std::io::Write;
        let _ = writeln!(std::io::stdout(), $($arg)*);
    }};
}

/// `eprintln!` that goes on when nobody reads the messages.
#[macro_export]
macro_rules! say_err {
    ($($arg:tt)*) => {{
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

pub mod aids;
pub mod areas;
pub mod arrows;
pub mod attrs;
pub mod band;
pub mod bands;
pub mod card;
pub mod clock;
pub mod dateline;
pub mod encode;
pub mod feature;
pub mod geojson;
pub mod geos;
pub mod jpeg;
mod labels;
pub mod layout;
mod limits;
mod magnetic;
mod ogr;
pub mod ontop;
pub mod outdir;
pub mod par;
pub mod photofile;
pub mod photogrid;
pub mod photos;
pub mod prepare;
pub mod pyfmt;
pub mod raster;
pub mod report;
pub mod s57;
pub mod seal;
pub mod senc;
pub mod sonar;
mod sqlite;
pub mod tables;
pub mod text;
pub mod tiles;
pub mod updates;
pub mod wkb;
pub mod world;

/// The program version: the git tag and revision it was built from (build.rs).
pub const VERSION: &str = env!("ENC2NVX_VERSION");

/// True for a program built from the unchanged source of a release tag; every other one warns.
pub fn is_release() -> bool {
    VERSION == env!("CARGO_PKG_VERSION")
}
