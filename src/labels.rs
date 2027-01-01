// SPDX-License-Identifier: AGPL-3.0-or-later
//! The texts beside the objects of a chart.
//!
//! A plotter draws no text from an attribute: the clearance of a bridge, the depth of a wreck or
//! the name of a buoy is on the chart only when the cell holds a label record for it.
//! [`object_labels`] makes these texts from the attributes of the input, [`place`] finds the place
//! of each one in a block: a plotter draws every label where the record says, also over another
//! one, so a text without room at a view level is not drawn there (the object keeps the value).
//!
//! Which texts: those the IHO S-101 portrayal catalogue draws (clearances, dredged depth, nature of
//! the seabed, names and light descriptions) and the depths of dangers: "H=18MT", "7.9MT".
//! Clearances and depths are cut to 0.1 m, never rounded up.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::aids;
use crate::encode::inside_anchor;
use crate::feature::{Prim, Value};
use crate::layout::{bbox, LFeature, Part, P};
use crate::magnetic;
use crate::prepare::NAME_ONLY;
use crate::report::set;

/// Attributes of a label feature: its kind, the length of its text and, in a block, align, dx and
/// dy of every view level, the finest first.
pub(crate) const LABEL: &str = "__label";
const CHARS: &str = "__chars";
/// The value in 0.1 m: the lowest clearance and the shallowest depth are placed first.
const VALUE: &str = "__value";
pub(crate) const PLACE: &str = "__place";
/// A second line under the first, and its string id.
pub(crate) const SECOND: &str = "__second";
pub(crate) const ID2: &str = "__strid2";

type Spot = (i64, i64, i64);

/// (rank, coarsest view level, coarsest finest level of a block) of a kind of text.  Where only
/// small-scale charts exist, the finest level of their block is what a plotter shows however far
/// one zooms in: the third number says up to which block a text is drawn at that level all the
/// same.
fn kind_of(kind: &str) -> (usize, i64, i64) {
    match kind {
        "clearance" => (0, 4, 11),
        "anomaly" | "zone" => (1, 6, 11),
        "depth" => (2, 3, 11),
        "dredged" => (3, 3, 7),
        "aid" => (4, 4, 7),
        "mark" => (5, 3, 7),
        "berth" => (6, 1, 0),
        "bottom" => (7, 3, 0),
        "variation" => (9, 5, 7),
        _ => (8, 2, 0), // light
    }
}

/// The coarsest view level of a kind of text in a block of finest level `zmax`.
fn coarsest(kind: &str, zmax: i64) -> i64 {
    let (_, last, block) = kind_of(kind);
    if zmax <= block {
        last.max(zmax)
    } else {
        last
    }
}

/// The places to try: align 6 = the text starts at the point, 7 = centred, 8 = ends there; dy up,
/// in pixels.
fn spots_of(kind: &str) -> &'static [Spot] {
    match kind {
        "clearance" => &[
            (7, 0, 6),
            (7, 0, -17),
            (6, 10, -5),
            (8, -10, -5),
            (7, 0, 18),
            (7, 0, -29),
            (6, 24, 8),
            (8, -24, 8),
            (6, 24, -18),
            (8, -24, -18),
            (7, 0, 32),
            (7, 0, -43),
        ],
        "depth" => &[
            (6, 0, 12),
            (6, 8, -4),
            (6, 0, -18),
            (8, 0, 12),
            (8, -8, -4),
            (8, 0, -18),
        ],
        "dredged" | "bottom" => &[(7, 0, -5)],
        "anomaly" => &[(6, 12, 1), (8, -12, 1), (7, 0, 24), (7, 0, -20)],
        "zone" => &[(7, 0, 1), (7, 0, 24), (7, 0, -22), (7, 0, 48), (7, 0, -46)],
        // the value counts for miles around, so its text may stand far from its point
        "variation" => &[
            (7, 0, 1),
            (7, 0, 24),
            (7, 0, -22),
            (6, 12, 1),
            (8, -12, 1),
            (7, 0, 48),
            (7, 0, -46),
            (7, 70, 24),
            (7, -70, 24),
            (7, 70, -22),
            (7, -70, -22),
            (7, 110, 1),
            (7, -110, 1),
            (7, 0, 72),
            (7, 0, -70),
            (7, 110, 48),
            (7, -110, 48),
            (7, 110, -46),
            (7, -110, -46),
            (7, 0, 96),
            (7, 0, -94),
        ],
        "aid" | "mark" | "berth" => &[
            (6, 0, -18),
            (6, 12, 5),
            (6, 0, 24),
            (8, -12, 5),
            (8, 0, -18),
            (8, 0, 24),
        ],
        _ => &[
            (6, 0, -29),
            (6, 12, -6),
            (6, 0, -18),
            (8, -12, -6),
            (8, 0, -29),
            (6, 12, 5),
            (8, -12, 5),
        ],
    }
}

/// Pixels between the two lines of a text.
const ROW: i64 = 12;
/// The character cell of the small chart font.
const CHAR_W: i64 = 6;
const CHAR_H: i64 = 11;
/// The same text twice within this distance (pixels) is written once.
const SAME: i64 = 40;
/// The same for a clearance at the finest level of its block.
const SAME_BRIDGE: i64 = 12;
/// One variation, whatever its value, says enough for its surroundings.
const SAME_VARIATION: i64 = 300;
/// Kinds of text drawn over other texts rather than not at all.
const NEVER_LOST: &[&str] = &["clearance", "anomaly", "zone"];
/// Cell of the index of taken places (pixels).
const CELL: i64 = 64;
/// World units per pixel at the coarse end of view level 15.
const LEVEL_15: f64 = 42327.265625;
const SAMPLES: usize = 64;

const MARKS: &[&str] = &["LNDMRK", "OFSPLF", "PILBOP", "RDOCAL", "SILTNK"];

/// NATSUR, by the S-101 portrayal catalogue (SeabedArea).
fn seabed(code: i128) -> Option<&'static str> {
    Some(match code {
        1 => "M",
        2 => "Cy",
        3 => "Si",
        4 => "S",
        5 => "St",
        6 => "G",
        7 => "P",
        8 => "Cb",
        9 | 11 | 18 => "R",
        14 => "Co",
        17 => "Sh",
        _ => return None,
    })
}

/// Attributes that must never be written better than they are.
pub(crate) fn is_cut(acr: &str) -> bool {
    matches!(
        acr,
        "BURDEP"
            | "DRVAL1"
            | "DRVAL2"
            | "HORCLR"
            | "VALDCO"
            | "VALSOU"
            | "VERCCL"
            | "VERCLR"
            | "VERCOP"
            | "VERCSA"
    )
}

/// `v * scale` cut toward the safe side: a clearance of 5.98 m is 5.9 m, a rock at -0.15 m dries
/// 0.2 m.  A hundredth of a unit is taken for the noise of binary fractions.
pub(crate) fn cut(v: f64, scale: f64) -> f64 {
    (v * scale + 0.01).floor()
}

/// 5.98 -> "5.9", 18.0 -> "18", -0.1 -> "-0.1".
fn metres(v: f64) -> String {
    let n = cut(v, 10.0) as i64;
    let (whole, tenth) = (n.abs() / 10, n.abs() % 10);
    let sign = if n < 0 { "-" } else { "" };
    match tenth {
        0 => format!("{sign}{whole}"),
        t => format!("{sign}{whole}.{t}"),
    }
}

fn get<'a>(attrs: &'a [(String, Value)], key: &str) -> Option<&'a Value> {
    attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn num(attrs: &[(String, Value)], key: &str) -> Option<f64> {
    match get(attrs, key)? {
        Value::Int(i) => Some(*i as f64),
        Value::Float(f) => Some(*f),
        _ => None,
    }
}

fn text<'a>(attrs: &'a [(String, Value)], key: &str) -> Option<&'a str> {
    match get(attrs, key)? {
        Value::Str(s) => Some(s),
        _ => None,
    }
}

/// Clearances and periods the class has no slot for (a dock with VERCLR, a light with PERSTA) go
/// into the information text of the object, which a plotter shows.
pub(crate) fn keep_in_text(
    attrs: &mut Vec<(String, Value)>,
    detail: &[(String, Value)],
    has_inform: bool,
) {
    if !has_inform {
        return;
    }
    let mut notes = Vec::new();
    for (key, name) in [
        ("VERCLR", "Vertical clearance"),
        ("VERCCL", "Vertical clearance closed"),
        ("VERCOP", "Vertical clearance open"),
        ("VERCSA", "Safe vertical clearance"),
        ("HORCLR", "Horizontal clearance"),
    ] {
        if let Some(v) = num(detail, key).filter(|v| *v > 0.0) {
            notes.push(format!("{name} {} m", metres(v)));
        }
    }
    let day = |key| text(detail, key).map(str::trim).filter(|s| !s.is_empty());
    if let (Some(a), Some(b)) = (day("PERSTA"), day("PEREND")) {
        notes.push(format!("Period {a} to {b}"));
    }
    if !notes.is_empty() {
        if let Some(old) = text(attrs, "INFORM").filter(|s| !s.is_empty()) {
            notes.insert(0, old.to_string());
        }
        set(attrs, "INFORM", Value::Str(notes.join("; ")));
    }
}

// ---------------------------------------------------------------------------------------------
// the texts

/// (text, lowest height in 0.1 m): "H=18MT"; a bridge that opens "CLOSED=3.9MT OPEN=20MT"; a cable its smaller (safe) clearance.
fn clearance_text(cls: &str, a: &[(String, Value)]) -> (String, i64) {
    let mut fixed = num(a, "VERCLR");
    if cls == "CBLOHD" {
        fixed = match (fixed, num(a, "VERCSA")) {
            (Some(x), Some(y)) => Some(x.min(y)),
            (x, y) => x.or(y),
        };
    }
    let (closed, opened) = match cls {
        "BRIDGE" => (num(a, "VERCCL"), num(a, "VERCOP")),
        _ => (None, None),
    };
    let rows = [
        ("H", fixed.filter(|_| fixed != closed)),
        ("CLOSED", closed),
        ("OPEN", opened),
    ];
    let words: Vec<String> = rows
        .iter()
        .filter_map(|(k, v)| v.map(|v| format!("{k}={}MT", metres(v))))
        .collect();
    let values = [fixed, closed, opened];
    let low = values.iter().flatten().map(|v| cut(*v, 10.0) as i64).min();
    (words.join(" "), low.unwrap_or(0))
}

/// The name of the input behind the two-line name of `aids::join_aids`.
fn own_name(a: &[(String, Value)]) -> String {
    let Some(mut name) = text(a, "OBJNAM") else {
        return String::new();
    };
    if matches!(get(a, aids::JOINED), Some(Value::Int(1))) {
        name = name.split_once('\n').map_or("", |(_, own)| own);
    }
    let name = crate::text::words(name);
    // a bare number could be taken for a depth
    if (1..=2).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_digit()) {
        format!("\"{name}\"")
    } else {
        name
    }
}

/// The texts of one feature: kind, text, value in 0.1 m.
fn texts(f: &LFeature) -> Vec<(&'static str, (String, i64))> {
    let a = &f.attrs;
    if let Some(line) = text(a, magnetic::LINE1) {
        let kind = match f.prim {
            _ if f.cls == "MAGVAR" => "variation",
            Prim::Area => "zone",
            _ => "anomaly",
        };
        // the newest variation first
        let year = num(a, magnetic::YEAR).unwrap_or(0.0) as i64;
        return vec![(kind, (line.to_string(), -year))];
    }
    let depth = |key| {
        num(a, key).map_or((String::new(), 0), |v| {
            (metres(v) + "MT", cut(v, 10.0) as i64)
        })
    };
    let point = f.prim == Prim::Point;
    let cls = f.cls.as_str();
    let mut out = match cls {
        "BRIDGE" | "CBLOHD" | "CONVYR" | "GATCON" | "PIPOHD" => {
            vec![("clearance", clearance_text(cls, a))]
        }
        "OBSTRN" | "UWTROC" | "WRECKS" => vec![("depth", depth("VALSOU"))],
        "DRGARE" if f.prim == Prim::Area => vec![("dredged", depth("DRVAL1"))],
        "SBDARE" if f.prim != Prim::Line => {
            let kinds: Vec<&str> = match get(a, "NATSUR") {
                Some(Value::List(l)) => l
                    .iter()
                    .filter_map(|v| match v {
                        Value::Int(i) => seabed(*i),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            vec![("bottom", (kinds.join(" "), 0))]
        }
        "WEDKLP" if point => vec![("bottom", ("Wd".to_string(), 0))],
        _ if point && (cls == "LIGHTS" || aids::STRUCTURES.contains(&cls)) => {
            // the first record of an aid speaks for all
            if matches!(get(a, aids::PLACE), None | Some(Value::Int(0))) {
                let light = text(a, "abrchr").unwrap_or("").to_string();
                vec![("aid", (own_name(a), 0)), ("light", (light, 0))]
            } else {
                Vec::new()
            }
        }
        "BERTHS" if point => vec![("berth", (own_name(a), 0))],
        _ if point && MARKS.contains(&cls) => vec![("mark", (own_name(a), 0))],
        _ => Vec::new(),
    };
    out.retain(|(_, (t, _))| !t.is_empty());
    out
}

/// Even-odd rule over all rings.
fn inside(parts: &[Part], x: f64, y: f64) -> bool {
    let mut hit = false;
    for r in parts {
        for w in r.windows(2) {
            let ((x0, y0), (x1, y1)) = (w[0], w[1]);
            if ((y0 <= y && y < y1) || (y1 <= y && y < y0))
                && x < x0 + (y - y0) * (x1 - x0) / (y1 - y0)
            {
                hit = !hit;
            }
        }
    }
    hit
}

/// Points evenly along the longest of the lines or rings.
fn samples(parts: &[Part]) -> Vec<P> {
    let mut best: (f64, &[P], Vec<f64>) = (-1.0, &[], Vec::new());
    for p in parts {
        let mut sums = vec![0.0];
        let mut sum = 0.0;
        for w in p.windows(2) {
            let (dx, dy) = (w[1].0 - w[0].0, w[1].1 - w[0].1);
            sum += (dx * dx + dy * dy).sqrt();
            sums.push(sum);
        }
        if sum > best.0 {
            best = (sum, p, sums);
        }
    }
    let (length, part, sums) = best;
    let mut k = 1;
    (0..=SAMPLES)
        .map(|i| {
            let s = length * i as f64 / SAMPLES as f64;
            while k < part.len() - 1 && sums[k] < s {
                k += 1;
            }
            let ((ax, ay), (bx, by)) = (part[k - 1], part[k]);
            let d = sums[k] - sums[k - 1];
            let t = if d > 0.0 { (s - sums[k - 1]) / d } else { 0.0 };
            (ax + t * (bx - ax), ay + t * (by - ay))
        })
        .collect()
}

/// The point halfway along the longest of the lines.
pub(crate) fn middle_of(parts: &[Vec<crate::feature::Pt>]) -> P {
    let float = |r: &Vec<(i64, i64)>| r.iter().map(|p| (p.0 as f64, p.1 as f64)).collect();
    let parts: Vec<Part> = parts.iter().map(|r| Arc::new(float(r))).collect();
    samples(&parts)[SAMPLES / 2]
}

/// The label of an object at a point.
fn label_at(f: &LFeature, kind: &str, text: String, value: i64, at: P) -> LFeature {
    let at = (at.0.round_ties_even(), at.1.round_ties_even());
    let mut chars = text.chars().count();
    let mut attrs: Vec<(String, Value)> = vec![
        ("OBJNAM".into(), Value::Str(text)),
        (NAME_ONLY.into(), Value::Bool(true)),
        (LABEL.into(), Value::Str(kind.into())),
    ];
    let magnetic = get(&f.attrs, magnetic::LINE1).is_some();
    if let Some(Value::Str(s)) = get(&f.attrs, magnetic::LINE2).filter(|_| magnetic) {
        if !s.is_empty() {
            chars = chars.max(s.chars().count());
            attrs.push((SECOND.into(), Value::Str(s.clone())));
        }
    }
    attrs.push((CHARS.into(), Value::Int(chars as i128)));
    attrs.push((VALUE.into(), Value::Int(value as i128)));
    LFeature {
        // MAGVAR and CTNARE have no name, so their text goes as that of a sea area
        cls: if magnetic {
            "SEAARE".into()
        } else {
            f.cls.clone()
        },
        prim: Prim::Point,
        parts: vec![Arc::new(vec![at])],
        attrs,
        row: None,
    }
}

/// A point inside an area.
fn inner(f: &LFeature) -> P {
    let b = bbox(&f.parts);
    let c = (((b.0 + b.2) / 2.0).floor(), ((b.1 + b.3) / 2.0).floor());
    inside_anchor(&f.parts, b, c.0, c.1)
}

type BBox = (f64, f64, f64, f64);

/// The middle of the longest stretch over charted water: that is where the clearance counts.
fn over_water(line: &[P], water: &[(BBox, &[Part])]) -> Option<P> {
    let b = bbox(&[Arc::new(line.to_vec())]);
    let near: Vec<&[Part]> = water
        .iter()
        .filter(|(w, _)| w.0 <= b.2 && b.0 <= w.2 && w.1 <= b.3 && b.1 <= w.3)
        .map(|(_, p)| *p)
        .collect();
    let mut run: Option<(usize, usize)> = None;
    let mut best: Option<(usize, usize)> = None;
    for (i, &(x, y)) in line.iter().enumerate() {
        run = near
            .iter()
            .any(|w| inside(w, x, y))
            .then(|| (run.map_or(i, |r| r.0), i));
        if let Some(r) = run {
            if best.is_none_or(|b| r.1 - r.0 > b.1 - b.0) {
                best = Some(r);
            }
        }
    }
    best.map(|(a, b)| line[(a + b) / 2])
}

/// The label features of the objects of one cell; each a point of the class of its object.
pub(crate) fn object_labels(feats: &[LFeature]) -> Vec<LFeature> {
    let water: Vec<(BBox, &[Part])> = feats
        .iter()
        .filter(|f| matches!(f.cls.as_str(), "DEPARE" | "DRGARE"))
        .filter(|f| f.prim == Prim::Area && !f.parts.is_empty())
        .map(|f| (bbox(&f.parts), f.parts.as_slice()))
        .collect();
    let mut out = Vec::new();
    let mut variations = 0;
    // the largest piece, if no piece of a variation meets the grid
    let mut spare: Option<(f64, &LFeature, String, i64)> = None;
    for f in feats {
        let magnetic = get(&f.attrs, magnetic::LINE1).is_some();
        if f.parts.is_empty() || (f.name_only() && !magnetic) {
            continue;
        }
        for (kind, (text, value)) in texts(f) {
            if kind == "variation" && f.prim == Prim::Area {
                for at in magnetic::grid_points(&f.parts) {
                    out.push(label_at(f, kind, text.clone(), value, at));
                    variations += 1;
                }
                let b = bbox(&f.parts);
                let size = (b.2 - b.0) * (b.3 - b.1);
                if spare.as_ref().is_none_or(|s| size > s.0) {
                    spare = Some((size, f, text, value));
                }
                continue;
            }
            variations += usize::from(kind == "variation");
            let line = || samples(&f.parts);
            let over = match (f.prim, kind) {
                (Prim::Line | Prim::Area, "clearance") => over_water(&line(), &water),
                _ => None,
            };
            let at = match (over, f.prim) {
                (Some(p), _) => p,
                (_, Prim::Point) => f.parts[0][0],
                (_, Prim::Line) => line()[SAMPLES / 2],
                (_, Prim::Area) => inner(f),
            };
            out.push(label_at(f, kind, text, value, at));
        }
    }
    if let Some((_, f, text, value)) = spare.filter(|_| variations == 0) {
        out.push(label_at(f, "variation", text, value, inner(f)));
    }
    out
}

// ---------------------------------------------------------------------------------------------
// the places

type Rect = (i64, i64, i64, i64);
type Pixel = (i64, i64);
/// A name that stands centred on its point: the point, its characters, its coarsest level.
pub(crate) type Name = (P, usize, i64);

/// The taken boxes of one view level.
#[derive(Default)]
struct Space(HashMap<Pixel, Vec<(Rect, Option<Pixel>)>>);

impl Space {
    fn keys(b: Rect) -> impl Iterator<Item = Pixel> {
        let c = |v: i64| v.div_euclid(CELL);
        (c(b.0)..=c(b.2)).flat_map(move |i| (c(b.1)..=c(b.3)).map(move |j| (i, j)))
    }

    fn add(&mut self, b: Rect, anchor: Option<Pixel>) {
        for k in Self::keys(b) {
            self.0.entry(k).or_default().push((b, anchor));
        }
    }

    /// No box meets `b`, those of the object of the text itself (the same anchor) not counted.
    fn free(&self, b: Rect, anchor: Pixel) -> bool {
        let meets = |o: &Rect| o.0 <= b.2 && b.0 <= o.2 && o.1 <= b.3 && b.1 <= o.3;
        !Self::keys(b)
            .filter_map(|k| self.0.get(&k))
            .flatten()
            .any(|(o, a)| meets(o) && *a != Some(anchor))
    }
}

/// The pixels (y down) of a text of `n` characters in `rows` lines at a spot beside a point.
fn text_box((x, y): Pixel, n: i64, rows: i64, (align, dx, dy): Spot) -> Rect {
    let w = n * CHAR_W;
    let x0 = x + dx
        - match align {
            6 => 0,
            7 => w / 2,
            _ => w,
        };
    (
        x0,
        y - dy - CHAR_H + 1,
        x0 + w - 1,
        y - dy + (rows - 1) * ROW,
    )
}

/// The pixels a symbol takes round its point: left, up, right, down.
fn symbol(cls: &str) -> Rect {
    if cls == "SOUNDG" {
        (7, 6, 7, 6)
    } else if aids::STRUCTURES.contains(&cls) || aids::PARTS.contains(&cls) || MARKS.contains(&cls)
    {
        (5, 16, 5, 3)
    } else {
        (4, 4, 4, 4)
    }
}

/// A label on its way to its places.
struct Row<'a> {
    f: &'a LFeature,
    kind: &'a str,
    chars: i64,
    id: i128,
    id2: Option<i128>,
    value: i128,
    spots: Vec<Spot>,
}

/// The labels of a block with the attribute [`PLACE`], in the order they are written; `lost`
/// counts per kind those without a place.  `objects`: the point features of the block.  A label is
/// drawn from the finest level of the block up to the last one with room.
pub(crate) fn place(
    labels: &[&LFeature],
    objects: &[&LFeature],
    names: &[Name],
    (zmax, zmin): (i64, i64),
    lost: &mut BTreeMap<String, usize>,
) -> Vec<LFeature> {
    let int = |f: &LFeature, key: &str| match get(&f.attrs, key) {
        Some(Value::Int(i)) => *i,
        _ => 0,
    };
    let mut rows: Vec<Row> = labels
        .iter()
        .map(|f| Row {
            f,
            kind: text(&f.attrs, LABEL).unwrap_or(""),
            chars: int(f, CHARS) as i64,
            id: int(f, "__strid"),
            id2: get(&f.attrs, ID2).map(|_| int(f, ID2)),
            value: int(f, VALUE),
            spots: Vec::new(),
        })
        .filter(|r| coarsest(r.kind, zmax) >= zmax)
        .collect();
    rows.sort_by(|a, b| {
        let ((ax, ay), (bx, by)) = (a.f.parts[0][0], b.f.parts[0][0]);
        kind_of(a.kind)
            .0
            .cmp(&kind_of(b.kind).0)
            .then(a.value.cmp(&b.value))
            .then(ay.total_cmp(&by))
            .then(ax.total_cmp(&bx))
            .then(a.id.cmp(&b.id))
    });
    let mut alive: Vec<usize> = (0..rows.len()).collect();
    for level in zmax..=zmin {
        alive.retain(|&i| coarsest(rows[i].kind, zmax) >= level);
        if alive.is_empty() {
            break;
        }
        let scale = LEVEL_15 / 2f64.powi((15 - level) as i32);
        let px = |p: P| {
            (
                (p.0 / scale).floor() as i64,
                -((p.1 / scale).floor() as i64),
            )
        };
        let mut space = Space::default();
        let mut same: HashMap<i128, Vec<Pixel>> = HashMap::new();
        for f in objects {
            if matches!(get(&f.attrs, crate::bands::LEVEL), Some(Value::Int(l)) if *l != level as i128)
            {
                continue;
            }
            let (x, y) = px(f.parts[0][0]);
            let (left, up, right, down) = symbol(&f.cls);
            space.add((x - left, y - up, x + right, y + down), Some((x, y)));
        }
        for (p, n, last) in names {
            if level <= *last {
                space.add(text_box(px(*p), *n as i64, 1, (7, 0, 0)), None);
            }
        }
        alive.retain(|&i| {
            let r = &mut rows[i];
            let at = px(r.f.parts[0][0]);
            let d = if r.kind == "clearance" && level == zmax {
                SAME_BRIDGE
            } else if r.kind == "variation" {
                SAME_VARIATION
            } else {
                SAME
            };
            let near = |q: &Pixel| (at.0 - q.0).abs() < d && (at.1 - q.1).abs() < d;
            let rows = if r.id2.is_some() { 2 } else { 1 };
            let id = match r.kind {
                "anomaly" | "zone" => r.id2.unwrap_or(r.id), // another value is another text
                _ => r.id,
            };
            if r.kind != "depth" && same.get(&id).is_some_and(|s| s.iter().any(near)) {
                return false; // said already
            }
            // stay where the finer level has it
            let mut spot = r
                .spots
                .last()
                .into_iter()
                .chain(spots_of(r.kind))
                .copied()
                .find(|s| space.free(text_box(at, r.chars, rows, *s), at));
            if spot.is_none() && NEVER_LOST.contains(&r.kind) && level <= kind_of(r.kind).1 {
                spot = r.spots.last().or(spots_of(r.kind).first()).copied();
            }
            if spot.is_none() && level == zmax {
                *lost.entry(r.kind.to_string()).or_insert(0) += 1;
            }
            let Some(s) = spot else { return false };
            space.add(text_box(at, r.chars, rows, s), None);
            same.entry(id).or_default().push(at);
            r.spots.push(s);
            true
        });
    }
    rows.iter()
        .filter(|r| !r.spots.is_empty())
        .flat_map(|r| {
            let line = |down: i64| {
                let mut f = r.f.clone();
                let ints = r.spots.iter().flat_map(|s| [s.0, s.1, s.2 - down]);
                let ints = ints.map(|v| Value::Int(v as i128)).collect();
                set(&mut f.attrs, PLACE, Value::List(ints));
                f
            };
            let second = r.id2.map(|id| {
                let mut f = line(ROW);
                set(&mut f.attrs, "__strid", Value::Int(id));
                f
            });
            std::iter::once(line(0)).chain(second)
        })
        .collect()
}

/// The number of view levels of a placed label and its display slots: the coarsest level first,
/// 0xff = as the one before.
pub(crate) fn slots(f: &LFeature) -> Option<(usize, Vec<u8>)> {
    let Some(Value::List(place)) = get(&f.attrs, PLACE) else {
        return None;
    };
    let ints: Vec<i64> = place
        .iter()
        .map(|v| match v {
            Value::Int(i) => *i as i64,
            _ => 0,
        })
        .collect();
    let mut out = Vec::new();
    let mut last: Option<&[i64]> = None;
    for s in ints.chunks_exact(3).rev() {
        if last == Some(s) {
            out.push(0xff);
        } else {
            out.extend([s[0] as u8, 0, 0, s[1] as i8 as u8, s[2] as i8 as u8]);
        }
        last = Some(s);
    }
    Some((ints.len() / 3, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attrs(rows: &[(&str, f64)]) -> Vec<(String, Value)> {
        rows.iter()
            .map(|(k, v)| (k.to_string(), Value::Float(*v)))
            .collect()
    }

    #[test]
    fn cut_toward_the_safe_side() {
        for (v, scale, want) in [
            (5.98, 10.0, 59.0),
            (0.57, 100.0, 57.0),
            (18.0, 10.0, 180.0),
            (-0.1, 10.0, -1.0),
            (-0.15, 10.0, -2.0),
            (2.2999999523, 10.0, 23.0),
        ] {
            assert_eq!(cut(v, scale), want, "{v}");
        }
        assert_eq!(metres(5.98), "5.9");
        assert_eq!(metres(-0.1), "-0.1");
    }

    #[test]
    fn clearances() {
        let t = |cls, rows: &[(&str, f64)]| clearance_text(cls, &attrs(rows)).0;
        assert_eq!(t("BRIDGE", &[("VERCLR", 18.0)]), "H=18MT");
        assert_eq!(
            t("BRIDGE", &[("VERCCL", 3.98), ("VERCOP", 20.0)]),
            "CLOSED=3.9MT OPEN=20MT"
        );
        assert_eq!(
            t("CBLOHD", &[("VERCLR", 30.0), ("VERCSA", 25.5)]),
            "H=25.5MT"
        );
        assert_eq!(t("BRIDGE", &[]), "");
    }

    fn label(kind: &str, id: i128, x: f64) -> LFeature {
        LFeature {
            cls: "BRIDGE".into(),
            prim: Prim::Point,
            parts: vec![Arc::new(vec![(x, 0.0)])],
            attrs: vec![
                (LABEL.into(), Value::Str(kind.into())),
                (CHARS.into(), Value::Int(6)),
                ("__strid".into(), Value::Int(id)),
            ],
            row: None,
        }
    }

    #[test]
    fn texts_keep_clear_of_each_other() {
        // 20 depths on 60 m: no two of them may meet, and a clearance is never left out
        let mut fs: Vec<LFeature> = (0..20).map(|i| label("depth", i, 3.0 * i as f64)).collect();
        fs.push(label("clearance", 99, 30.0));
        let refs: Vec<&LFeature> = fs.iter().collect();
        let mut lost = BTreeMap::new();
        let out = place(&refs, &[], &[], (0, 6), &mut lost);
        assert_eq!(text(&out[0].attrs, LABEL), Some("clearance"));
        assert!(lost["depth"] > 0 && !lost.contains_key("clearance"));
        let scale = LEVEL_15 / 2f64.powi(15);
        let boxes: Vec<Rect> = out
            .iter()
            .map(|f| {
                let Some(Value::List(l)) = get(&f.attrs, PLACE) else {
                    panic!("no place")
                };
                let v = |i: usize| match l[i] {
                    Value::Int(x) => x as i64,
                    _ => panic!("no number"),
                };
                let x = (f.parts[0][0].0 / scale).floor() as i64;
                text_box((x, 0), 6, 1, (v(0), v(1), v(2)))
            })
            .collect();
        for (i, a) in boxes.iter().enumerate() {
            for b in &boxes[i + 1..] {
                assert!(
                    a.2 < b.0 || b.2 < a.0 || a.3 < b.1 || b.3 < a.1,
                    "{a:?} {b:?}"
                );
            }
        }
    }
}
