// SPDX-License-Identifier: AGPL-3.0-or-later
//! The class and attribute tables (`data/`, built into the program).
//!
//! * `classes.tsv`: class code, class byte, layer group, acronym
//! * `class_alias.tsv`: input acronyms written as another class (they take its byte)
//! * `attributes.tsv`: attribute code, storage letter, scale, acronym
//! * `class_attrs.tsv`: class byte, mask position, attribute code, acronym
//! * `no_nav_slot.tsv`: attribute acronyms no class has a slot for

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

const CLASSES: &str = include_str!("../data/classes.tsv");
const CLASS_ALIAS: &str = include_str!("../data/class_alias.tsv");
const ATTRIBUTES: &str = include_str!("../data/attributes.tsv");
const CLASS_ATTRS: &str = include_str!("../data/class_attrs.tsv");
const NO_NAV_SLOT: &str = include_str!("../data/no_nav_slot.tsv");

/// One class (or input alias).
#[derive(Clone, Debug)]
pub struct Class {
    pub byte: u8,
    pub group: u8,
    /// the class an input alias is mapped to
    pub maps_to: Option<String>,
}

/// One attribute of the catalogue.
#[derive(Clone, Debug)]
pub struct Attr {
    pub letter: char,
    pub scale: u32,
    pub acronym: String,
}

/// All tables.
#[derive(Debug)]
pub struct Tables {
    pub classes: HashMap<String, Class>,
    pub attrs: HashMap<u32, Attr>,
    /// class byte -> attribute codes by mask position
    pub class_attrs: HashMap<u8, Vec<u32>>,
    /// class byte -> acronyms by mask position
    pub class_acronyms: HashMap<u8, Vec<String>>,
    pub no_nav_slot: HashSet<String>,
}

/// The data rows of a table: no comment lines, no header line.
fn rows(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .skip(1)
        .map(|l| l.split('\t').collect())
}

fn hex(s: &str) -> u8 {
    u8::from_str_radix(s.trim_start_matches("0x"), 16).expect("table: hex byte")
}

fn load() -> Tables {
    let mut classes: HashMap<String, Class> = rows(CLASSES)
        .map(|r| {
            (
                r[3].to_string(),
                Class {
                    byte: hex(r[1]),
                    group: hex(r[2]),
                    maps_to: None,
                },
            )
        })
        .collect();
    for r in rows(CLASS_ALIAS) {
        let target = classes.get(r[1]).expect("table: alias target").clone();
        classes.insert(
            r[0].to_string(),
            Class {
                maps_to: Some(r[1].to_string()),
                ..target
            },
        );
    }
    let attrs: HashMap<u32, Attr> = rows(ATTRIBUTES)
        .map(|r| {
            (
                r[0].parse().expect("table: attribute code"),
                Attr {
                    letter: r[1].chars().next().expect("table: storage letter"),
                    scale: r[2].parse().expect("table: scale"),
                    acronym: r[3].to_string(),
                },
            )
        })
        .collect();
    let mut class_attrs: HashMap<u8, Vec<u32>> = HashMap::new();
    for r in rows(CLASS_ATTRS) {
        let codes = class_attrs.entry(hex(r[0])).or_default();
        let pos: usize = r[1].parse().expect("table: position");
        assert_eq!(pos, codes.len(), "table: positions in order");
        codes.push(r[2].parse().expect("table: attribute code"));
    }
    let class_acronyms = class_attrs
        .iter()
        .map(|(b, codes)| {
            (
                *b,
                codes
                    .iter()
                    .map(|c| attrs[c].acronym.clone())
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    let no_nav_slot = rows(NO_NAV_SLOT).map(|r| r[0].to_string()).collect();
    Tables {
        classes,
        attrs,
        class_attrs,
        class_acronyms,
        no_nav_slot,
    }
}

/// The tables (parsed once).
pub fn get() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(load)
}

impl Tables {
    /// (class byte, layer group) of an acronym.
    pub fn class_of(&self, name: &str) -> Option<(u8, u8)> {
        self.classes.get(name).map(|c| (c.byte, c.group))
    }

    /// The acronyms of a class's attribute positions (empty for an unknown byte).
    pub fn acronyms(&self, byte: u8) -> &[String] {
        self.class_acronyms.get(&byte).map_or(&[], Vec::as_slice)
    }

    /// The attribute codes of a class's positions.
    pub fn codes(&self, byte: u8) -> &[u32] {
        self.class_attrs.get(&byte).map_or(&[], Vec::as_slice)
    }

    /// The storage letter of `acr` in class `byte` (its first position), `?` when the class has
    /// no such attribute.
    pub fn letter(&self, byte: u8, acr: &str) -> char {
        match self.acronyms(byte).iter().position(|a| a == acr) {
            Some(p) => self.attrs[&self.codes(byte)[p]].letter,
            None => '?',
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tables_load() {
        let t = super::get();
        let (b, g) = t.class_of("DEPARE").unwrap();
        assert_eq!((b, g), (0x29, 0x24));
        assert_eq!(t.classes["TRFLNE"].maps_to.as_deref(), Some("trflne"));
        assert_eq!(t.letter(b, "DRVAL1"), 'M');
        assert_eq!(t.letter(b, "NOPE"), '?');
        assert!(t.no_nav_slot.contains("SCAMIN"));
    }
}
