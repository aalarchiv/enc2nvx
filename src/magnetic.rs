// SPDX-License-Identifier: AGPL-3.0-or-later
//! Magnetic variation (MAGVAR) and local magnetic anomalies (LOCMAG).
//!
//! A plotter has no drawing rule for these classes and fills an area of them with solid magenta,
//! so no object of them is stored.  A variation becomes two lines of text, as on printed charts:
//! "MAGNETIC VARIATION" / "4°E 2025 (9'E)"; an anomaly a caution area (CTNARE) whose text a tap
//! shows, with two lines of text.

use crate::feature::{Feature, Prim, Value};
use crate::layout::{blank, Part, P};
use crate::prepare::NAME_ONLY;
use crate::report::{set, Report};

/// Attributes of a converted object, read by `labels`: the two lines and the year of the value.
pub(crate) const LINE1: &str = "__magnetic";
pub(crate) const LINE2: &str = "__magnetic2";
pub(crate) const YEAR: &str = "__year";
/// Minutes a year; more is an error of the source, not a chart value.
const CHANGE_MAX: f64 = 60.0;
/// World units between two variation texts: 8 NM at 55 degrees, 620 pixels at view level 5.
const GRID: f64 = 25600.0;

type Attrs = Vec<(String, Value)>;

fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Int(i) => Some(*i as f64),
        Value::Float(f) if f.is_finite() => Some(*f),
        _ => None,
    }
}

fn get<'a>(attrs: &'a Attrs, key: &str) -> Option<&'a Value> {
    attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// Whole minutes without a sign: 240 -> "4°", 310 -> "5°10'".
fn angle(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        (d, 0) => format!("{d}°"),
        (d, m) => format!("{d}°{m:02}'"),
    }
}

fn whole(v: f64) -> i64 {
    (v.abs() + 0.5).floor() as i64
}

fn side(v: f64, size: i64) -> &'static str {
    match size {
        0 => "",
        _ if v < 0.0 => "W",
        _ => "E",
    }
}

/// A year of four digits, or 0.
fn year_of(v: Option<&Value>) -> i64 {
    let s = match v {
        Some(Value::Str(s)) => s.trim().to_string(),
        v => num(v).map_or(String::new(), |v| (v as i64).to_string()),
    };
    if s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()) {
        s.parse().unwrap_or(0)
    } else {
        0
    }
}

/// The second line, the year (or 0) and whether the yearly change is impossible; None without a
/// usable value.
fn variation_text(attrs: &Attrs) -> Option<(String, i64, bool)> {
    let v = num(get(attrs, "VALMAG")).filter(|v| v.abs() <= 180.0)?;
    let n = whole(v * 60.0);
    let mut text = angle(n) + side(v, n);
    let year = year_of(get(attrs, "RYRMGV"));
    if year > 0 {
        text += &format!(" {year}");
    }
    let change = num(get(attrs, "VALACM"));
    let wrong = change.is_some_and(|c| c.abs() > CHANGE_MAX);
    if let (Some(c), false) = (change, wrong) {
        let n = whole(c);
        text += &format!(" ({n}'{})", side(c, n));
    }
    Some((text, year, wrong))
}

/// VALLMA (minutes) -> "5°", "" without a value.  Only a negative value tells the direction.
fn anomaly_text(v: Option<&Value>) -> String {
    let v = num(v).unwrap_or(0.0);
    match whole(v) {
        0 => String::new(),
        n => angle(n) + if v < 0.0 { "W" } else { "" },
    }
}

/// What becomes of an input object.
pub(crate) enum Taken {
    /// another class: nothing changed
    Keep,
    /// goes on as this object (the attributes are changed in place)
    As(Feature),
    /// a variation without a usable value
    Nothing,
}

/// The magnetic objects of one input file.
#[derive(Default)]
pub(crate) struct Intake {
    variations: usize,
    changes: usize,
    anomalies: usize,
}

impl Intake {
    pub(crate) fn take(
        &mut self,
        f: &Feature,
        attrs: &mut Attrs,
        nw: &mut Vec<(String, &'static str)>,
        det: &mut Attrs,
    ) -> Taken {
        let like = |cls: &str, prim, parts| {
            Taken::As(Feature {
                cls: cls.into(),
                prim,
                parts,
                z: None,
                attrs: Vec::new(),
            })
        };
        match f.cls.as_str() {
            "MAGVAR" => {
                let Some((line, year, wrong)) = variation_text(attrs) else {
                    return Taken::Nothing;
                };
                self.variations += 1;
                self.changes += usize::from(wrong);
                for (k, v) in std::mem::take(attrs) {
                    let reason = match k.as_str() {
                        "VALMAG" => continue,
                        "VALACM" if !wrong => continue,
                        "RYRMGV" if year > 0 => continue,
                        "VALACM" | "RYRMGV" => "attribute-value-out-of-range",
                        _ => "attribute-not-written",
                    };
                    nw.push((k.clone(), reason));
                    set(det, &k, v);
                }
                attrs.push((LINE1.into(), Value::Str("MAGNETIC VARIATION".into())));
                attrs.push((LINE2.into(), Value::Str(line)));
                attrs.push((YEAR.into(), Value::Int(year as i128)));
                attrs.push((NAME_ONLY.into(), Value::Bool(true)));
                like("MAGVAR", f.prim, f.parts.clone())
            }
            "LOCMAG" => {
                self.anomalies += 1;
                let value = anomaly_text(get(attrs, "VALLMA"));
                let mut text = "Local magnetic anomaly".to_string();
                if !value.is_empty() {
                    // plotters lose a letter at the end of an information text for every letter
                    // outside ASCII: no degree sign
                    let plain = value.replace('°', " deg ").replace('\'', " min ");
                    let plain = plain.replace("  ", " ");
                    text += &format!(": {} from the normal variation", plain.trim_end());
                }
                for key in ["OBJNAM", "INFORM"] {
                    if let Some(Value::Str(s)) = get(attrs, key).filter(|v| !is_blank(v)) {
                        text += "; ";
                        text += s.trim();
                    }
                }
                attrs.retain(|(k, _)| !matches!(k.as_str(), "OBJNAM" | "INFORM" | "VALLMA"));
                attrs.push(("INFORM".into(), Value::Str(text)));
                attrs.push((LINE1.into(), Value::Str("MAGNETIC ANOMALY".into())));
                attrs.push((LINE2.into(), Value::Str(value)));
                if f.prim == Prim::Line {
                    // a caution line does not exist
                    let (x, y) = crate::labels::middle_of(&f.parts);
                    let at = (x.round_ties_even() as i64, y.round_ties_even() as i64);
                    return like("CTNARE", Prim::Point, vec![vec![at]]);
                }
                like("CTNARE", f.prim, f.parts.clone())
            }
            _ => Taken::Keep,
        }
    }

    pub(crate) fn warn(&self, rep: &mut Report, of: &str) {
        let (v, c, a) = (self.variations, self.changes, self.anomalies);
        if v > 0 {
            rep.warn(
                "magnetic-variation-as-text",
                format!(
                    "{v} magnetic variation object(s) (MAGVAR){of}: written as text (value, year, yearly change) about \
every 8 nautical miles, not piece by piece; a plotter would fill the areas with a solid colour"
                ),
            );
        }
        if c > 0 {
            rep.warn(
                "magnetic-change-left-out",
                format!(
                    "{c} magnetic variation object(s){of} with a yearly change above 60 minutes, which cannot be right: \
the variation is written without it"
                ),
            );
        }
        if a > 0 {
            rep.warn(
                "magnetic-anomaly-as-caution",
                format!(
                    "{a} local magnetic anomaly object(s) (LOCMAG){of}: written as caution areas; a tap shows the \
value and the text of the source"
                ),
            );
        }
    }
}

fn is_blank(v: &Value) -> bool {
    !matches!(v, Value::Str(s) if !blank(s))
}

/// The points of a fixed world grid inside an area (even-odd rule over all rings), by rows.
/// Fixed, so the pieces of an area cut at cell borders give each text once.
pub(crate) fn grid_points(parts: &[Part]) -> Vec<P> {
    let half = GRID / 2.0;
    let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
    for p in parts.iter().flat_map(|r| r.iter()) {
        low = low.min(p.1);
        high = high.max(p.1);
    }
    let mut out = Vec::new();
    let first = ((low - half) / GRID).ceil() as i64;
    let last = ((high - half) / GRID).floor() as i64;
    for j in first..=last {
        let y = j as f64 * GRID + half;
        let mut xs = Vec::new();
        for w in parts.iter().flat_map(|r| r.windows(2)) {
            let ((x0, y0), (x1, y1)) = (w[0], w[1]);
            if (y0 <= y && y < y1) || (y1 <= y && y < y0) {
                xs.push(x0 + (y - y0) * (x1 - x0) / (y1 - y0));
            }
        }
        xs.sort_by(f64::total_cmp);
        for pair in xs.chunks_exact(2) {
            let mut i = ((pair[0] - half) / GRID).ceil();
            while i * GRID + half < pair[1] {
                out.push((i * GRID + half, y));
                i += 1.0;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn line(v: f64, change: Option<f64>, year: &str) -> Option<(String, bool)> {
        let mut a = vec![("VALMAG".to_string(), Value::Float(v))];
        if let Some(c) = change {
            a.push(("VALACM".into(), Value::Float(c)));
        }
        a.push(("RYRMGV".into(), Value::Str(year.into())));
        variation_text(&a).map(|(t, _, wrong)| (t, wrong))
    }

    #[test]
    fn texts() {
        for (v, c, year, want, bad) in [
            (4.0, Some(9.0), "2025", "4°E 2025 (9'E)", false),
            (5.17, Some(11.0), "2024", "5°10'E 2024 (11'E)", false),
            (-6.5, Some(-6.0), "2021", "6°30'W 2021 (6'W)", false),
            (0.0, Some(0.0), "2020", "0° 2020 (0')", false),
            (2.66, None, "", "2°40'E", false),
            (1.999, None, "20", "2°E", false),
            (4.0, Some(119.0), "2025", "4°E 2025", true),
        ] {
            assert_eq!(line(v, c, year), Some((want.to_string(), bad)));
        }
        assert_eq!(line(181.0, None, "2025"), None);
        for (v, want) in [(300.0, "5°"), (195.0, "3°15'"), (-60.0, "1°W"), (0.0, "")] {
            assert_eq!(anomaly_text(Some(&Value::Float(v))), want);
        }
        assert_eq!(anomaly_text(None), "");
    }

    #[test]
    fn pieces_of_an_area_give_every_text_once() {
        let area = |x0: f64, x1: f64| {
            let (y0, y1) = (-30000.0, 90000.0);
            vec![Arc::new(vec![
                (x0, y0),
                (x1, y0),
                (x1, y1),
                (x0, y1),
                (x0, y0),
            ])]
        };
        let whole = grid_points(&area(-70000.0, 100000.0));
        let mut cut = grid_points(&area(-70000.0, 12800.0)); // the cut lies on a grid point
        cut.extend(grid_points(&area(12800.0, 100000.0)));
        cut.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.total_cmp(&b.0)));
        assert_eq!(whole.len(), 7 * 5);
        assert_eq!(cut, whole);
    }
}
