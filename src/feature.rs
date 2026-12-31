// SPDX-License-Identifier: AGPL-3.0-or-later
//! The input feature model: what the readers (S-57, GeoJSON) deliver before the class and
//! attribute tables are applied.

use std::collections::HashSet;

/// The geometric primitive of a feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prim {
    Point,
    Line,
    Area,
}

/// An attribute value as the input gives it.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i128),
    Float(f64),
    Str(String),
    List(Vec<Value>),
    /// a JSON object (GeoJSON only), keys in input order
    Map(Vec<(String, Value)>),
}

/// World-unit point.
pub type Pt = (i64, i64);

/// One input feature.
#[derive(Clone, Debug, PartialEq)]
pub struct Feature {
    /// the layer / class name, upper case
    pub cls: String,
    pub prim: Prim,
    /// areas: closed rings; lines: polylines; points: one point per part
    pub parts: Vec<Vec<Pt>>,
    /// per-point Z (S-57 SOUNDG depth, GeoJSON third coordinate), when the geometry has Z
    pub z: Option<Vec<Value>>,
    /// attributes in input order
    pub attrs: Vec<(String, Value)>,
}

/// One input record: a feature, or a feature the reader dropped (with a reason code).
#[derive(Clone, Debug, PartialEq)]
pub enum Record {
    Feature(Feature),
    Drop {
        cls: String,
        reason: &'static str,
        /// the report's detail text of the drop
        detail: String,
        /// dropped before the class is looked at (GeoJSON without coordinates): the drop wins
        /// over an unknown class
        early: bool,
        /// the feature's fields (S-57: with LNAM_REFS), kept for the report of collection
        /// objects, which have no geometry
        attrs: Vec<(String, Value)>,
    },
}

/// Where a cell comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Source {
    #[default]
    S57,
    GeoJson,
}

/// The features of one input cell, with the input index of every record.
#[derive(Clone, Debug, Default)]
pub struct Cell {
    pub name: String,
    /// the file name (`US5MIACC.000`)
    pub file: String,
    pub source: Source,
    pub records: Vec<(usize, Record)>,
    /// S-57: the layer names as GDAL gives them (`Generic`), by upper-case class name
    pub layer_names: Vec<(String, String)>,
    pub age: Age,
}

/// How old the data of an input cell is, as its producer says; days `YYYY-MM-DD`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Age {
    pub issued: Option<String>,
    /// the update number of the cell; None: not a chart cell (GeoJSON)
    pub update: Option<usize>,
    /// the day of that update
    pub updated: Option<String>,
}

impl Age {
    /// `issued` and `updated` as in the files: `YYYYMMDD`, anything else is no date.
    pub fn new(issued: &[u8], update: usize, updated: &[u8]) -> Age {
        let day = |d: &[u8]| {
            let d = std::str::from_utf8(d).ok().filter(|d| d.len() == 8)?;
            crate::clock::check_date(&format!("{d}000000")).ok()?;
            Some(format!("{}-{}-{}", &d[..4], &d[4..6], &d[6..]))
        };
        let issued = day(issued);
        Age {
            updated: day(updated)
                .or_else(|| issued.clone())
                .filter(|_| update > 0),
            issued,
            update: Some(update),
        }
    }

    /// The day of the last change.
    pub fn day(&self) -> Option<&str> {
        self.issued.as_deref().max(self.updated.as_deref())
    }
}

/// The whole input.
#[derive(Clone, Debug, Default)]
pub struct Input {
    pub cells: Vec<Cell>,
    /// what the reader has to say about update files, withdrawn and unreadable cells:
    /// (warning kind, text) of the report
    pub notes: Vec<(&'static str, String)>,
    /// how many of the notes come before the renamed GeoJSON files
    pub notes_first: usize,
    /// GeoJSON files that got another name because theirs was taken, one sentence each
    pub renamed: Vec<String>,
}

impl Input {
    /// The names of the GeoJSON files given next to cells.  They are overlays: no chart of a
    /// usage band, drawn at the view levels of every band.
    pub fn overlays(&self) -> HashSet<String> {
        let gj = |c: &&Cell| matches!(c.source, Source::GeoJson);
        if self.cells.iter().all(|c| gj(&c)) {
            return HashSet::new();
        }
        self.cells
            .iter()
            .filter(gj)
            .map(|c| c.name.clone())
            .collect()
    }
}
