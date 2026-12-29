// SPDX-License-Identifier: AGPL-3.0-or-later
//! Names and texts in the letters a chart cell can store.
//!
//! A chart cell stores Latin-1: the letters of Western Europe.  [`readable_texts`] keeps a feature's
//! texts readable:
//!
//! 1. text in Latin-1 stays as it is;
//! 2. the name (OBJNAM) has other letters: the national name (NOBJNM) is taken when it is in
//!    Latin-1; a feature without OBJNAM stays without a name (producers put remarks there that
//!    would clutter the chart);
//! 3. what is left is written in Latin letters by `data/letters.tsv`: Russian by BGN/PCGN, the
//!    system of English language charts (soft and hard sign left out), Latin letters with marks
//!    as their base letter, typographic signs as the plain ones.
//!
//! A letter without an entry is written as `?`, and the report names it.

use crate::feature::Value;
use crate::layout::blank;
use crate::report::Report;
use std::collections::HashMap;
use std::sync::OnceLock;

const LETTERS: &str = include_str!("../data/letters.tsv");
/// "ye" is written for these letters at the start of a word and behind the ones of `YE_AFTER`.
const YE: [char; 2] = ['Е', 'е'];
const YE_AFTER: &str = "аеёиоуыэюяйъьАЕЁИОУЫЭЮЯЙЪЬ";

fn letters() -> &'static HashMap<char, &'static str> {
    static T: OnceLock<HashMap<char, &'static str>> = OnceLock::new();
    T.get_or_init(|| {
        LETTERS
            .lines()
            .filter(|l| !l.starts_with('#'))
            .skip(1)
            .map(|l| {
                let (code, latin) = l.split_once('\t').expect("letters: two columns");
                let code = u32::from_str_radix(code, 16).expect("letters: hex code");
                (char::from_u32(code).expect("letters: a character"), latin)
            })
            .collect()
    })
}

fn upper(c: char) -> bool {
    matches!(c, 'A'..='Z' | 'А'..='Я' | 'Ё')
}

fn lower(c: char) -> bool {
    matches!(c, 'a'..='z' | 'а'..='я' | 'ё')
}

fn russian(c: char) -> bool {
    matches!(c, 'А'..='я' | 'Ё' | 'ё')
}

fn is_latin1(s: &str) -> bool {
    s.chars().all(|c| (c as u32) < 0x100)
}

/// (text in Latin-1, the letters without an entry in the table).
pub fn latin(text: &str) -> (String, Vec<char>) {
    let all: Vec<char> = text.chars().collect();
    let (mut out, mut lost) = (String::new(), Vec::new());
    for (i, &c) in all.iter().enumerate() {
        if (c as u32) < 0x100 {
            out.push(c);
            continue;
        }
        let Some(&latin) = letters().get(&c) else {
            out.push('?');
            lost.push(c);
            continue;
        };
        let before = if i > 0 { all[i - 1] } else { ' ' };
        let after = all.get(i + 1).copied().unwrap_or(' ');
        let latin = match c {
            _ if !YE.contains(&c) || russian(before) && !YE_AFTER.contains(before) => latin,
            'Е' => "Ye",
            _ => "ye",
        };
        if upper(c) && (upper(after) || upper(before) && !lower(after)) {
            out.push_str(&latin.to_uppercase()); // "ЩИТ" -> SHCHIT, "Щит" -> Shchit
        } else {
            out.push_str(latin);
        }
    }
    (out, lost)
}

/// The words of a text with one space between them (Python's `" ".join(s.split())`).
pub(crate) fn words(s: &str) -> String {
    s.split(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The name of a point object as it is stored.  A tap on the chart shows it without its last letter
/// for every letter outside ASCII ("Lübeck" -> "Lübec"), so as many spaces follow.
pub(crate) fn whole_name(name: &str) -> String {
    let n = name.chars().filter(|c| !c.is_ascii()).count();
    format!("{name}{}", " ".repeat(n))
}

/// What [`readable_texts`] changed in one input file, for the report.
#[derive(Default)]
pub(crate) struct Texts {
    n: usize,
    examples: Vec<String>,
    n_lost: usize,
    lost: Vec<String>,
}

impl Texts {
    fn changed(&mut self, old: &str, new: &str, lost: &[char]) {
        self.n += 1;
        let short = |s: &str| s.chars().take(60).collect::<String>();
        let example = format!("\"{}\" as \"{}\"", short(old), short(new));
        if self.examples.len() < 3 && !self.examples.contains(&example) {
            self.examples.push(example);
        }
        self.n_lost += usize::from(!lost.is_empty());
        for c in lost.iter().map(char::to_string) {
            if self.lost.len() < 20 && !self.lost.contains(&c) {
                self.lost.push(c);
            }
        }
    }

    pub(crate) fn warn(&self, rep: &mut Report, of: &str) {
        if self.n > 0 {
            rep.warn(
                "text-in-latin-letters",
                format!(
                    "{} text(s){of} with letters a chart cell cannot store: written in Latin letters, for \
example {}",
                    self.n,
                    self.examples.join(", ")
                ),
            );
        }
        if self.n_lost > 0 {
            rep.warn(
                "letters-lost",
                format!(
                    "{} text(s){of} with letters this program cannot write in Latin letters: written as \
\"?\": {}",
                    self.n_lost,
                    self.lost.join(" ")
                ),
            );
        }
    }
}

/// The text attributes of one feature in Latin-1.  `not_written`: its attributes without a place
/// in the chart format, among them NOBJNM.
pub(crate) fn readable_texts(
    attrs: &mut [(String, Value)],
    not_written: &[(String, Value)],
    texts: &mut Texts,
) {
    let national = not_written.iter().find(|(k, _)| k == "NOBJNM");
    let name = attrs.iter_mut().find(|(k, _)| k == "OBJNAM");
    if let (Some((_, Value::Str(national))), Some((_, Value::Str(name)))) = (national, name) {
        if !is_latin1(name) && !blank(national) && is_latin1(national) {
            texts.changed(name, national, &[]);
            name.clone_from(national);
        }
    }
    for (_, v) in attrs.iter_mut() {
        if let Value::Str(s) = v {
            if !is_latin1(s) {
                let (new, lost) = latin(s);
                texts.changed(s, &new, &lost);
                *v = Value::Str(new);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_to_latin() {
        for (text, want) in [
            ("Kiel Lübeck é", "Kiel Lübeck é"),
            ("Łódź Świnoujście", "Lódz Swinoujscie"),
            ("Hřensko", "Hrensko"),
            ("Выборг", "Vyborg"),
            ("ЩИТ Щит Щ", "SHCHIT Shchit Shch"),
            ("Ейск Объект Берёзовый", "Yeysk Obyekt Berëzovyy"),
            ("ЕЙСК Ш-12", "YEYSK Sh-12"),
            ("„A“ – № 5", "\"A\" - No. 5"),
        ] {
            assert_eq!(latin(text), (want.to_string(), vec![]), "{text}");
        }
        assert_eq!(latin("港 A"), ("? A".to_string(), vec!['港']));
        assert!(letters().values().all(|v| is_latin1(v)));
    }
}
