// SPDX-License-Identifier: AGPL-3.0-or-later
//! Feature preparation, stage "read": the input features (`feature::Input`) become converter
//! features with a report row each.  The class table is applied (input aliases mapped, unknown
//! classes dropped, S-64 NEWOBJ wrappers and S-57 collection objects skipped by rule), the
//! attributes are sorted into written / not written by the attribute tables and the
//! storage-letter encoder, and soundings become one feature per point with the depth (the
//! geometry Z) as VALSOU.

use crate::areas::{DEPTH_MAX, DEPTH_MIN};
use crate::attrs::{num, signal_group_text, value_fits, EncodeError};
use crate::feature::{Cell, Feature, Input, Prim, Pt, Record, Source, Value};
use crate::magnetic::Taken;
use crate::pyfmt::{py_float, py_int, py_repr, py_str, str_repr};
use crate::report::{is_vital, middle, set, Report, Row, UNUSABLE_DEPTH};
use crate::tables;
use crate::text::{readable_texts, Texts};

/// One converter feature.
#[derive(Clone, Debug, PartialEq)]
pub struct PFeature {
    /// the input class acronym (an alias stays the alias; its class byte is the target's)
    pub cls: String,
    pub prim: Prim,
    pub parts: Vec<Vec<Pt>>,
    /// the attributes written, in S-57 units, input order
    pub attrs: Vec<(String, Value)>,
    /// the report row of the input feature
    pub row: usize,
}

/// A feature the converter adds (no input feature, no report row), corners not yet on the
/// integer grid: the direction arrows of traffic lanes.
#[derive(Clone, Debug, PartialEq)]
pub struct Derived {
    pub cls: String,
    pub prim: Prim,
    pub parts: Vec<Vec<(f64, f64)>>,
}

/// The converter features of one cell.
#[derive(Clone, Debug, Default)]
pub struct PCell {
    pub name: String,
    pub features: Vec<PFeature>,
    /// the derived features, after the input ones
    pub derived: Vec<Derived>,
}

/// A hard error of the preparation (the Python converter fails there too).
#[derive(Debug, Clone)]
pub struct PrepareError(pub String);

impl std::fmt::Display for PrepareError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<EncodeError> for PrepareError {
    fn from(e: EncodeError) -> Self {
        PrepareError(format!("{e:?}"))
    }
}

const COLLECTION_CLASSES: &[&str] = &["C_AGGR", "C_ASSO"];

/// The attributes of one feature: (written, not written with reason, values of the not
/// written ones).
type Sorted = (
    Vec<(String, Value)>,
    Vec<(String, &'static str)>,
    Vec<(String, Value)>,
);

fn not_of_class(acr: &str) -> &'static str {
    if tables::get().no_nav_slot.contains(acr) {
        "no-nav-slot"
    } else {
        "attribute-not-of-class"
    }
}

fn is_text_letter(letter: char) -> bool {
    matches!(letter, 'A' | 'S' | 'T' | 'B')
}

fn sgv(v: &Value) -> Result<Value, PrepareError> {
    signal_group_text(v).ok_or_else(|| PrepareError("a null item in a signal-group list".into()))
}

/// A scalar after the text / number rules: written, or not written with a reason.
fn scalar(
    byte: u8,
    acr: &str,
    letter: char,
    v: Value,
    out: &mut Sorted,
) -> Result<(), PrepareError> {
    // text stays text, also when it looks like a number (a buoy named "2")
    let v = match (letter, &v) {
        ('A' | 'S' | 'T', Value::Str(_)) => v,
        ('A' | 'S' | 'T' | 'B', _) => sgv(&v)?,
        _ => num(v),
    };
    if let Value::Str(_) = v {
        if is_text_letter(letter) {
            set(&mut out.0, acr, v);
        } else {
            out.1.push((acr.to_string(), "attribute-not-written"));
            set(&mut out.2, acr, v);
        }
        return Ok(());
    }
    if !value_fits(byte, acr, &v)? {
        out.1
            .push((acr.to_string(), "attribute-value-out-of-range"));
        set(&mut out.2, acr, v);
        return Ok(());
    }
    set(&mut out.0, acr, v);
    Ok(())
}

/// S-57 fields -> attributes (s57read._attrs_of).
fn s57_attrs(byte: u8, fields: &[(String, Value)]) -> Result<Sorted, PrepareError> {
    let t = tables::get();
    let allowed = t.acronyms(byte);
    let mut out: Sorted = Default::default();
    for (ku, v) in fields {
        let ku = &nav_acronym(byte, ku);
        if !allowed.contains(ku) {
            out.1.push((ku.clone(), not_of_class(ku)));
            let d = match v {
                Value::List(_) => Value::Str(py_str(v)),
                other => other.clone(),
            };
            set(&mut out.2, ku, d);
            continue;
        }
        let letter = t.letter(byte, ku);
        let mut v = v.clone();
        if letter == 'B' && matches!(v, Value::List(_)) {
            v = sgv(&v)?;
        }
        if let Value::List(items) = &v {
            let items = match letter {
                'L' => list_items(items),
                _ => items.clone(),
            };
            let ints: Option<Vec<i128>> = items.iter().map(|x| py_int(&py_str(x))).collect();
            match ints {
                Some(ints) if !ints.is_empty() => {
                    if letter == 'L' && ints.iter().all(|i| (0..256).contains(i)) {
                        set(
                            &mut out.0,
                            ku,
                            Value::List(ints.into_iter().map(Value::Int).collect()),
                        );
                        continue;
                    }
                    if letter == 'E' && ints.len() == 1 {
                        set(&mut out.0, ku, Value::Int(ints[0]));
                        continue;
                    }
                }
                _ => {}
            }
            out.1.push((ku.clone(), "attribute-not-written"));
            set(&mut out.2, ku, Value::Str(py_str(&v)));
            continue;
        }
        scalar(byte, ku, letter, v, &mut out)?;
    }
    Ok(out)
}

/// The items of an S-57 list; "4/1" (sand over mud) is two of them, the upper layer first.
fn list_items(items: &[Value]) -> Vec<Value> {
    items
        .iter()
        .flat_map(|x| match x {
            Value::Str(s) if s.contains('/') => s
                .split('/')
                .filter(|t| !t.is_empty())
                .map(|t| Value::Str(t.into()))
                .collect(),
            other => vec![other.clone()],
        })
        .collect()
}

/// A GeoJSON property of a list attribute (letter L: CATLMK, COLOUR, STATUS ...) as a list of
/// integers: `[4, 1]`, `["4", "1"]`, `"4,1"`, a lone `19` or `"19"`.  A one-item list of an
/// enumeration (letter E) is its item.  `None`: keep the value, the caller reports it.
fn list_attr_value(v: &Value, letter: char) -> Option<Value> {
    let int = |x: &Value| match x {
        Value::Float(f) if f.is_finite() && f.fract() == 0.0 => Some(*f as i128),
        other => py_int(&py_str(other)),
    };
    let ints: Option<Vec<i128>> = match (letter, v) {
        ('L', Value::Str(s)) => {
            let items: Vec<Value> = s.split(',').map(|x| Value::Str(x.into())).collect();
            list_items(&items).iter().map(int).collect()
        }
        ('L', Value::List(l)) => list_items(l).iter().map(int).collect(),
        ('L', Value::Int(_) | Value::Float(_)) => int(v).map(|i| vec![i]),
        ('E', Value::List(l)) => l.iter().map(int).collect(),
        _ => None,
    };
    let ints = ints?;
    if letter == 'E' {
        return (ints.len() == 1).then(|| Value::Int(ints[0]));
    }
    (!ints.is_empty() && ints.iter().all(|i| (0..256).contains(i)))
        .then(|| Value::List(ints.into_iter().map(Value::Int).collect()))
}

/// GeoJSON properties -> attributes (nv2write.geojson_to_features).
fn geojson_attrs(byte: u8, cls: &str, props: &[(String, Value)]) -> Result<Sorted, PrepareError> {
    let t = tables::get();
    let allowed = t.acronyms(byte);
    let mut out: Sorted = Default::default();
    for (ku, v) in props {
        let ku = &nav_acronym(byte, ku);
        if !allowed.contains(ku) && !(cls == "SOUNDG" && ku == "VALSOU") {
            out.1.push((ku.clone(), not_of_class(ku)));
            let d = match v {
                Value::List(_) | Value::Map(_) => Value::Str(py_str(v)),
                other => other.clone(),
            };
            set(&mut out.2, ku, d);
            continue;
        }
        if *v == Value::Null {
            continue;
        }
        let letter = t.letter(byte, ku);
        let mut v = v.clone();
        if letter == 'B' && matches!(v, Value::List(_)) {
            v = sgv(&v)?;
        }
        match list_attr_value(&v, letter) {
            Some(list @ Value::List(_)) => {
                set(&mut out.0, ku, list);
                continue;
            }
            Some(item) => v = item,
            None => {}
        }
        if matches!(v, Value::List(_) | Value::Map(_)) {
            out.1.push((ku.clone(), "attribute-not-written"));
            set(&mut out.2, ku, Value::Str(py_str(&v)));
            continue;
        }
        scalar(byte, ku, letter, v, &mut out)?;
    }
    Ok(out)
}

/// Python `float(z)` of a sounding depth.
fn depth(z: &Value) -> Result<f64, PrepareError> {
    match z {
        Value::Int(i) => Ok(*i as f64),
        Value::Float(f) => Ok(*f),
        Value::Bool(b) => Ok(*b as u8 as f64),
        Value::Str(s) => py_float(s).ok_or_else(|| PrepareError(format!("depth {s:?}"))),
        other => Err(PrepareError(format!("depth {}", py_str(other)))),
    }
}

/// The no-nav-slot acronyms of a cell, counted in first-seen order.
#[derive(Default)]
struct NoSlot(Vec<(String, usize)>);

impl NoSlot {
    fn add(&mut self, nw: &[(String, &'static str)]) {
        for (a, reason) in nw {
            if *reason != "no-nav-slot" {
                continue;
            }
            match self.0.iter_mut().find(|(k, _)| k == a) {
                Some(slot) => slot.1 += 1,
                None => self.0.push((a.clone(), 1)),
            }
        }
    }

    /// Python `Counter.most_common()`: by count, ties in first-seen order.
    fn most_common(mut self) -> Vec<(String, usize)> {
        self.0.sort_by_key(|e| std::cmp::Reverse(e.1));
        self.0
    }
}

const NOSLOT_TAIL: &str =
    "has no slot on any class of the chart format; the VALUE is kept in this \
report (attr_not_written_detail rows / attrs_no_slot), not written to the cell, not silently lost";

/// Make a plotter draw the direction of a radio reporting point (RDOCAL) as S-52 does.  It draws a
/// pointer along ORIENT for TRAFIC 3 and a double one for TRAFIC 4, a bare circle for 1 / 2, and
/// points north when ORIENT is missing.  So 1 / 2 with ORIENT become 3, and 3 / 4 without ORIENT
/// are left out; INFORM keeps the value.  True when the attributes were changed.
fn reporting_point_attrs(f: &Feature, attrs: &mut Vec<(String, Value)>) -> bool {
    if f.cls != "RDOCAL" || f.prim != Prim::Point {
        return false;
    }
    let find = |acr: &str| attrs.iter().find(|(k, _)| k == acr).map(|(_, v)| v);
    let (one_two, word) = match find("TRAFIC") {
        Some(v) if is_number(v, 1) => (true, "inbound"),
        Some(v) if is_number(v, 2) => (true, "outbound"),
        Some(v) if is_number(v, 3) => (false, "one-way"),
        Some(v) if is_number(v, 4) => (false, "two-way"),
        _ => return false,
    };
    let oriented = find("ORIENT").is_some_and(|v| *v != Value::Null);
    if oriented != one_two {
        return false;
    }
    let inform = match find("INFORM") {
        Some(Value::Str(old)) if !old.is_empty() => format!("{old}; Traffic: {word}"),
        _ => format!("Traffic: {word}"),
    };
    if oriented {
        set(attrs, "TRAFIC", Value::Int(3));
    } else {
        attrs.retain(|(k, _)| k != "TRAFIC");
    }
    set(attrs, "INFORM", Value::Str(inform));
    true
}

fn is_number(v: &Value, n: i32) -> bool {
    match v {
        Value::Int(i) => *i == n.into(),
        Value::Float(x) => *x == f64::from(n),
        _ => false,
    }
}

/// The report's note on `n` changed reporting points (`of`: " of <cell>" or nothing).
fn warn_reporting(rep: &mut Report, n: usize, of: &str) {
    if n > 0 {
        rep.warn(
            "reporting-point-direction",
            format!(
                "{n} radio reporting point(s) (RDOCAL){of}: TRAFIC inbound / outbound written as one-way, \
or left out without ORIENT, so that the direction is drawn right; INFORM keeps the value"
            ),
        );
    }
}

/// An RCTLPT point becomes an outline (`arrows::route_point`): a plotter's own symbol always points
/// north.  The attributes the outline has no slot for keep their values in the report.  True for
/// such a point.
fn emit_route_point(
    f: &Feature,
    attrs: &[(String, Value)],
    cell: &str,
    row: usize,
    nw: &mut Vec<(String, &'static str)>,
    det: &mut Vec<(String, Value)>,
    out: &mut Vec<PFeature>,
) -> bool {
    if f.cls != "RCTLPT" || f.prim != Prim::Point {
        return false;
    }
    for p in f.parts.iter().filter_map(|part| part.first()) {
        let (ring, attrs) = crate::arrows::route_point(*p, attrs, cell);
        out.push(PFeature {
            cls: crate::arrows::ARROW_CLASS.into(),
            prim: Prim::Area,
            parts: vec![ring],
            attrs,
            row,
        });
    }
    for (k, v) in attrs {
        if k != "OBJNAM" && k != "INFORM" {
            nw.push((k.clone(), "attribute-not-of-class"));
            set(det, k, v.clone());
        }
    }
    true
}

/// The report's note on `n` recommended traffic lane points written as outlines.
fn warn_route(rep: &mut Report, n: usize, of: &str) {
    if n > 0 {
        rep.warn(
            "route-point-direction",
            format!(
                "{n} recommended traffic lane point(s) (RCTLPT){of}: written as an arrow outline along ORIENT (an \
octagon without ORIENT), because the plotter's own symbol always points north; INFORM says it"
            ),
        );
    }
}

/// The mark of an area of which only the name is written.
pub const NAME_ONLY: &str = "__name_only";

/// What becomes of a sea area.
enum SeaArea {
    /// written as it is: another class, a point, or an area with a text
    Keep,
    /// only the name is written
    Name,
    /// neither name nor text: a chart draws nothing for it
    Nothing,
}

/// A sea area (SEAARE) is a name on a chart, not a limit: S-52 draws no boundary for it, but a
/// plotter outlines every area it finds when all chart details are on.  So only the name is written,
/// unless the area carries a text (INFORM: river depths), which a plotter can show only for a stored
/// area.  The other values go to the report.
fn sea_area_name(
    f: &Feature,
    attrs: &mut Vec<(String, Value)>,
    nw: &mut Vec<(String, &'static str)>,
    det: &mut Vec<(String, Value)>,
) -> SeaArea {
    if f.cls != "SEAARE" || f.prim == Prim::Point {
        return SeaArea::Keep;
    }
    let named = attrs
        .iter()
        .any(|(k, v)| k == "OBJNAM" && matches!(v, Value::Str(s) if !crate::layout::blank(s)));
    let text = |k: &str| match k {
        "INFORM" | "NINFOM" | "TXTDSC" | "NTXTDS" => true,
        "OBJNAM" | "NOBJNM" => !named,
        _ => false,
    };
    let empty = |v: &Value| match v {
        Value::Null => true,
        Value::Str(s) => s.is_empty(),
        _ => false,
    };
    if attrs.iter().any(|(k, v)| text(k) && !empty(v)) {
        return SeaArea::Keep;
    }
    for (k, v) in std::mem::take(attrs) {
        if named && k == "OBJNAM" {
            attrs.push((k, v));
        } else {
            nw.push((k.clone(), "attribute-not-written"));
            set(det, &k, v);
        }
    }
    if !named {
        return SeaArea::Nothing;
    }
    attrs.push((NAME_ONLY.into(), Value::Bool(true)));
    SeaArea::Name
}

/// The report's row of a sea area without a name or a text.
fn skip_sea_area(rep: &mut Report, row: usize, det: Vec<(String, Value)>) {
    rep.rows[row].attrs_not_written_detail = det;
    rep.skip(row, "name-only-area", "sea area without a name or a text");
}

/// The report's note on `n` sea areas written as their name.
fn warn_sea(rep: &mut Report, n: usize, of: &str) {
    if n > 0 {
        rep.warn(
            "sea-area-name-only",
            format!(
                "{n} sea area(s) (SEAARE){of}: written as their name without an outline, which would look like a \
limit on the water; areas with an information text keep their shape"
            ),
        );
    }
}

/// The attribute of the class that takes an S-57 attribute of another name: CATROD (category of
/// road) is `catroa` of the road class, with the same values 1..7.
fn nav_acronym(byte: u8, acr: &str) -> String {
    if byte == 0xD0 && acr == "CATROD" {
        "catroa".into()
    } else {
        acr.into()
    }
}

/// The distance of a distance mark (DISMAR) is in its INFORM; the internal attribute `abrchr`
/// repeats it and a label draws it ([`emit_distance`]).  A bare number counts kilometres (sources
/// with another unit name it: "Statute mile 9") and gets the unit; another text of up to 20
/// characters is drawn as it is.  True: the unit was added.
fn distance_mark_attrs(f: &Feature, attrs: &mut Vec<(String, Value)>) -> bool {
    let inform = attrs.iter().find(|(k, _)| k == "INFORM");
    let (true, Some((_, Value::Str(text)))) = (f.cls == "DISMAR", inform) else {
        return false;
    };
    let mut text = text.trim().to_string();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (whole, frac) = text.split_once(['.', ',']).unwrap_or((&text, "0"));
    let bare = digits(whole) && digits(frac);
    if bare {
        let whole = match whole.trim_start_matches('0') {
            "" => "0",
            w => w,
        };
        text = match frac.trim_end_matches('0') {
            "" => format!("{whole}km"),
            frac => format!("{whole}.{frac}km"),
        };
        set(attrs, "INFORM", Value::Str(text.clone()));
    }
    if (1..=20).contains(&text.chars().count()) {
        set(attrs, "abrchr", Value::Str(text));
    }
    bare
}

/// The drawn text of a distance mark: a label at each of its points.
fn emit_distance(f: &Feature, attrs: &[(String, Value)], row: usize, out: &mut Vec<PFeature>) {
    let text = attrs.iter().find(|(k, _)| k == "abrchr");
    let (true, Some((_, text))) = (f.cls == "DISMAR", text) else {
        return;
    };
    for part in &f.parts {
        out.push(PFeature {
            cls: f.cls.clone(),
            prim: Prim::Point,
            parts: vec![part.clone()],
            attrs: vec![
                ("OBJNAM".into(), text.clone()),
                (NAME_ONLY.into(), Value::Bool(true)),
            ],
            row,
        });
    }
}

/// The report's note on `n` distance marks written as kilometres.
fn warn_distance(rep: &mut Report, n: usize, of: &str) {
    if n > 0 {
        rep.warn(
            "distance-in-km",
            format!(
                "{n} distance mark(s) (DISMAR){of} with a number and no unit: written as kilometres, for \
example 12.1km"
            ),
        );
    }
}

/// A road area (ROADWY) becomes its outline as lines and its name as a label inside the area: a
/// plotter draws the road class as lines only.  True for a road area.
fn emit_road(f: &Feature, attrs: &[(String, Value)], row: usize, out: &mut Vec<PFeature>) -> bool {
    if f.cls != "ROADWY" || f.prim != Prim::Area {
        return false;
    }
    let mut push = |prim, attrs| {
        out.push(PFeature {
            cls: f.cls.clone(),
            prim,
            parts: f.parts.clone(),
            attrs,
            row,
        })
    };
    let is_name = |k: &str, v: &Value| {
        k == "OBJNAM" && matches!(v, Value::Str(s) if !crate::layout::blank(s))
    };
    let (name, rest): (Vec<_>, Vec<_>) = attrs.iter().cloned().partition(|(k, v)| is_name(k, v));
    push(Prim::Line, rest);
    if let Some(name) = name.into_iter().next() {
        push(
            Prim::Area,
            vec![name, (NAME_ONLY.into(), Value::Bool(true))],
        );
    }
    true
}

/// The report's note on `n` road areas written as their outline.
fn warn_road(rep: &mut Report, n: usize, of: &str) {
    if n > 0 {
        rep.warn(
            "road-outline",
            format!(
                "{n} road area(s) (ROADWY){of}: written as their outline, because a plotter draws roads only as \
lines; the road category sets the colour"
            ),
        );
    }
}

/// The dangers whose depth a chart shows.
const DANGERS: &[&str] = &["WRECKS", "UWTROC", "OBSTRN"];

/// Can the number be a depth in metres (NaN cannot)?
fn plausible(d: f64) -> bool {
    (DEPTH_MIN..=DEPTH_MAX).contains(&d)
}

/// A danger with a depth that cannot be right: the danger stays, the depth is taken out of its
/// attributes, the report keeps it.  Returns the value; None also when the source gives no depth.
fn danger_depth(
    cls: &str,
    attrs: &mut Vec<(String, Value)>,
    nw: &mut Vec<(String, &'static str)>,
    det: &mut Vec<(String, Value)>,
) -> Option<Value> {
    if !DANGERS.contains(&cls) {
        return None;
    }
    if let Some(at) = attrs.iter().position(|(k, _)| k == "VALSOU") {
        let ok = match attrs[at].1 {
            Value::Null => true,
            Value::Int(i) => plausible(i as f64),
            Value::Float(f) => plausible(f),
            _ => false,
        };
        if ok {
            return None;
        }
        let (k, v) = attrs.remove(at);
        nw.push((k.clone(), "attribute-value-out-of-range"));
        set(det, &k, v.clone());
        return Some(v);
    }
    match det.iter().find(|(k, _)| k == "VALSOU") {
        None | Some((_, Value::Null)) => None,
        Some((_, Value::Str(s))) if s.trim().is_empty() => None,
        Some((_, v)) => Some(v.clone()),
    }
}

/// The highest CATLAM of S-57.  Inland ENCs go on after it (side of the waterway, of the fairway, near a bank ...).
const CATLAM_MAX: i128 = 4;

/// A CATLAM only inland charts have is no value of the chart format: it stays in the report.  The
/// symbol of the mark does not depend on it, but on colour and shape (measured).
fn inland_side(
    attrs: &mut Vec<(String, Value)>,
    nw: &mut Vec<(String, &'static str)>,
    det: &mut Vec<(String, Value)>,
) {
    let inland =
        |(k, v): &(String, Value)| k == "CATLAM" && matches!(v, Value::Int(i) if *i > CATLAM_MAX);
    if let Some(at) = attrs.iter().position(inland) {
        let (k, v) = attrs.remove(at);
        nw.push((k.clone(), "attribute-value-out-of-range"));
        set(det, &k, v);
    }
}

#[cfg(test)]
#[test]
fn inland_side_goes_into_the_report() {
    for (v, stays) in [(1, true), (4, true), (5, false), (23, false)] {
        let mut attrs = vec![
            ("CATLAM".to_string(), Value::Int(v)),
            ("BOYSHP".to_string(), Value::Int(2)),
        ];
        let (mut nw, mut det) = (Vec::new(), Vec::new());
        inland_side(&mut attrs, &mut nw, &mut det);
        assert_eq!(attrs.len(), if stays { 2 } else { 1 }, "{v}");
        assert_eq!(det.is_empty(), stays, "{v}");
    }
}

fn warn_danger(rep: &mut Report, row: usize, file: &str, v: &Value) {
    let r = &rep.rows[row];
    let text = format!(
        "{} #{} of {file} at {}: its depth {} cannot be right (VALSOU, metres, \
         {DEPTH_MIN:.0}..{DEPTH_MAX:.0}); it is in the chart without a depth",
        r.cls,
        r.index,
        r.position(),
        py_repr(v)
    );
    rep.warn(UNUSABLE_DEPTH, text);
}

/// Name and place of a depth, a danger or a mark, for the report of its loss.
fn note_vital(r: &mut Row, f: &Feature, attrs: &[(String, Value)]) {
    if !is_vital(&r.cls) {
        return;
    }
    r.place = f.parts.first().and_then(|p| middle(p));
    r.name = attrs.iter().find_map(|(k, v)| match v {
        Value::Str(s) if k == "OBJNAM" && !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    });
}

/// The soundings of one input feature that are left out.
#[derive(Default)]
struct Lost {
    of: usize,
    /// without a depth
    missing: usize,
    /// with a depth that cannot be right
    bad: usize,
}

impl Lost {
    fn report(&self, rep: &mut Report, row: usize, file: &str) {
        let n = self.missing + self.bad;
        if n == 0 {
            return;
        }
        let what = format!(
            "{n} of {} sounding(s) left out: {} without a depth, {} with a depth outside \
             {DEPTH_MIN:.0}..{DEPTH_MAX:.0} m",
            self.of, self.missing, self.bad
        );
        if n < self.of {
            let r = &rep.rows[row];
            let text = format!("SOUNDG #{} of {file} at {}: {what}", r.index, r.position());
            rep.warn(UNUSABLE_DEPTH, text);
        } else if self.bad > 0 {
            rep.drop(row, "invalid-depth", &what);
        } else {
            rep.drop(row, "sounding-without-depth", &what);
        }
    }
}

/// Emit the features of one input feature (points: one per point, soundings with VALSOU; a
/// sounding without a usable depth is left out).
fn emit(
    f: &Feature,
    attrs: &[(String, Value)],
    row: usize,
    geojson: bool,
    out: &mut Vec<PFeature>,
) -> Result<Lost, PrepareError> {
    let mut lost = Lost::default();
    if f.prim != Prim::Point {
        out.push(PFeature {
            cls: f.cls.clone(),
            prim: f.prim,
            parts: f.parts.clone(),
            attrs: attrs.to_vec(),
            row,
        });
        return Ok(lost);
    }
    let own = attrs.iter().find(|(k, _)| k == "VALSOU").map(|(_, v)| v);
    for (k, part) in f.parts.iter().enumerate() {
        let mut a = attrs.to_vec();
        if f.cls == "SOUNDG" {
            lost.of += 1;
            let z = f.z.as_ref().and_then(|zs| zs.get(k));
            let z = match (own, z) {
                (Some(v), _) if geojson => v,
                (_, Some(z)) if *z != Value::Null => z,
                (Some(v), _) => v,
                (None, _) => &Value::Null,
            };
            if *z == Value::Null {
                lost.missing += 1;
                continue;
            }
            let d = depth(z)?;
            if !plausible(d) {
                lost.bad += 1;
                continue;
            }
            if !(geojson && own.is_some()) {
                set(&mut a, "VALSOU", Value::Float(d));
            }
        }
        out.push(PFeature {
            cls: f.cls.clone(),
            prim: f.prim,
            parts: vec![part.clone()],
            attrs: a,
            row,
        });
    }
    Ok(lost)
}

fn record_cls(rec: &Record) -> &str {
    match rec {
        Record::Feature(f) => &f.cls,
        Record::Drop { cls, .. } => cls,
    }
}

/// One S-57 cell (s57read.read_cell).
fn s57_cell(cell: &Cell, rep: &mut Report) -> Result<PCell, PrepareError> {
    let t = tables::get();
    let mut out = PCell {
        name: cell.name.clone(),
        features: Vec::new(),
        derived: Vec::new(),
    };
    let mut noslot = NoSlot::default();
    let (mut reporting, mut route, mut sea, mut road, mut distance) = (0, 0, 0, 0, 0);
    let mut texts = Texts::default();
    let mut magnetic = crate::magnetic::Intake::default();
    for (i, rec) in &cell.records {
        let cls = record_cls(rec);
        let row = rep.row(*i, cls, &cell.name);
        if cls == "NEWOBJ" {
            rep.skip(
                row,
                "newobj-placeholder",
                "S-64 NEWOBJ wrapper, skipped by rule",
            );
            continue;
        }
        let Some(class) = t.classes.get(cls) else {
            let layer = cell
                .layer_names
                .iter()
                .find(|(c, _)| c == cls)
                .map_or(cls, |(_, l)| l.as_str());
            let detail = format!(
                "layer {} has no class byte in the chart format",
                str_repr(layer)
            );
            rep.drop(row, "unknown-class", &detail);
            continue;
        };
        if COLLECTION_CLASSES.contains(&cls) {
            let fields = match rec {
                Record::Feature(f) => &f.attrs,
                Record::Drop { attrs, .. } => attrs,
            };
            let det = fields
                .iter()
                .map(|(k, v)| {
                    let v = match v {
                        Value::Str(_) | Value::Int(_) | Value::Float(_) | Value::Bool(_) => {
                            v.clone()
                        }
                        other => Value::Str(py_str(other)),
                    };
                    (k.clone(), v)
                })
                .collect();
            rep.rows[row].attrs_not_written_detail = det;
            rep.skip(
                row,
                "collection-object",
                "relation between features, no geometry",
            );
            continue;
        }
        rep.rows[row].mapped = class.maps_to.clone();
        let f = match rec {
            Record::Drop { reason, detail, .. } => {
                rep.drop(row, reason, detail);
                continue;
            }
            Record::Feature(f) => f,
        };
        let (mut attrs, mut nw, mut det) = s57_attrs(class.byte, &f.attrs)?;
        let bad_depth = danger_depth(cls, &mut attrs, &mut nw, &mut det);
        inland_side(&mut attrs, &mut nw, &mut det);
        noslot.add(&nw);
        let inform = t.acronyms(class.byte).iter().any(|a| a == "INFORM");
        crate::labels::keep_in_text(&mut attrs, &det, inform);
        readable_texts(&mut attrs, &det, &mut texts);
        note_vital(&mut rep.rows[row], f, &attrs);
        if let Some(v) = bad_depth {
            warn_danger(rep, row, &cell.file, &v);
        }
        let taken = magnetic.take(f, &mut attrs, &mut nw, &mut det);
        let f = match &taken {
            Taken::Keep => f,
            Taken::As(g) => g,
            Taken::Nothing => {
                for (k, v) in attrs {
                    set(&mut det, &k, v);
                }
                rep.rows[row].attrs_not_written_detail = det;
                rep.drop(row, "no-variation-value", "no usable VALMAG");
                continue;
            }
        };
        match sea_area_name(f, &mut attrs, &mut nw, &mut det) {
            SeaArea::Keep => {}
            SeaArea::Name => sea += 1,
            SeaArea::Nothing => {
                skip_sea_area(rep, row, det);
                continue;
            }
        }
        reporting += usize::from(reporting_point_attrs(f, &mut attrs));
        distance += usize::from(distance_mark_attrs(f, &mut attrs));
        let feats = &mut out.features;
        let mut lost = Lost::default();
        if emit_route_point(f, &attrs, &cell.name, row, &mut nw, &mut det, feats) {
            route += 1;
        } else if emit_road(f, &attrs, row, feats) {
            road += 1;
        } else {
            lost = emit(f, &attrs, row, false, feats)?;
            emit_distance(f, &attrs, row, feats);
        }
        rep.written(row, nw, det);
        lost.report(rep, row, &cell.file);
    }
    crate::aids::join_aids(&mut out.features, &cell.name);
    for (acr, n) in noslot.most_common() {
        rep.warn(
            "attr-no-nav-slot-preserved",
            format!(
                "{acr} on {n} input feature(s) of {} {NOSLOT_TAIL}",
                cell.file
            ),
        );
    }
    warn_reporting(rep, reporting, &format!(" of {}", cell.file));
    warn_route(rep, route, &format!(" of {}", cell.file));
    warn_sea(rep, sea, &format!(" of {}", cell.file));
    warn_road(rep, road, &format!(" of {}", cell.file));
    warn_distance(rep, distance, &format!(" of {}", cell.file));
    magnetic.warn(rep, &format!(" of {}", cell.file));
    texts.warn(rep, &format!(" of {}", cell.file));
    Ok(out)
}

/// One GeoJSON file (nv2write.geojson_to_features).
fn geojson_cell(cell: &Cell, rep: &mut Report) -> Result<PCell, PrepareError> {
    let t = tables::get();
    let mut out = PCell {
        name: cell.name.clone(),
        features: Vec::new(),
        derived: Vec::new(),
    };
    let mut noslot = NoSlot::default();
    let (mut reporting, mut route, mut sea, mut road, mut distance) = (0, 0, 0, 0, 0);
    let mut texts = Texts::default();
    let mut magnetic = crate::magnetic::Intake::default();
    for (i, rec) in &cell.records {
        let cls = record_cls(rec);
        let row = rep.row(*i, if cls.is_empty() { "?" } else { cls }, &cell.name);
        if cls == "NEWOBJ" {
            rep.skip(
                row,
                "newobj-placeholder",
                "S-64 NEWOBJ wrapper, skipped by rule",
            );
            continue;
        }
        if let Record::Drop {
            reason,
            detail,
            early: true,
            ..
        } = rec
        {
            rep.drop(row, reason, detail);
            continue;
        }
        let Some(class) = t.classes.get(cls) else {
            rep.drop(row, "unknown-class", "no class byte in the chart format");
            continue;
        };
        rep.rows[row].mapped = class.maps_to.clone();
        let f = match rec {
            Record::Drop { reason, detail, .. } => {
                rep.drop(row, reason, detail);
                continue;
            }
            Record::Feature(f) => f,
        };
        let (mut attrs, mut nw, mut det) = geojson_attrs(class.byte, cls, &f.attrs)?;
        let bad_depth = danger_depth(cls, &mut attrs, &mut nw, &mut det);
        inland_side(&mut attrs, &mut nw, &mut det);
        noslot.add(&nw);
        let inform = t.acronyms(class.byte).iter().any(|a| a == "INFORM");
        crate::labels::keep_in_text(&mut attrs, &det, inform);
        readable_texts(&mut attrs, &det, &mut texts);
        note_vital(&mut rep.rows[row], f, &attrs);
        if let Some(v) = bad_depth {
            warn_danger(rep, row, &cell.file, &v);
        }
        let taken = magnetic.take(f, &mut attrs, &mut nw, &mut det);
        let f = match &taken {
            Taken::Keep => f,
            Taken::As(g) => g,
            Taken::Nothing => {
                for (k, v) in attrs {
                    set(&mut det, &k, v);
                }
                rep.rows[row].attrs_not_written_detail = det;
                rep.drop(row, "no-variation-value", "no usable VALMAG");
                continue;
            }
        };
        match sea_area_name(f, &mut attrs, &mut nw, &mut det) {
            SeaArea::Keep => {}
            SeaArea::Name => sea += 1,
            SeaArea::Nothing => {
                skip_sea_area(rep, row, det);
                continue;
            }
        }
        reporting += usize::from(reporting_point_attrs(f, &mut attrs));
        distance += usize::from(distance_mark_attrs(f, &mut attrs));
        let feats = &mut out.features;
        let mut lost = Lost::default();
        if emit_route_point(f, &attrs, &cell.name, row, &mut nw, &mut det, feats) {
            route += 1;
        } else if emit_road(f, &attrs, row, feats) {
            road += 1;
        } else {
            lost = emit(f, &attrs, row, true, feats)?;
            emit_distance(f, &attrs, row, feats);
        }
        rep.written(row, nw, det);
        lost.report(rep, row, &cell.file);
    }
    crate::aids::join_aids(&mut out.features, &cell.name);
    for (acr, n) in noslot.most_common() {
        rep.warn(
            "attr-no-nav-slot-preserved",
            format!("{acr} on {n} input feature(s) {NOSLOT_TAIL}"),
        );
    }
    warn_reporting(rep, reporting, "");
    warn_route(rep, route, "");
    warn_sea(rep, sea, "");
    warn_road(rep, road, "");
    warn_distance(rep, distance, "");
    magnetic.warn(rep, "");
    texts.warn(rep, "");
    Ok(out)
}

/// The read stage of the whole input.  `input_path` is the input as given.
pub fn read_stage(input: &Input, input_path: &str) -> Result<(Vec<PCell>, Report), PrepareError> {
    let mut rep = Report {
        source: input_path.to_string(),
        chart_data: input
            .cells
            .iter()
            .map(|c| (c.name.clone(), c.age.clone()))
            .collect(),
        ..Report::default()
    };
    let (first, rest) = input.notes.split_at(input.notes_first);
    for (kind, text) in first {
        rep.warn(kind, text.clone());
    }
    for r in &input.renamed {
        rep.warn("input-renamed", r.clone());
    }
    for (kind, text) in rest {
        rep.warn(kind, text.clone());
    }
    let mut cells = Vec::new();
    for c in &input.cells {
        cells.push(match c.source {
            Source::S57 => s57_cell(c, &mut rep)?,
            Source::GeoJson => geojson_cell(c, &mut rep)?,
        });
    }
    Ok((cells, rep))
}
