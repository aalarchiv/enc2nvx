// SPDX-License-Identifier: AGPL-3.0-or-later
//! The seal of a chart cell: the constant key, the signature and the header seal.
//!
//! This module works on a finished cell image and knows nothing about features or records.
//! It holds no per-card or per-device key.  The chart key [`KEY`] and the mix constant [`MIX`]
//! are only the built-in defaults; the caller may pass any value to [`seal_with`] (the program
//! takes them from `--seal-key` / `--seal-mix`).
//!
//! Neither default is a secret.  Both are read straight off a demo chart cell, whose last four
//! seal bytes are a partial Blowfish block the engine leaves in the clear:
//!
//! * [`DEMO_SEAL_TAIL`] `= ca22043b` is those four bytes, the tail of the working key S;
//! * [`DEMO_KEY_TAIL`] `= 30303030` is the tail of the demo key K (four ASCII `0`);
//! * so the mix is recovered as `C = S_tail XOR K_tail` ([`MIX`] `= fa12340b`), the single
//!   interoperability constant every cell shares.  It identifies nobody and hides nothing: any
//!   demo cell already reveals it.  We derive it here rather than write the number, to show it
//!   is observed interoperability data, not a magic value of ours.

use blowfish::cipher::{Block, BlockCipherEncrypt, KeyInit};
use blowfish::BlowfishLE;

/// The default chart key K: twenty ASCII `0` characters (the demo / factory-internal key).
pub const KEY: [u8; 20] = [b'0'; 20];

/// The last four seal bytes of a demo cell, left unencrypted by the engine: the tail of the
/// working key S.
pub const DEMO_SEAL_TAIL: [u8; 4] = [0xca, 0x22, 0x04, 0x3b];
/// The tail of the demo key K: its last four bytes (four ASCII `0`).
pub const DEMO_KEY_TAIL: [u8; 4] = *b"0000";

/// The default mix constant C, recovered from the two observable demo values as
/// `C = S_tail XOR K_tail` (`= fa12340b`).
pub const MIX: [u8; 4] = [
    DEMO_SEAL_TAIL[0] ^ DEMO_KEY_TAIL[0],
    DEMO_SEAL_TAIL[1] ^ DEMO_KEY_TAIL[1],
    DEMO_SEAL_TAIL[2] ^ DEMO_KEY_TAIL[2],
    DEMO_SEAL_TAIL[3] ^ DEMO_KEY_TAIL[3],
];

/// Header offsets of the seal fields.
const CRC_LEN: usize = 0x82;
const MASK: usize = 0x8c;
const RANGE_FLAG: usize = 0x90;
const RANGE_COUNT: usize = 0x92;
const RANGE_TABLE: usize = 0x93;
const SEAL_LEN: usize = 0xab;
const SEAL: usize = 0xac;
const CRC: usize = 0xfc;
/// The header record ends here; a sealed image is at least this long.
pub(crate) const HEADER_END: usize = 0x102;

/// Why a cell could not be sealed.
#[derive(Debug, PartialEq, Eq)]
pub enum SealError {
    /// The image is shorter than the header record.
    TooShort,
    /// The block header range is empty, reversed, inside the header or past the end.
    BadRange,
}

/// Recompute the check byte of a 16-byte card identifier.
///
/// An SD card reports a 16-byte identifier whose last byte is a CRC-7 check byte (poly
/// `0x09`) over the first 15, shifted left one bit with the low bit set. The chart engine
/// recomputes that byte from the first 15 before it uses the identifier as a key, so a
/// chart bound to a card must use the same recomputed value. This lets a caller pass the
/// identifier exactly as the operating system reports it (`--seal-cid`) without adjusting
/// the last byte by hand; it is pure arithmetic over the bytes given and reads nothing else.
pub fn normalize_id(id: &[u8; 16]) -> [u8; 16] {
    let mut crc: u8 = 0;
    for &v in &id[..15] {
        for j in 0u32..8 {
            crc = crc.wrapping_shl(1);
            if (crc ^ v.wrapping_shl(j)) & 0x80 != 0 {
                crc ^= 0x09;
            }
        }
    }
    let mut out = *id;
    out[15] = crc.wrapping_shl(1) | 1;
    out
}

/// The derived working key S = K XOR C: the chart key `key` XORed with the repeated mix `mix`.
/// The defaults are [`KEY`] and [`MIX`].
pub fn derived_key(key: &[u8], mix: &[u8; 4]) -> Vec<u8> {
    key.iter()
        .enumerate()
        .map(|(i, b)| b ^ mix[i % 4])
        .collect()
}

/// E_k(data) in place: Blowfish with little-endian words over every whole 8-byte
/// block; a final partial block stays unchanged. The key must be 4..=56 bytes long.
pub(crate) fn encrypt(key: &[u8], data: &mut [u8]) {
    let cipher = BlowfishLE::new_from_slice(key).expect("Blowfish key of 4..56 bytes");
    for chunk in data.chunks_exact_mut(8) {
        let mut block = Block::<BlowfishLE>::try_from(&*chunk).expect("8-byte block");
        cipher.encrypt_block(&mut block);
        chunk.copy_from_slice(&block);
    }
}

/// The seal: E_S(S) for the derived key S of `key` and `mix`.
pub fn signature(key: &[u8], mix: &[u8; 4]) -> Vec<u8> {
    let s = derived_key(key, mix);
    let mut sig = s.clone();
    encrypt(&s, &mut sig);
    sig
}

/// The seal that a chart file holds, read from the start of the file; `None` if there is none.
pub(crate) fn stored(head: &[u8]) -> Option<&[u8]> {
    let n = usize::from(*head.get(SEAL_LEN)?);
    if n == 0 || SEAL + n > CRC {
        return None;
    }
    head.get(SEAL..SEAL + n)
}

/// CRC-32 as zlib computes it: reflected, polynomial 0xedb88320, init and final XOR 0xffffffff.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Seal an unsealed cell image in place with the constant key.
/// `first` and `last` delimit the block header range (inclusive); `mask` is the header XOR
/// mask (the converter writes 0).
pub fn seal(img: &mut [u8], first: usize, last: usize, mask: u32) -> Result<(), SealError> {
    seal_with(img, first, last, mask, &KEY, &MIX)
}

/// [`seal`] with an explicit chart key and mix constant (the program supplies them from
/// `--seal-key` / `--seal-mix`; a wrong mix is also used in negative tests).
pub fn seal_with(
    img: &mut [u8],
    first: usize,
    last: usize,
    mask: u32,
    key: &[u8],
    mix: &[u8; 4],
) -> Result<(), SealError> {
    if img.len() < HEADER_END {
        return Err(SealError::TooShort);
    }
    if first < HEADER_END || last < first || last >= img.len() {
        return Err(SealError::BadRange);
    }
    let range = |v: usize| u32::try_from(v).map_err(|_| SealError::BadRange);
    let (a, b) = (range(first)?, range(last)?);
    let s = derived_key(key, mix);
    put_u16(img, CRC_LEN, 0x007c);
    put_u32(img, MASK, mask);
    put_u16(img, RANGE_FLAG, 0x0040);
    img[RANGE_COUNT] = 1;
    put_u32(img, RANGE_TABLE, a ^ mask);
    put_u32(img, RANGE_TABLE + 4, b ^ mask);
    img[SEAL_LEN] = s.len() as u8;
    img[SEAL..SEAL + s.len()].copy_from_slice(&signature(key, mix));
    encrypt(&s, &mut img[first..=last]);
    let crc = crc32(&img[CRC_LEN..CRC]);
    put_u32(img, CRC, crc);
    Ok(())
}

fn put_u16(img: &mut [u8], at: usize, v: u16) {
    img[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

fn put_u32(img: &mut [u8], at: usize, v: u32) {
    img[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn blowfish_known_answers() {
        // the published vectors with little-endian words
        for (key, plain, cipher) in [
            ("0000000000000000", "0000000000000000", "4597f94e78dd9861"),
            ("fedcba9876543210", "67452301efcdab89", "0fabce0a8da2a0c6"),
        ] {
            let mut block = hex(plain);
            encrypt(&hex(key), &mut block);
            assert_eq!(block, hex(cipher), "key {key}");
        }
    }

    #[test]
    fn partial_block_is_copied() {
        let mut data = *b"0123456789";
        encrypt(&derived_key(&KEY, &MIX), &mut data);
        assert_eq!(&data[8..], b"89");
        assert_ne!(&data[..8], b"01234567");
    }

    #[test]
    fn seal_value() {
        assert_eq!(
            signature(&KEY, &MIX),
            hex("d59e1582470ff4f4d59e1582470ff4f4ca22043b")
        );
    }

    #[test]
    fn default_mix_is_derived_from_the_demo_constants() {
        // C = S_tail XOR K_tail = ca22043b XOR 30303030 = fa12340b, no literal of its own
        assert_eq!(MIX, [0xfa, 0x12, 0x34, 0x0b]);
        // the derived key's tail equals the demo seal tail observable in the clear
        assert_eq!(derived_key(&KEY, &MIX)[16..], DEMO_SEAL_TAIL);
    }

    #[test]
    fn crc_matches_zlib() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn normalize_id_recomputes_only_the_check_byte() {
        // last byte given here (0x10) is wrong on purpose; it is recomputed to 0x43,
        // the first 15 bytes are left untouched
        let raw = [
            0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
            0xff, 0x10,
        ];
        let got = normalize_id(&raw);
        assert_eq!(&got[..15], &raw[..15]);
        assert_eq!(got[15], 0x43);
        // idempotent: a value whose check byte is already right is unchanged
        assert_eq!(normalize_id(&got), got);
    }

    #[test]
    fn bad_input_is_refused() {
        let mut short = vec![0u8; 0x101];
        assert_eq!(seal(&mut short, 0x200, 0x210, 0), Err(SealError::TooShort));
        let mut img = vec![0u8; 0x300];
        assert_eq!(seal(&mut img, 0x50, 0x210, 0), Err(SealError::BadRange));
        assert_eq!(seal(&mut img, 0x220, 0x210, 0), Err(SealError::BadRange));
        assert_eq!(seal(&mut img, 0x200, 0x300, 0), Err(SealError::BadRange));
    }
}
