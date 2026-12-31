// SPDX-License-Identifier: AGPL-3.0-or-later
//! GeoJSON input: property `s57` (or `class`) names the S-57 class; a feature without
//! it is dropped, a file without any is refused, unless a default class is given.  Every other property is an attribute (key upper case,
//! value as parsed).  The third coordinate of a point is kept as its Z.

use std::path::Path;

use serde_json::Value as J;

use crate::feature::{Cell, Feature, Prim, Record, Source, Value};
use crate::pyfmt::{float_repr, py_repr};
use crate::s57::{stem, InputError};
use crate::world::checked_world;

fn value(j: &J) -> Value {
    match j {
        J::Null => Value::Null,
        J::Bool(b) => Value::Bool(*b),
        J::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Int(i.into())
            } else if let Some(u) = n.as_u64() {
                Value::Int(u.into())
            } else {
                Value::Float(n.as_f64().unwrap_or(f64::NAN))
            }
        }
        J::String(s) => Value::Str(s.clone()),
        J::Array(a) => Value::List(a.iter().map(value).collect()),
        J::Object(m) => Value::Map(m.iter().map(|(k, v)| (k.clone(), value(v))).collect()),
    }
}

/// Python truthiness of a JSON value.
fn truthy(j: &J) -> bool {
    match j {
        J::Null => false,
        J::Bool(b) => *b,
        J::Number(n) => n.as_f64() != Some(0.0),
        J::String(s) => !s.is_empty(),
        J::Array(a) => !a.is_empty(),
        J::Object(m) => !m.is_empty(),
    }
}

/// Python `str()` of a scalar JSON value.
fn py_str(j: &J) -> String {
    match j {
        J::String(s) => s.clone(),
        J::Bool(true) => "True".into(),
        J::Bool(false) => "False".into(),
        J::Null => "None".into(),
        J::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => i.to_string(),
            (_, Some(u)) => u.to_string(),
            _ => float_repr(n.as_f64().unwrap_or(f64::NAN)),
        },
        other => other.to_string(),
    }
}

fn num(j: &J) -> Result<f64, InputError> {
    j.as_f64()
        .ok_or_else(|| InputError(format!("coordinate {j} is no number")))
}

fn pt(c: &J) -> Result<(i64, i64), InputError> {
    let a = c
        .as_array()
        .filter(|a| a.len() >= 2)
        .ok_or_else(|| InputError(format!("position {c} has no two numbers")))?;
    checked_world(num(&a[0])?, num(&a[1])?)
        .ok_or_else(|| InputError(format!("position {c} is not on the globe")))
}

fn line(c: &J) -> Result<Vec<(i64, i64)>, InputError> {
    match c.as_array() {
        Some(a) => a.iter().map(pt).collect(),
        None => Err(InputError(format!("{c} is no list of positions"))),
    }
}

fn ring(c: &J) -> Result<Vec<(i64, i64)>, InputError> {
    let mut ln = line(c)?;
    if let (Some(&a), Some(&b)) = (ln.first(), ln.last()) {
        if a != b {
            ln.push(a);
        }
    }
    Ok(ln)
}

fn list(c: &J) -> Result<&Vec<J>, InputError> {
    c.as_array()
        .ok_or_else(|| InputError(format!("coordinates {c} are no list")))
}

/// One GeoJSON file (a FeatureCollection or a single Feature) -> a cell named after the file
/// stem.  Anything else is an error: it would give an empty chart without a word.
pub fn read(path: &Path, default_class: Option<&str>) -> Result<Cell, InputError> {
    let text = std::fs::read_to_string(path).map_err(|e| InputError(e.to_string()))?;
    let gj: J = serde_json::from_str(&text).map_err(|e| InputError(e.to_string()))?;
    let mut cell = Cell {
        name: stem(path),
        file: path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default(),
        source: Source::GeoJson,
        records: Vec::new(),
        layer_names: Vec::new(),
        age: Default::default(),
    };
    let feats = match gj.get("features").and_then(J::as_array) {
        Some(l) => l.as_slice(),
        None if gj.get("type").and_then(J::as_str) == Some("Feature") => std::slice::from_ref(&gj),
        None => {
            return Err(InputError(
                "it is no GeoJSON FeatureCollection or Feature".into(),
            ))
        }
    };
    let nomap = serde_json::Map::new();
    for (i, f) in feats.iter().enumerate() {
        let g = f.get("geometry").filter(|g| truthy(g));
        let t_json = g.and_then(|g| g.get("type"));
        let mut t = t_json.and_then(J::as_str);
        let mut t_val = t_json.map_or(Value::Null, value);
        let c = g
            .and_then(|g| g.get("coordinates"))
            .filter(|c| !c.is_null());
        let props = f
            .get("properties")
            .filter(|p| truthy(p))
            .and_then(J::as_object)
            .unwrap_or(&nomap);
        let named = [props.get("s57"), props.get("class")]
            .into_iter()
            .flatten()
            .find(|v| truthy(v));
        let cls = match named {
            Some(v) => py_str(v),
            None => default_class.unwrap_or("").into(),
        }
        .to_uppercase();
        let drop = |reason, detail: String, early| Record::Drop {
            cls: cls.clone(),
            reason,
            detail,
            early,
            attrs: Vec::new(),
        };
        if cls.is_empty() {
            let detail = "no property s57 (or class) with the S-57 class".to_string();
            cell.records.push((i, drop("no-class", detail, true)));
            continue;
        }
        if matches!(t, Some("Point") | Some("MultiPoint")) && c.is_none() {
            t = None;
            t_val = Value::Null;
        }
        let Some(c) = c else {
            let reason = if t_val == Value::Null {
                "no-geometry"
            } else {
                "geometry-type"
            };
            let detail = format!("geometry type {}, no coordinates", py_repr(&t_val));
            cell.records.push((i, drop(reason, detail, true)));
            continue;
        };
        let is_point = matches!(t, Some("Point") | Some("MultiPoint"));
        let mut z = None;
        let (prim, mut parts) = match t {
            Some("Point") | Some("MultiPoint") => {
                let pts: Vec<&J> = if t == Some("Point") {
                    vec![c]
                } else {
                    list(c)?.iter().collect()
                };
                let pts: Vec<&J> = pts.into_iter().filter(|p| truthy(p)).collect();
                let mut ps = Vec::new();
                let mut zs = Vec::new();
                for p in pts {
                    ps.push(vec![pt(p)?]);
                    zs.push(p.get(2).map_or(Value::Null, value));
                }
                z = Some(zs);
                (Prim::Point, ps)
            }
            Some("LineString") => (Prim::Line, vec![line(c)?]),
            Some("MultiLineString") => (
                Prim::Line,
                list(c)?.iter().map(line).collect::<Result<_, _>>()?,
            ),
            Some("Polygon") => (
                Prim::Area,
                list(c)?.iter().map(ring).collect::<Result<_, _>>()?,
            ),
            Some("MultiPolygon") => {
                let mut rs = Vec::new();
                for poly in list(c)? {
                    for r in list(poly)? {
                        rs.push(ring(r)?);
                    }
                }
                (Prim::Area, rs)
            }
            _ => {
                let detail = format!("geometry type {}", py_repr(&t_val));
                cell.records.push((i, drop("geometry-type", detail, false)));
                continue;
            }
        };
        let min = if is_point { 1 } else { 2 };
        parts.retain(|p| p.len() >= min);
        if parts.is_empty() {
            let detail = "no part with two points".to_string();
            cell.records
                .push((i, drop("degenerate-geometry", detail, false)));
            continue;
        }
        if z.as_ref()
            .is_some_and(|zs| zs.iter().all(|v| *v == Value::Null))
        {
            z = None;
        }
        let attrs = props
            .iter()
            .map(|(k, v)| (k.to_uppercase(), value(v)))
            .filter(|(k, _)| k != "S57" && k != "CLASS")
            .collect();
        cell.records.push((
            i,
            Record::Feature(Feature {
                cls,
                prim,
                parts,
                z,
                attrs,
            }),
        ));
    }
    let no_class = |r: &(usize, Record)| matches!(&r.1, Record::Drop { cls, .. } if cls.is_empty());
    if !cell.records.is_empty() && cell.records.iter().all(no_class) {
        return Err(InputError(format!(
            "none of its {} feature(s) says what it is. Each one needs a property s57 with its S-57 \
             class, for example \"s57\": \"DEPARE\"; --default-class CLASS gives one class to all \
             that have none",
            cell.records.len()
        )));
    }
    Ok(cell)
}
