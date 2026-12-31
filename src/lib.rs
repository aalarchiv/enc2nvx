// SPDX-License-Identifier: AGPL-3.0-or-later
//! enc2nvx: converts S-57 ENC and GeoJSON chart data into nv2 chart cells.
#![deny(unsafe_code)] // exceptions: src/ogr.rs (an OGR call gdal 0.19 does not wrap), src/geos.rs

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
mod labels;
pub mod layout;
mod limits;
mod ogr;
pub mod ontop;
pub mod outdir;
pub mod par;
pub mod prepare;
pub mod pyfmt;
pub mod report;
pub mod s57;
pub mod seal;
pub mod senc;
pub mod sonar;
pub mod tables;
pub mod text;
pub mod updates;
pub mod wkb;
pub mod world;

/// The program version: the git tag and revision it was built from (build.rs).
pub const VERSION: &str = env!("ENC2NVX_VERSION");
