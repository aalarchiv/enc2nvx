// SPDX-License-Identifier: AGPL-3.0-or-later
//! Attribute values: the storage-letter encoder of the attribute blob, the check whether a
//! value fits its letter, and the value rules the readers apply (signal-group text, numbers
//! given as strings).
//!
//! Storage letters: `A` / `S` length-prefixed Latin-1 text, `L` length-prefixed byte list,
//! `T` / `B` / `G` u16 (T and B: string-table ids), `E` one byte, `H` i16, `J` / `N` / `O`
//! u16, `I` / `M` i32, `K` / `P` u32 (numbers stored as value * scale), `C` / `F` / `Q` / `R`
//! no value bytes, `D` not written.  `None` (null) writes the letter's "unknown" sentinel.

use std::collections::HashMap;

use crate::feature::Value;
use crate::pyfmt::{float_repr, py_float, py_int, py_str};
use crate::tables;

/// Why a value cannot be encoded.
#[derive(Debug, Clone, PartialEq)]
pub enum EncodeError {
    /// the value does not fit the storage letter (Python: ValueError / TypeError / OverflowError
    /// / struct.error)
    NoFit(String),
    /// storage letter D (annotation runs) is not written (Python: NotImplementedError)
    NotImplemented(String),
}

fn nofit<T>(what: &str) -> Result<T, EncodeError> {
    Err(EncodeError::NoFit(what.to_string()))
}

/// Python `int(v)`.
fn py_int_of(v: &Value) -> Result<i128, EncodeError> {
    match v {
        Value::Int(i) => Ok(*i),
        Value::Bool(b) => Ok(*b as i128),
        Value::Float(f) => {
            if f.is_finite() && f.abs() < 1e38 {
                Ok(f.trunc() as i128)
            } else {
                nofit("int() of nan / inf")
            }
        }
        Value::Str(s) => py_int(s).map_or_else(|| nofit("int() of a string"), Ok),
        _ => nofit("int() of a container / None"),
    }
}

/// Python `float(v)`.
fn py_float_of(v: &Value) -> Result<f64, EncodeError> {
    match v {
        Value::Int(i) => Ok(*i as f64),
        Value::Bool(b) => Ok(*b as u8 as f64),
        Value::Float(f) => Ok(*f),
        Value::Str(s) => py_float(s).map_or_else(|| nofit("float() of a string"), Ok),
        _ => nofit("float() of a container / None"),
    }
}

fn in_range(v: i128, lo: i128, hi: i128) -> Result<i128, EncodeError> {
    if (lo..=hi).contains(&v) {
        Ok(v)
    } else {
        nofit("out of range")
    }
}

/// Python `str(v).encode("latin-1", "replace")`.
fn latin1(v: &Value) -> Vec<u8> {
    py_str(v)
        .chars()
        .map(|c| if (c as u32) < 0x100 { c as u8 } else { b'?' })
        .collect()
}

fn sentinel(letter: char) -> u32 {
    match letter {
        'E' => 0xFF,
        'H' => 0x7FFF,
        'I' | 'M' => 0x7FFF_FFFF,
        'J' | 'N' | 'O' => 0xFFFF,
        _ => 0xFFFF_FFFF, // K, P
    }
}

/// One value in its storage letter.
fn encode_value(
    letter: char,
    scale: u32,
    acr: &str,
    v: &Value,
    strings: Option<&HashMap<String, u16>>,
    out: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    let null = matches!(v, Value::Null);
    match letter {
        'A' | 'S' | 'L' if null => out.push(0xFF),
        'L' => {
            let items: Vec<Value> = match v {
                Value::Int(_) | Value::Bool(_) => vec![v.clone()],
                Value::List(l) => l.clone(),
                _ => return nofit("list letter of a scalar"),
            };
            let mut bytes = Vec::with_capacity(items.len());
            for x in &items {
                let b = match x {
                    Value::Int(i) => *i,
                    Value::Bool(b) => *b as i128,
                    _ => return nofit("list item no int"),
                };
                bytes.push(in_range(b, 0, 255)? as u8);
            }
            out.push(in_range(items.len() as i128, 0, 255)? as u8);
            out.extend(bytes);
        }
        'A' | 'S' => {
            let b = latin1(v);
            if b.len() > 254 {
                return nofit("string longer than 254 bytes");
            }
            out.push(b.len() as u8);
            out.extend(b);
        }
        'D' => {
            return Err(EncodeError::NotImplemented(format!(
                "{acr}: storage letter D (annotation runs) is not written yet"
            )))
        }
        'C' | 'F' | 'Q' | 'R' => {}
        'T' | 'B' => {
            let id = match v {
                Value::Null => 1,
                Value::Str(s) if strings.is_some() => match strings.and_then(|m| m.get(s)) {
                    Some(id) => *id as i128,
                    None => return nofit("text without a string-table id"),
                },
                other => py_int_of(other)?,
            };
            out.extend((in_range(id, 0, 0xFFFF)? as u16).to_le_bytes());
        }
        'E' => out.push(if null {
            0xFF
        } else {
            in_range(py_int_of(v)?, 0, 255)? as u8
        }),
        'G' => {
            let id = if null { 1 } else { py_int_of(v)? };
            out.extend((in_range(id, 0, 0xFFFF)? as u16).to_le_bytes());
        }
        'H' | 'I' | 'J' | 'K' | 'M' | 'N' | 'O' | 'P' => {
            let raw: i128 = if null {
                sentinel(letter) as i128
            } else {
                let x = py_float_of(v)? * (if scale == 0 { 1 } else { scale }) as f64;
                if !x.is_finite() || x.abs() > 1e30 {
                    return nofit("round() of nan / inf");
                }
                // a clearance or depth is never written better than it is
                if crate::labels::is_cut(acr) {
                    crate::labels::cut(x, 1.0) as i128
                } else {
                    x.round_ties_even() as i128
                }
            };
            match letter {
                'H' => out.extend((in_range(raw, -0x8000, 0x7FFF)? as i16).to_le_bytes()),
                'J' | 'N' | 'O' => out.extend((in_range(raw, 0, 0xFFFF)? as u16).to_le_bytes()),
                'I' | 'M' => out.extend(
                    (in_range(raw, i32::MIN as i128, i32::MAX as i128)? as i32).to_le_bytes(),
                ),
                _ => out.extend((in_range(raw, 0, u32::MAX as i128)? as u32).to_le_bytes()),
            }
        }
        other => return nofit(&format!("unknown storage letter {other}")),
    }
    Ok(())
}

/// The attribute blob of a feature of class `byte`: (blob, mask lo, mask hi).  Values are
/// written in mask position order, one per position whose acronym is in `attrs` (an acronym
/// on two positions is written once, at the first); `strings` resolves text of letters T / B
/// to string-table ids.
pub fn encode_blob(
    byte: u8,
    attrs: &[(String, Value)],
    strings: Option<&HashMap<String, u16>>,
) -> Result<(Vec<u8>, u32, u32), EncodeError> {
    let t = tables::get();
    let (mut lo, mut hi) = (0u32, 0u32);
    let mut out = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for (pos, code) in t.codes(byte).iter().enumerate() {
        let Some(a) = t.attrs.get(code) else {
            continue;
        };
        let acr = a.acronym.as_str();
        if seen.contains(&acr) {
            continue;
        }
        let Some((_, v)) = attrs.iter().rev().find(|(k, _)| k == acr) else {
            continue;
        };
        seen.push(acr);
        if pos < 32 {
            lo |= 1 << (31 - pos);
        } else {
            hi |= 1 << (31 - (pos % 32));
        }
        encode_value(a.letter, a.scale, acr, v, strings, &mut out)?;
    }
    Ok((out, lo, hi))
}

/// Whether `v` fits the storage letter of `acr` in class `byte` (true when the class has no
/// position for it).  Letter D is a hard error, as in the Python converter.
pub fn value_fits(byte: u8, acr: &str, v: &Value) -> Result<bool, EncodeError> {
    match encode_blob(byte, &[(acr.to_string(), v.clone())], None) {
        Ok(_) => Ok(true),
        Err(EncodeError::NoFit(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// A value of storage letter B (COMCHA, SIGGRP, SIGSEQ) as its TEXT: B is a string-table id,
/// the engine draws the string it names; a number becomes its text (`67.0` -> `67`), a list
/// is joined with `;`.  `None` when a list item is null (the Python converter fails there).
pub fn signal_group_text(v: &Value) -> Option<Value> {
    Some(match v {
        Value::Null => Value::Null,
        Value::List(l) => {
            let mut parts = Vec::new();
            for x in l {
                match signal_group_text(x)? {
                    Value::Str(s) => parts.push(s),
                    _ => return None,
                }
            }
            Value::Str(parts.join(";"))
        }
        Value::Float(f) if f.is_finite() && f.fract() == 0.0 => {
            Value::Str(format!("{}", *f as i128))
        }
        Value::Float(f) => Value::Str(if f.is_finite() {
            float_repr(*f)
        } else {
            crate::pyfmt::py_float_repr(*f)
        }),
        Value::Str(s) => Value::Str(s.trim().to_string()),
        other => Value::Str(py_str(other).trim().to_string()),
    })
}

/// Numeric strings are numbers (GeoJSON / S-57 writers emit them).
pub fn num(v: Value) -> Value {
    match v {
        Value::Str(s) => match py_float(&s) {
            Some(f) => Value::Float(f),
            None => Value::Str(s),
        },
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn byte(name: &str) -> u8 {
        tables::get().class_of(name).unwrap().0
    }

    #[test]
    fn fits_by_letter() {
        let d = byte("DEPARE");
        assert_eq!(value_fits(d, "DRVAL1", &Value::Float(5.25)), Ok(true));
        assert_eq!(value_fits(d, "DRVAL1", &Value::Float(-1.0)), Ok(true));
        assert_eq!(value_fits(d, "DRVAL1", &Value::Float(1e10)), Ok(false));
        assert_eq!(value_fits(d, "DRVAL1", &Value::Float(f64::NAN)), Ok(false));
        assert_eq!(value_fits(d, "NOPE", &Value::Float(1e99)), Ok(true));
        let (blob, lo, hi) = encode_blob(
            d,
            &[
                ("DRVAL1".into(), Value::Float(2.5)),
                ("DRVAL2".into(), Value::Int(5)),
            ],
            None,
        )
        .unwrap();
        assert_eq!(blob, vec![25, 0, 0, 0, 50, 0, 0, 0]);
        assert_eq!((lo, hi), (1_610_612_736, 0));
    }

    #[test]
    fn signal_groups() {
        let l = Value::List(vec![Value::Str(" 16".into()), Value::Float(67.0)]);
        assert_eq!(signal_group_text(&l), Some(Value::Str("16;67".into())));
        assert_eq!(
            signal_group_text(&Value::Bool(true)),
            Some(Value::Str("True".into()))
        );
    }
}
