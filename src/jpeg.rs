// SPDX-License-Identifier: AGPL-3.0-or-later
//! A baseline JPEG encoder for the picture tiles: 4:2:0, the standard tables, integers only.
//!
//! It follows the algorithms of the IJG library step by step (colour conversion with 16-bit
//! fractions, the accurate integer DCT, rounding division), so a tile has the same bytes as one
//! that library writes: the plainest form there is, which every decoder reads.

/// The quantisation tables of the standard (K.1, K.2), row by row.
const LUMA_Q: [u16; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113,
    92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];
const CHROMA_Q: [u16; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];
const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// A Huffman table as the file holds it: the number of codes of each length, the symbols.
struct Spec {
    counts: [u8; 16],
    symbols: &'static [u8],
}

const DC_SYMBOLS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const LUMA_DC: Spec = Spec {
    counts: [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0],
    symbols: &DC_SYMBOLS,
};
const CHROMA_DC: Spec = Spec {
    counts: [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0],
    symbols: &DC_SYMBOLS,
};
const LUMA_AC: Spec = Spec {
    counts: [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d],
    symbols: &[
        0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61,
        0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52,
        0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25,
        0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45,
        0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64,
        0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83,
        0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99,
        0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6,
        0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3,
        0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8,
        0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
    ],
};
const CHROMA_AC: Spec = Spec {
    counts: [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77],
    symbols: &[
        0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61,
        0x71, 0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33,
        0x52, 0xf0, 0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18,
        0x19, 0x1a, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44,
        0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63,
        0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a,
        0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97,
        0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4,
        0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca,
        0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7,
        0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
    ],
};

/// symbol -> (code, number of bits)
type Codes = [(u32, u32); 256];

fn codes(s: &Spec) -> Codes {
    let mut out = [(0, 0); 256];
    let (mut code, mut k) = (0u32, 0);
    for (len, n) in s.counts.iter().enumerate() {
        for _ in 0..*n {
            out[usize::from(s.symbols[k])] = (code, len as u32 + 1);
            code += 1;
            k += 1;
        }
        code <<= 1;
    }
    out
}

struct Bits {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl Bits {
    fn put(&mut self, v: u32, n: u32) {
        self.acc = self.acc << n | u64::from(v);
        self.n += n;
        while self.n >= 8 {
            self.n -= 8;
            let b = (self.acc >> self.n) as u8;
            self.out.push(b);
            if b == 0xff {
                self.out.push(0);
            }
        }
        self.acc &= (1 << self.n) - 1;
    }
}

/// One plane of samples, its size a multiple of 8.
struct Plane {
    w: usize,
    data: Vec<u8>,
}

/// The forward DCT (scaled by 8) of an 8 x 8 block of samples.
fn dct(b: &mut [i32; 64]) {
    const BITS: i32 = 13;
    const PASS1: i32 = 2;
    fn one(d: &mut [i32; 64], at: usize, step: usize, first: bool) {
        let v = |k: usize| d[at + k * step];
        let (t0, t7) = (v(0) + v(7), v(0) - v(7));
        let (t1, t6) = (v(1) + v(6), v(1) - v(6));
        let (t2, t5) = (v(2) + v(5), v(2) - v(5));
        let (t3, t4) = (v(3) + v(4), v(3) - v(4));
        let (t10, t13) = (t0 + t3, t0 - t3);
        let (t11, t12) = (t1 + t2, t1 - t2);
        let round = |x: i32, n: i32| (x + (1 << (n - 1))) >> n;
        let n = if first { BITS - PASS1 } else { BITS + PASS1 };
        let even = |x: i32| if first { x << PASS1 } else { round(x, PASS1) };
        let z1 = (t12 + t13) * 4433;
        let mut r = [0; 8];
        r[0] = even(t10 + t11);
        r[4] = even(t10 - t11);
        r[2] = round(z1 + t13 * 6270, n);
        r[6] = round(z1 - t12 * 15137, n);
        let (z1, z2, z3, z4) = (t4 + t7, t5 + t6, t4 + t6, t5 + t7);
        let z5 = (z3 + z4) * 9633;
        let (z1, z2) = (-z1 * 7373, -z2 * 20995);
        let (z3, z4) = (-z3 * 16069 + z5, -z4 * 3196 + z5);
        r[7] = round(t4 * 2446 + z1 + z3, n);
        r[5] = round(t5 * 16819 + z2 + z4, n);
        r[3] = round(t6 * 25172 + z2 + z3, n);
        r[1] = round(t7 * 12299 + z1 + z4, n);
        for (k, v) in r.into_iter().enumerate() {
            d[at + k * step] = v;
        }
    }
    for k in 0..8 {
        one(b, 8 * k, 1, true);
    }
    for k in 0..8 {
        one(b, k, 8, false);
    }
}

/// The quantised coefficients of the block `(bx, by)` of a plane, row by row.
fn block(p: &Plane, bx: usize, by: usize, q: &[u16; 64]) -> [i32; 64] {
    let mut b = [0i32; 64];
    for y in 0..8 {
        let at = (by * 8 + y) * p.w + bx * 8;
        for (o, v) in b[y * 8..y * 8 + 8].iter_mut().zip(&p.data[at..at + 8]) {
            *o = i32::from(*v) - 128;
        }
    }
    dct(&mut b);
    for (v, q) in b.iter_mut().zip(q) {
        let d = i32::from(*q) << 3;
        let m = (v.abs() + d / 2) / d;
        *v = if *v < 0 { -m } else { m };
    }
    b
}

fn size_of(v: i32) -> u32 {
    32 - v.unsigned_abs().leading_zeros()
}

/// The bits of a value of `n` bits: negative ones in one's complement.
fn bits_of(v: i32, n: u32) -> u32 {
    (if v < 0 { v - 1 } else { v }) as u32 & ((1u32 << n) - 1)
}

fn entropy(out: &mut Bits, b: &[i32; 64], last: &mut i32, dc: &Codes, ac: &Codes) {
    let d = b[0] - *last;
    *last = b[0];
    let n = size_of(d);
    out.put(dc[n as usize].0, dc[n as usize].1);
    if n > 0 {
        out.put(bits_of(d, n), n);
    }
    let mut run = 0;
    for &at in &ZIGZAG[1..] {
        let v = b[at];
        if v == 0 {
            run += 1;
            continue;
        }
        while run > 15 {
            out.put(ac[0xf0].0, ac[0xf0].1);
            run -= 16;
        }
        let n = size_of(v);
        let c = ac[run << 4 | n as usize];
        out.put(c.0, c.1);
        out.put(bits_of(v, n), n);
        run = 0;
    }
    if run > 0 {
        out.put(ac[0].0, ac[0].1);
    }
}

/// Y, Cb, Cr of the picture; chroma halved both ways.  The rims are filled up with the last
/// column and row.
fn planes(rgb: &[u8], w: usize, h: usize) -> [Plane; 3] {
    let (lw, lh) = (w.next_multiple_of(8), h.next_multiple_of(8));
    let (cw, ch) = (
        w.div_ceil(2).next_multiple_of(8),
        h.div_ceil(2).next_multiple_of(8),
    );
    // full size, each row filled up to the width that halves to cw
    let fw = lw.max(2 * cw);
    let mut full = [vec![0u8; fw * h], vec![0u8; fw * h], vec![0u8; fw * h]];
    for y in 0..h {
        for x in 0..fw {
            let at = 3 * (y * w + x.min(w - 1));
            let (r, g, b) = (
                i32::from(rgb[at]),
                i32::from(rgb[at + 1]),
                i32::from(rgb[at + 2]),
            );
            let mid = (128 << 16) + 32767;
            full[0][y * fw + x] = ((19595 * r + 38470 * g + 7471 * b + 32768) >> 16) as u8;
            full[1][y * fw + x] = ((-11058 * r - 21710 * g + 32768 * b + mid) >> 16) as u8;
            full[2][y * fw + x] = ((32768 * r - 27439 * g - 5329 * b + mid) >> 16) as u8;
        }
    }
    let mut luma = Vec::with_capacity(lw * lh);
    for y in 0..lh {
        let at = y.min(h - 1) * fw;
        luma.extend_from_slice(&full[0][at..at + lw]);
    }
    let half = |p: &[u8]| {
        let mut out = Vec::with_capacity(cw * ch);
        for y in 0..h.div_ceil(2) {
            let (a, b) = (2 * y * fw, (2 * y + 1).min(h - 1) * fw);
            for x in 0..cw {
                let s: u32 = [a + 2 * x, a + 2 * x + 1, b + 2 * x, b + 2 * x + 1]
                    .iter()
                    .map(|&i| u32::from(p[i]))
                    .sum();
                out.push(((s + 1 + (x as u32 & 1)) >> 2) as u8);
            }
        }
        let last = out[out.len() - cw..].to_vec();
        while out.len() < cw * ch {
            out.extend_from_slice(&last);
        }
        Plane { w: cw, data: out }
    };
    let (cb, cr) = (half(&full[1]), half(&full[2]));
    [Plane { w: lw, data: luma }, cb, cr]
}

/// The JPEG file of a picture of `w` x `h` pixels (3 bytes each), `quality` 1 to 100.
pub fn encode(rgb: &[u8], w: usize, h: usize, quality: u32) -> Vec<u8> {
    assert!(w > 0 && h > 0 && w <= 65500 && h <= 65500 && rgb.len() == 3 * w * h);
    let quality = quality.clamp(1, 100);
    let scale = if quality < 50 {
        5000 / quality
    } else {
        200 - 2 * quality
    };
    let table =
        |base: &[u16; 64]| base.map(|v| ((u32::from(v) * scale + 50) / 100).clamp(1, 255) as u16);
    let tables = [table(&LUMA_Q), table(&CHROMA_Q)];
    let mut out = b"\xff\xd8\xff\xe0\0\x10JFIF\0\x01\x01\0\0\x01\0\x01\0\0".to_vec();
    for (id, q) in tables.iter().enumerate() {
        out.extend([0xff, 0xdb, 0, 67, id as u8]);
        out.extend(ZIGZAG.iter().map(|&i| q[i] as u8));
    }
    out.extend([0xff, 0xc0, 0, 17, 8]);
    out.extend((h as u16).to_be_bytes());
    out.extend((w as u16).to_be_bytes());
    out.extend([3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
    for (id, s) in [
        (0x00, &LUMA_DC),
        (0x10, &LUMA_AC),
        (0x01, &CHROMA_DC),
        (0x11, &CHROMA_AC),
    ] {
        out.extend([0xff, 0xc4]);
        out.extend((19 + s.symbols.len() as u16).to_be_bytes());
        out.push(id);
        out.extend(s.counts);
        out.extend(s.symbols);
    }
    out.extend([0xff, 0xda, 0, 12, 3, 1, 0, 2, 0x11, 3, 0x11, 0, 63, 0]);

    let codes = [
        (codes(&LUMA_DC), codes(&LUMA_AC)),
        (codes(&CHROMA_DC), codes(&CHROMA_AC)),
    ];
    let p = planes(rgb, w, h);
    let (bw, bh) = (w.div_ceil(8), h.div_ceil(8));
    let mut bits = Bits { out, acc: 0, n: 0 };
    let mut last = [0i32; 3];
    for my in 0..h.div_ceil(16) {
        for mx in 0..w.div_ceil(16) {
            // a block beyond the picture is flat, as bright as the one before it
            let mut before = 0;
            for (bx, by) in [
                (2 * mx, 2 * my),
                (2 * mx + 1, 2 * my),
                (2 * mx, 2 * my + 1),
                (2 * mx + 1, 2 * my + 1),
            ] {
                let b = if bx < bw && by < bh {
                    block(&p[0], bx, by, &tables[0])
                } else {
                    let mut flat = [0; 64];
                    flat[0] = before;
                    flat
                };
                before = b[0];
                entropy(&mut bits, &b, &mut last[0], &codes[0].0, &codes[0].1);
            }
            for c in 1..3 {
                let b = block(&p[c], mx, my, &tables[1]);
                entropy(&mut bits, &b, &mut last[c], &codes[1].0, &codes[1].1);
            }
        }
    }
    if bits.n > 0 {
        let n = 8 - bits.n;
        bits.put((1 << n) - 1, n);
    }
    let mut out = bits.out;
    out.extend([0xff, 0xd9]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (width, height, CRC-32 of the file) as the IJG library (libjpeg-turbo 2.1, quality 70) writes
    /// the picture of `picture`.
    const KNOWN: [(usize, usize, u32); 6] = [
        (256, 256, 0x181f5049),
        (16, 16, 0x581afb7c),
        (1, 1, 0x90cd1c0a),
        (37, 50, 0xc3644981),
        (200, 9, 0xba5b290d),
        (41, 255, 0x8e40b69b),
    ];

    fn picture(w: usize, h: usize) -> Vec<u8> {
        let mut v = 1u32;
        (0..w * h * 3)
            .map(|i| {
                v = v.wrapping_mul(1_103_515_245).wrapping_add(12345);
                let smooth = (i / 3 % w + 2 * (i / 3 / w) + 40 * (i % 3)) as u32;
                // flat, fine and hard places
                (smooth + (v >> 16) % (1 + smooth % 90)) as u8
            })
            .collect()
    }

    #[test]
    fn the_bytes_of_the_ijg_library() {
        for (w, h, crc) in KNOWN {
            let got = encode(&picture(w, h), w, h, 70);
            assert_eq!(crate::seal::crc32(&got), crc, "{w} x {h}");
        }
    }
}
