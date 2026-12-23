// SPDX-License-Identifier: AGPL-3.0-or-later
//! Number, string and JSON text: floats as the shortest round-trip
//! decimal with the layout rules of Python's `repr`, strings as ASCII-only JSON; and the
//! Python value rules the converter's report text and attribute parsing follow (`repr`, `str`,
//! `float()`, `int()` of a string).

use crate::feature::Value;

/// A finite float as Python's `repr` writes it (`5.0`, `0.0001`, `1e-05`, `1e+16`).
pub fn float_repr(v: f64) -> String {
    if v.is_nan() {
        return "NaN".into();
    }
    if v.is_infinite() {
        return if v > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        };
    }
    if v == 0.0 {
        return if v.is_sign_negative() {
            "-0.0".into()
        } else {
            "0.0".into()
        };
    }
    let short = format!("{:e}", v.abs()); // shortest digits: "1.5e-5"
                                          // of the shortest digit strings that read back as v, Python takes the one nearest to v
                                          // (an exact tie: the even last digit); `{:e}` may take the other one of a tie
    let n = short
        .split_once('e')
        .map_or(0, |(m, _)| m.len() - usize::from(m.contains('.')));
    let exact = format!("{:.*e}", n.saturating_sub(1), v.abs());
    let e = if exact.parse::<f64>() == Ok(v.abs()) {
        exact
    } else {
        short
    };
    let (mant, exp) = e.split_once('e').expect("LowerExp has an exponent");
    let exp: i32 = exp.parse().expect("exponent");
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let decpt = exp + 1; // value = 0.DIGITS * 10^decpt
    let mut out = String::new();
    if v < 0.0 {
        out.push('-');
    }
    let n = digits.len() as i32;
    if decpt > -4 && decpt <= 16 {
        if decpt <= 0 {
            out.push_str("0.");
            out.push_str(&"0".repeat((-decpt) as usize));
            out.push_str(&digits);
        } else if decpt >= n {
            out.push_str(&digits);
            out.push_str(&"0".repeat((decpt - n) as usize));
            out.push_str(".0");
        } else {
            out.push_str(&digits[..decpt as usize]);
            out.push('.');
            out.push_str(&digits[decpt as usize..]);
        }
    } else {
        out.push_str(&digits[..1]);
        if n > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        let x = decpt - 1;
        out.push_str(&format!("e{}{:02}", if x < 0 { '-' } else { '+' }, x.abs()));
    }
    out
}

/// A string as an ASCII-only JSON string literal.
pub fn json_str(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{:04x}", u));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Python's `str.isprintable()` for one character, without the Unicode tables: control
/// characters, separators other than the space and the common format characters are not
/// printable.
fn py_printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    if c.is_control() || c.is_whitespace() {
        return false;
    }
    !matches!(c, '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}'
        | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206f}' | '\u{e000}'..='\u{f8ff}'
        | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{f0000}'..='\u{10ffff}')
}

/// Python's `repr()` of a string.
pub fn str_repr(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if py_printable(c) => out.push(c),
            c if (c as u32) < 0x100 => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if (c as u32) < 0x10000 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    out.push(q);
    out
}

/// Python's `repr()` of a value (a GeoJSON object is a dict).
pub fn py_repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => py_float_repr(*f),
        Value::Str(s) => str_repr(s),
        Value::List(l) => {
            let items: Vec<String> = l.iter().map(py_repr).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Map(m) => {
            let items: Vec<String> = m
                .iter()
                .map(|(k, x)| format!("{}: {}", str_repr(k), py_repr(x)))
                .collect();
            format!("{{{}}}", items.join(", "))
        }
    }
}

/// Python's `str()` of a value: a string itself, everything else its `repr`.
pub fn py_str(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        other => py_repr(other),
    }
}

/// Python's `repr()` of a float (`nan`, `inf` as Python writes them).
pub fn py_float_repr(f: f64) -> String {
    if f.is_nan() {
        "nan".into()
    } else if f.is_infinite() {
        if f > 0.0 { "inf" } else { "-inf" }.into()
    } else {
        float_repr(f)
    }
}

/// Underscores of a Python number literal: only single ones between two digits; removed.
fn py_digits(s: &str) -> Option<String> {
    if !s.contains('_') {
        return Some(s.to_string());
    }
    let b = s.as_bytes();
    for (k, &c) in b.iter().enumerate() {
        if c == b'_' {
            let ok =
                k > 0 && k + 1 < b.len() && b[k - 1].is_ascii_digit() && b[k + 1].is_ascii_digit();
            if !ok {
                return None;
            }
        }
    }
    Some(s.replace('_', ""))
}

/// Python's `float(s)` of a string; `None` where Python raises ValueError.
pub fn py_float(s: &str) -> Option<f64> {
    let t = s.trim();
    let body = t.strip_prefix(['+', '-']).unwrap_or(t).to_ascii_lowercase();
    if matches!(body.as_str(), "inf" | "infinity" | "nan") {
        let v = if body == "nan" {
            f64::NAN
        } else {
            f64::INFINITY
        };
        return Some(if t.starts_with('-') { -v } else { v });
    }
    let d = py_digits(t)?;
    // Rust accepts exactly the decimal forms Python does (digits, '.', exponent), but no
    // spaces / underscores (handled above) and no hex
    if d.is_empty() || d.contains(|c: char| !(c.is_ascii_digit() || "+-.eE".contains(c))) {
        return None;
    }
    d.parse::<f64>().ok()
}

/// Python's `int(s)` of a string; `None` where Python raises ValueError.
pub fn py_int(s: &str) -> Option<i128> {
    let t = s.trim();
    let d = py_digits(t)?;
    let body = d.strip_prefix(['+', '-']).unwrap_or(&d);
    if body.is_empty() || !body.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    d.parse::<i128>().ok()
}

/// Python's `x % y` of floats (the result has the sign of `y`; a zero result is +0.0 / -0.0
/// by the sign of `y`).
pub fn py_mod(x: f64, y: f64) -> f64 {
    let m = x % y;
    if m != 0.0 {
        if (y < 0.0) != (m < 0.0) {
            m + y
        } else {
            m
        }
    } else {
        0.0f64.copysign(y)
    }
}

/// Python's `x // y` of floats.
pub fn py_floordiv(x: f64, y: f64) -> f64 {
    let m = x % y;
    let mut div = (x - m) / y;
    if m != 0.0 && ((y < 0.0) != (m < 0.0)) {
        div -= 1.0;
    }
    if div != 0.0 {
        let mut f = div.floor();
        if div - f > 0.5 {
            f += 1.0;
        }
        f
    } else {
        0.0f64.copysign(x / y)
    }
}

/// x * y exactly as hi + lo.
fn dl_mul(x: f64, y: f64) -> (f64, f64) {
    let hi = x * y;
    (hi, x.mul_add(y, -hi))
}

/// a + b exactly as hi + lo (|a| >= |b|).
fn dl_fast_sum(a: f64, b: f64) -> (f64, f64) {
    let hi = a + b;
    (hi, (a - hi) + b)
}

/// Python's `math.hypot(x, y)`: CPython's own accurate vector norm (not the C library's
/// hypot, which may differ in the last bit).
pub fn py_hypot(x: f64, y: f64) -> f64 {
    let v = [x.abs(), y.abs()];
    let max = if v[1] > v[0] { v[1] } else { v[0] };
    if max.is_infinite() {
        return max;
    }
    if v[0].is_nan() || v[1].is_nan() {
        return f64::NAN;
    }
    if max == 0.0 {
        return max;
    }
    norm2(v, max)
}

fn norm2(mut v: [f64; 2], max: f64) -> f64 {
    let max_e = frexp_exp(max);
    if max_e < -1023 {
        for x in &mut v {
            *x /= f64::MIN_POSITIVE;
        }
        return f64::MIN_POSITIVE * norm2(v, max / f64::MIN_POSITIVE);
    }
    let scale = ldexp1(-max_e);
    let (mut csum, mut frac1, mut frac2) = (1.0f64, 0.0f64, 0.0f64);
    for x in v {
        let x = x * scale;
        let pr = dl_mul(x, x);
        let sm = dl_fast_sum(csum, pr.0);
        csum = sm.0;
        frac1 += pr.1;
        frac2 += sm.1;
    }
    let mut h = (csum - 1.0 + (frac1 + frac2)).sqrt();
    let pr = dl_mul(-h, h);
    let sm = dl_fast_sum(csum, pr.0);
    csum = sm.0;
    frac1 += pr.1;
    frac2 += sm.1;
    let x = csum - 1.0 + (frac1 + frac2);
    h += x / (2.0 * h);
    h / scale
}

/// The exponent e of frexp: v = m * 2^e with 0.5 <= m < 1 (v finite, > 0).
fn frexp_exp(v: f64) -> i32 {
    let bits = v.to_bits();
    let e = ((bits >> 52) & 0x7ff) as i32;
    if e == 0 {
        // subnormal: normalise
        let lz = (bits & ((1u64 << 52) - 1)).leading_zeros() as i32 - 12;
        -1022 - lz
    } else {
        e - 1022
    }
}

/// 2^e as a float (exact; e within the normal and subnormal range).
fn ldexp1(e: i32) -> f64 {
    if e >= -1022 {
        f64::from_bits(((e + 1023) as u64) << 52)
    } else {
        f64::from_bits(1u64 << (e + 1074))
    }
}

/// A value as compact JSON.
pub fn json(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int(i) => out.push_str(&i.to_string()),
        Value::Float(f) => out.push_str(&float_repr(*f)),
        Value::Str(s) => json_str(s, out),
        Value::List(l) => {
            out.push('[');
            for (k, x) in l.iter().enumerate() {
                if k > 0 {
                    out.push(',');
                }
                json(x, out);
            }
            out.push(']');
        }
        Value::Map(m) => {
            out.push('{');
            for (k, (key, x)) in m.iter().enumerate() {
                if k > 0 {
                    out.push(',');
                }
                json_str(key, out);
                out.push(':');
                json(x, out);
            }
            out.push('}');
        }
    }
}

/// A value as Python's `json.dumps(v, indent=1)` writes it: one item per line, nested items
/// one more space in, `", "` never (items end their line), `": "` after a key.
pub fn json_pretty(v: &Value, level: usize, out: &mut String) {
    let pad = |n: usize, out: &mut String| {
        out.push('\n');
        out.extend(std::iter::repeat_n(' ', n));
    };
    match v {
        Value::List(l) if !l.is_empty() => {
            out.push('[');
            for (k, x) in l.iter().enumerate() {
                if k > 0 {
                    out.push(',');
                }
                pad(level + 1, out);
                json_pretty(x, level + 1, out);
            }
            pad(level, out);
            out.push(']');
        }
        Value::Map(m) if !m.is_empty() => {
            out.push('{');
            for (k, (key, x)) in m.iter().enumerate() {
                if k > 0 {
                    out.push(',');
                }
                pad(level + 1, out);
                json_str(key, out);
                out.push_str(": ");
                json_pretty(x, level + 1, out);
            }
            pad(level, out);
            out.push('}');
        }
        other => json(other, out),
    }
}

#[cfg(test)]
mod tests {

    /// Measured with CPython 3.14 (bits): vectors where the C library's hypot differs from
    /// math.hypot, and float % / // of mixed signs.
    #[test]
    fn python_float_math() {
        let f = |s: &str| f64::from_bits(u64::from_str_radix(s, 16).unwrap());
        for l in [
            "c0ecb7083ceab46a 40e19dffd40fa030 40f0d82097f84861 4112431c33e0d0c8 405ed9999999999a 40555cd7a6a615d0 40a2f00000000000",
            "40efb96dad0c47a0 40e4ff46661e51e0 40f305941ba29753 c0f0f4de177eb600 4076800000000000 403a1e8814a00000 c068200000000000",
            "40a57fa6b2c86ef8 40a6c759b3aef8e1 40af5267c1fd4d3d 411e6b3944159f50 c008000000000000 bffaefa982c00000 c104478000000000",
            "4103272800000000 411abf0800000000 411c68b18ff56ea4 c1129aaa8dd48036 4076800000000000 405b5722b7fca000 c08a780000000000",
        ] {
            let v: Vec<f64> = l.split(' ').map(f).collect();
            assert_eq!(py_hypot(v[0], v[1]).to_bits(), v[2].to_bits(), "hypot {l}");
            assert_eq!(py_mod(v[3], v[4]).to_bits(), v[5].to_bits(), "mod {l}");
            assert_eq!(py_floordiv(v[3], v[4]).to_bits(), v[6].to_bits(), "floordiv {l}");
        }
        assert_eq!(py_hypot(3.0, 4.0), 5.0);
        assert_eq!(py_hypot(5e-324, 5e-324), f64::from_bits(1));
        assert!(py_mod(-0.0, 360.0).is_sign_positive());
        assert_eq!(py_mod(-30.0, 360.0), 330.0);
    }

    use super::*;

    #[test]
    fn repr_layout() {
        for (v, s) in [
            (5.0, "5.0"),
            (5.4, "5.4"),
            (-0.5, "-0.5"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1e16, "1e+16"),
            (1234567890123456.0, "1234567890123456.0"),
            (1.5e-7, "1.5e-07"),
            (123.456, "123.456"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1e100, "1e+100"),
            // a tie between two shortest digit strings: the even last digit, as Python
            (f64::from_bits(0x4081_1cdd_2000_0000), "547.6079711914062"),
            (f64::from_bits(0xc08f_5dc6_2000_0000), "-1003.7217407226562"),
            (f64::from_bits(0x4065_51fe_4000_0000), "170.56228637695312"),
        ] {
            assert_eq!(float_repr(v), s);
        }
    }

    #[test]
    fn python_repr_and_parsing() {
        let v = Value::Map(vec![
            (
                "b".into(),
                Value::List(vec![Value::Int(1), Value::Float(2.0), Value::Bool(true)]),
            ),
            ("a".into(), Value::Null),
        ]);
        assert_eq!(py_repr(&v), "{'b': [1, 2.0, True], 'a': None}");
        assert_eq!(str_repr("it's"), "\"it's\"");
        assert_eq!(str_repr("a'\"\n\u{e4}\u{a0}"), "'a\\'\"\\n\u{e4}\\xa0'");
        assert_eq!(py_float(" 1_000.5 "), Some(1000.5));
        assert_eq!(py_float("1__0"), None);
        assert_eq!(py_float("-Infinity"), Some(f64::NEG_INFINITY));
        assert_eq!(py_float("0x10"), None);
        assert_eq!(py_float(""), None);
        assert_eq!(py_int(" +4 "), Some(4));
        assert_eq!(py_int("4.0"), None);
    }

    #[test]
    fn ascii_json() {
        let mut s = String::new();
        json_str("a\"\u{e4}\u{1f600}\u{1}\u{7f}", &mut s);
        assert_eq!(s, "\"a\\\"\\u00e4\\ud83d\\ude00\\u0001\\u007f\"");
    }

    #[test]
    fn pretty_is_python_indent_1() {
        let v = Value::Map(vec![
            (
                "a".into(),
                Value::List(vec![
                    Value::Int(1),
                    Value::Map(vec![("b".into(), Value::List(Vec::new()))]),
                    Value::Map(Vec::new()),
                    Value::Float(2.5),
                ]),
            ),
            ("c".into(), Value::Str("x\u{e9}".into())),
            ("d".into(), Value::Null),
        ]);
        let mut out = String::new();
        json_pretty(&v, 0, &mut out);
        // json.dumps({"a": [1, {"b": []}, {}, 2.5], "c": "x\u00e9", "d": None}, indent=1)
        assert_eq!(
            out,
            "{\n \"a\": [\n  1,\n  {\n   \"b\": []\n  },\n  {},\n  2.5\n ],\n \"c\": \"x\\u00e9\",\n \"d\": null\n}"
        );
    }
}
