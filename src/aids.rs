// SPDX-License-Identifier: AGPL-3.0-or-later
//! A buoy or beacon with its light, topmark ... as one object of the chart.
//!
//! S-57 stores an aid to navigation as several features at one point: the structure, its lights,
//! topmark, fog signal, radar beacon.  Written side by side the plotter answers a tap on the buoy
//! with several objects, two of them called "Light" and "Topmark".  In the chart format the
//! records of one aid follow each other, the structure first, and all but the last one carry the
//! tag bit [`MORE`].  The plotter then answers with one object, named after the first record,
//! whose detail text describes light and topmark too.
//!
//! [`join_aids`] finds the parts and gives the first one the light character by the rule of the
//! IHO S-101 portrayal catalogue (LITDSN02, "Fl(2) R 9s"): in the internal attribute `abrchr`,
//! with which the detail text starts, and as the first line of the name, which a tap shows.

use crate::feature::{Prim, Value};
use crate::prepare::PFeature;
use crate::report::set;
use std::collections::HashMap;

pub(crate) const STRUCTURES: &[&str] = &[
    "BCNCAR", "BCNISD", "BCNLAT", "BCNSAW", "BCNSPP", "BCNWTW", "BOYCAR", "BOYINB", "BOYISD",
    "BOYLAT", "BOYSAW", "BOYSPP", "BOYWTW", "LITFLT", "LITVES",
];
/// The parts in their order behind the structure.
pub(crate) const PARTS: &[&str] = &["LIGHTS", "FOGSIG", "RTPBCN", "DAYMAR", "RETRFL", "TOPMAR"];
/// Structures of other layer groups: they cannot be the first record, but they name their lights.
const CARRIERS: &[&str] = &[
    "BRIDGE", "BUISGL", "CRANES", "LNDMRK", "MORFAC", "OFSPLF", "PILPNT", "PYLONS", "SILTNK",
    "SLCONS",
];
/// Attributes of every part: the aid it belongs to, and its place there.
pub(crate) const AID: &str = "__aid";
pub(crate) const PLACE: &str = "__aid_place";
/// Of the first part: 1 = the light stands before the name, 0 = the name alone.
pub(crate) const JOINED: &str = "__aid_name";
/// Record tag: the next record belongs to the same object.
pub(crate) const MORE: u16 = 0x4000;

/// The names of a light characteristic (LITCHR), by the S-101 portrayal catalogue.
fn character(code: i64) -> Option<&'static [&'static str]> {
    Some(match code {
        1 => &["F"],
        2 => &["Fl"],
        3 => &["LFl"],
        4 => &["Q"],
        5 => &["VQ"],
        6 => &["UQ"],
        7 => &["Iso"],
        8 => &["Oc"],
        9 => &["IQ"],
        10 => &["IVQ"],
        11 => &["IUQ"],
        12 => &["Mo"],
        13 => &["FFl"],
        14 => &["Fl", "LFl"],
        15 => &["OcFl"],
        16 => &["FLFl"],
        17 => &["AlOc"],
        18 => &["AlLFl"],
        19 => &["AlFl"],
        20 | 28 => &["Al"],
        25 => &["Q", "LFl"],
        26 => &["VQ", "LFl"],
        27 => &["UQ", "LFl"],
        29 => &["AlF Fl"],
        _ => return None,
    })
}

fn category(code: i64) -> &'static str {
    match code {
        1 => "Dir ",
        5 => "Aero ",
        7 => "Fog Det Lt ",
        _ => "",
    }
}

fn colour(code: i64) -> Option<&'static str> {
    Some(match code {
        1 => "W",
        2 => "B",
        3 | 13 => "R",
        4 => "G",
        5 => "Bu",
        6 | 9 | 11 => "Y",
        7 => "Gy",
        8 => "Br",
        10 => "Vi",
        12 => "Mag",
        _ => return None,
    })
}

fn status(code: i64) -> &'static str {
    match code {
        2 => "(occas)",
        7 => "(temp)",
        8 => "(priv)",
        11 => "(exting)",
        17 => "(U)",
        _ => "",
    }
}

type Attrs = [(String, Value)];

fn get<'a>(attrs: &'a Attrs, key: &str) -> Option<&'a Value> {
    attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Int(i) => Some(*i as f64),
        Value::Float(f) => Some(*f),
        _ => None,
    }
}

/// An attribute with a number above 0.
fn positive(attrs: &Attrs, key: &str) -> Option<f64> {
    get(attrs, key).and_then(number).filter(|v| *v > 0.0)
}

/// An enumeration or a list of them.
fn codes(attrs: &Attrs, key: &str) -> Vec<i64> {
    let code = |v: &Value| number(v).map(|f| f as i64);
    match get(attrs, key) {
        Some(Value::List(l)) => l.iter().filter_map(code).collect(),
        Some(v) => code(v).into_iter().collect(),
        None => Vec::new(),
    }
}

/// A number as C's `%g` writes it.
fn g(v: f64) -> String {
    let sci = format!("{v:.5e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let strip = |s: &str| match s.contains('.') {
        true => s.trim_end_matches('0').trim_end_matches('.').to_string(),
        false => s.to_string(),
    };
    if (-4..6).contains(&exp) {
        strip(&format!("{v:.*}", (5 - exp) as usize))
    } else {
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", strip(mantissa), exp.abs())
    }
}

/// SIGGRP "(6)(1)" as its groups; "()" and "(1)" say nothing and are empty.
fn signal_groups(attrs: &Attrs) -> Vec<&str> {
    let Some(Value::Str(text)) = get(attrs, "SIGGRP") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices() {
        if c == '(' {
            start = Some(i);
        } else if let (')', Some(s)) = (c, start) {
            let group = &text[s..=i];
            out.push(if matches!(group, "()" | "(1)") {
                ""
            } else {
                group
            });
            start = None;
        }
    }
    out
}

/// Rhythm with its category, period and status of a light.
type Kind = (String, String, String);

/// The [`Kind`] of a light; None without a known LITCHR.
fn kind(a: &Attrs) -> Option<Kind> {
    let names = character(codes(a, "LITCHR").first().copied().unwrap_or(0))?;
    let groups = signal_groups(a);
    let rhythm: Vec<String> = names
        .iter()
        .enumerate()
        .map(|(i, n)| format!("{n}{}", groups.get(i).unwrap_or(&"")))
        .collect();
    let categories: String = codes(a, "CATLIT").into_iter().map(category).collect();
    Some((
        categories + &rhythm.join("+"),
        positive(a, "SIGPER").map_or(String::new(), |p| g(p) + "s"),
        codes(a, "STATUS").into_iter().map(status).collect(),
    ))
}

/// The lights of one aid as text: all of it ("Fl(3) WRG 15s21m15-11M") and the short form for the
/// name ("Fl(3) WRG 15s").  Lights that differ in the sector only are one text, as on a paper
/// chart; the one seen farthest comes first.
fn light_texts(lights: &[&Attrs]) -> (String, String) {
    let mut kinds: Vec<(Kind, Vec<&Attrs>)> = Vec::new();
    for a in lights {
        let Some(k) = kind(a) else { continue };
        match kinds.iter_mut().find(|(x, _)| *x == k) {
            Some((_, group)) => group.push(a),
            None => kinds.push((k, vec![a])),
        }
    }
    let mut rows: Vec<(f64, String, String)> = Vec::new();
    for ((rhythm, period, status), group) in &kinds {
        let mut colours: Vec<&str> = Vec::new();
        for c in group.iter().flat_map(|a| codes(a, "COLOUR")) {
            if let Some(c) = colour(c).filter(|c| !colours.contains(c)) {
                colours.push(c);
            }
        }
        colours.sort_by_key(|c| ["W", "R", "G"].iter().position(|x| x == c).unwrap_or(3));
        let colours = colours.concat();
        let words = [rhythm.as_str(), &colours, period];
        let words: Vec<&str> = words.into_iter().filter(|t| !t.is_empty()).collect();
        let short = words.join(" ");
        let mut text = short.clone();
        let mut gap = if period.is_empty() { " " } else { "" };
        let values = |key| {
            let mut v: Vec<f64> = group.iter().filter_map(|a| positive(a, key)).collect();
            v.sort_by(|a, b| b.total_cmp(a));
            v.dedup();
            v
        };
        if let [h] = values("HEIGHT")[..] {
            text += &format!("{gap}{}m", g(h));
            gap = "";
        }
        let ranges = values("VALNMR");
        match ranges[..] {
            [] => {}
            [r] => text += &format!("{gap}{}M", g(r)),
            [a, b] => text += &format!("{gap}{}/{}M", g(a), g(b)),
            [a, .., b] => text += &format!("{gap}{}-{}M", g(a), g(b)),
        }
        rows.push((ranges.first().copied().unwrap_or(0.0), text + status, short));
    }
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut shorts: Vec<&str> = Vec::new();
    for (_, _, s) in &rows {
        if !shorts.contains(&s.as_str()) {
            shorts.push(s);
        }
    }
    let texts: Vec<&str> = rows.iter().map(|r| r.1.as_str()).collect();
    let more = if shorts.len() > 2 { "; ..." } else { "" };
    shorts.truncate(2);
    (texts.join("; "), shorts.join("; ") + more)
}

fn name(f: &PFeature) -> Option<&str> {
    match get(&f.attrs, "OBJNAM") {
        Some(Value::Str(s)) if !s.is_empty() => Some(s),
        _ => None,
    }
}

/// Marks the parts of every aid among the point features of one cell (attribute [`AID`]) and
/// names its first part.
pub(crate) fn join_aids(feats: &mut [PFeature], cell: &str) {
    let mut index: HashMap<(i64, i64), usize> = HashMap::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (i, f) in feats.iter().enumerate() {
        let cls = f.cls.as_str();
        let known = STRUCTURES.contains(&cls) || PARTS.contains(&cls) || CARRIERS.contains(&cls);
        if let (Prim::Point, true, Some(p)) =
            (f.prim, known, f.parts.first().and_then(|p| p.first()))
        {
            let g = *index.entry(*p).or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
            groups[g].push(i);
        }
    }
    let mut n = 0;
    for group in groups {
        let head = group
            .iter()
            .copied()
            .find(|&i| STRUCTURES.contains(&feats[i].cls.as_str()));
        let mut aid: Vec<usize> = head.into_iter().collect();
        for c in PARTS {
            let mut parts: Vec<usize> = group
                .iter()
                .copied()
                .filter(|&i| feats[i].cls == *c)
                .collect();
            // lights without a character (floodlights ...) behind the others
            parts.sort_by_key(|&i| *c == "LIGHTS" && kind(&feats[i].attrs).is_none());
            aid.extend(parts);
        }
        if aid.len() == usize::from(head.is_some()) {
            continue;
        }
        let lights: Vec<&Attrs> = aid
            .iter()
            .filter(|&&i| feats[i].cls == "LIGHTS")
            .map(|&i| feats[i].attrs.as_slice())
            .collect();
        let (text, short) = light_texts(&lights);
        let first = aid[0];
        if head.is_some() && !text.is_empty() || feats[first].cls == "LIGHTS" {
            let carrier = || {
                let is_carrier = |i: &&usize| CARRIERS.contains(&feats[**i].cls.as_str());
                group
                    .iter()
                    .filter(is_carrier)
                    .find_map(|&i| name(&feats[i]))
            };
            let own = name(&feats[first]).or_else(|| head.map_or_else(carrier, |_| None));
            let lines: Vec<&str> = [Some(short.as_str()), own]
                .into_iter()
                .flatten()
                .filter(|t| !t.is_empty())
                .collect();
            let lines = lines.join("\n");
            for (key, value) in [("abrchr", text), ("OBJNAM", lines)] {
                if !value.is_empty() {
                    set(&mut feats[first].attrs, key, Value::Str(value));
                }
            }
            let joined = Value::Int(i128::from(!short.is_empty()));
            set(&mut feats[first].attrs, JOINED, joined);
        }
        if aid.len() > 1 {
            n += 1;
            for (place, i) in aid.into_iter().enumerate() {
                set(&mut feats[i].attrs, AID, Value::Str(format!("{cell}/{n}")));
                set(&mut feats[i].attrs, PLACE, Value::Int(place as i128));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(attrs: &[(&str, Value)]) -> Vec<(String, Value)> {
        attrs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn light_descriptions() {
        let l = |chr: i64, group: &str, col: i64, period: f64, range: f64| {
            light(&[
                ("LITCHR", Value::Int(chr as i128)),
                ("SIGGRP", Value::Str(group.into())),
                ("COLOUR", Value::List(vec![Value::Int(col as i128)])),
                ("SIGPER", Value::Float(period)),
                ("VALNMR", Value::Float(range)),
            ])
        };
        let texts = |ls: &[Vec<(String, Value)>]| {
            let refs: Vec<&Attrs> = ls.iter().map(|a| a.as_slice()).collect();
            light_texts(&refs)
        };
        assert_eq!(texts(&[l(4, "(1)", 4, 1.0, 0.0)]).0, "Q G 1s");
        assert_eq!(
            texts(&[l(26, "(6)(1)", 1, 10.0, 4.5)]).0,
            "VQ(6)+LFl W 10s4.5M"
        );
        let sectors = [
            l(2, "(3)", 4, 15.0, 11.0),
            l(2, "(3)", 1, 15.0, 15.0),
            l(2, "(3)", 3, 15.0, 12.0),
        ];
        let (long, short) = texts(&sectors);
        assert_eq!(
            (long.as_str(), short.as_str()),
            ("Fl(3) WRG 15s15-11M", "Fl(3) WRG 15s")
        );
        let two = [l(1, "", 3, 0.0, 2.0), l(8, "(2)", 1, 9.0, 8.0)];
        assert_eq!(texts(&two).0, "Oc(2) W 9s8M; F R 2M");
        assert_eq!(texts(&[light(&[("COLOUR", Value::Int(3))])]).0, "");
    }

    #[test]
    fn numbers_like_c() {
        let all = [
            (1.0, "1"),
            (2.5, "2.5"),
            (0.3, "0.3"),
            (120.0, "120"),
            (1e6, "1e+06"),
            (1e-5, "1e-05"),
        ];
        for (v, t) in all {
            assert_eq!(g(v), t);
        }
    }
}
