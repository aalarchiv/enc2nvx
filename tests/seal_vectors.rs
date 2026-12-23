// SPDX-License-Identifier: AGPL-3.0-or-later
//! The seal against tests/data/sig_vector.json.

use enc2nvx::seal;

const VECTORS: &str = include_str!("data/sig_vector.json");

/// The `nth` (0-based) value of `"name": ...` in the file: a string without quotes or a number.
fn field(name: &str, nth: usize) -> String {
    let pat = format!("\"{name}\": ");
    let start = VECTORS
        .match_indices(&pat)
        .nth(nth)
        .unwrap_or_else(|| panic!("{name} #{nth} not in sig_vector.json"))
        .0
        + pat.len();
    let rest = &VECTORS[start..];
    let end = rest.find([',', '\n', '}']).unwrap();
    rest[..end].trim_matches('"').to_string()
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn num(name: &str) -> usize {
    field(name, 0).parse().unwrap()
}

#[test]
fn constants_and_seal() {
    assert_eq!(hex(&field("constant_key_hex", 0)), seal::KEY);
    assert_eq!(hex(&field("mix_constant_hex", 0)), seal::MIX);
    assert_eq!(
        hex(&field("sigkey_hex", 0)),
        seal::derived_key(&seal::KEY, &seal::MIX)
    );
    assert_eq!(
        hex(&field("seal_hex", 0)),
        seal::signature(&seal::KEY, &seal::MIX)
    );
}

#[test]
fn wrong_constant_gives_another_seal() {
    let wrong: [u8; 4] = hex(&field("mix_constant_hex", 1)).try_into().unwrap();
    let sig = seal::signature(&seal::KEY, &wrong);
    assert_eq!(hex(&field("seal_hex", 1)), sig);
    assert_ne!(sig, seal::signature(&seal::KEY, &seal::MIX));
}

/// An image built from the vector's unsealed header and plaintext range.
fn unsealed_cell() -> (Vec<u8>, usize, usize, u32) {
    let (first, last) = (num("range_start"), num("range_end_inclusive"));
    let mut img = hex(&field("header_unsealed_hex", 0));
    img.resize(first, 0);
    img.extend(hex(&field("range_plain_hex", 0)));
    assert_eq!(img.len(), last + 1);
    (img, first, last, num("xor_mask") as u32)
}

#[test]
fn seals_the_cell_of_the_vector() {
    let (mut img, first, last, mask) = unsealed_cell();
    seal::seal(&mut img, first, last, mask).unwrap();
    assert_eq!(img[..0x102], hex(&field("header_sealed_hex", 0))[..]);
    assert_eq!(img[first..], hex(&field("range_encrypted_hex", 0))[..]);
    let crc = u32::from_le_bytes(img[0xfc..0x100].try_into().unwrap());
    assert_eq!(crc as usize, num("crc"));
}

#[test]
fn wrong_constant_does_not_reproduce_the_cell() {
    let (mut img, first, last, mask) = unsealed_cell();
    let wrong: [u8; 4] = hex(&field("mix_constant_hex", 1)).try_into().unwrap();
    seal::seal_with(&mut img, first, last, mask, &seal::KEY, &wrong).unwrap();
    assert_ne!(img[..0x102], hex(&field("header_sealed_hex", 0))[..]);
}
