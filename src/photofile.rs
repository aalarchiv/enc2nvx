// SPDX-License-Identifier: AGPL-3.0-or-later
//! The files of a picture layer: the pictures (`.TPG`), the index that says which picture covers
//! which area (`.ap`, next to a chart file of the same name), and the key file (`.ck`).
//!
//! All three are sealed like the charts (see [`crate::seal`]), here always with the public demo
//! key, twenty ASCII `0`: pictures are tied to no SD card.

use crate::jpeg;
use crate::photogrid::{Photo, TILE};
use crate::seal::{self, KEY, MIX};

/// Quality of the JPEG tiles.
const QUALITY: u32 = 70;
/// The brightest value of a picture: another way of drawing takes pure white for a hole.
const BRIGHTEST: u8 = 240;

fn u32s(out: &mut Vec<u8>, v: &[u32]) {
    v.iter().for_each(|v| out.extend(v.to_le_bytes()));
}

/// The bytes of a picture file; `rgb`: `w` x `h` pixels of 3 bytes from the top left.
pub fn picture(rgb: &[u8], w: usize, h: usize) -> Vec<u8> {
    let (cols, rows) = (w.div_ceil(TILE), h.div_ceil(TILE));
    let table = 0x34 + 24 * cols * rows;
    let mut head = b"TPG123a0".to_vec();
    let size = [TILE, 3, QUALITY as usize, w, h, cols, rows, 0x34, 0, 10];
    u32s(&mut head, &size.map(|v| v as u32));
    let mut entries = Vec::new();
    let mut body = Vec::new();
    for y in (0..h).step_by(TILE) {
        for x in (0..w).step_by(TILE) {
            let (tw, th) = (TILE.min(w - x), TILE.min(h - y));
            let mut tile = Vec::with_capacity(3 * tw * th);
            for r in y..y + th {
                let row = &rgb[3 * (r * w + x)..3 * (r * w + x + tw)];
                tile.extend(row.iter().map(|v| *v.min(&BRIGHTEST)));
            }
            // ten fixed bytes take the place of the first marker of the JPEG file
            let from = body.len();
            body.extend([0, 1, 1, 0, 0, 1, 0, 1, 0, 0]);
            body.extend_from_slice(&jpeg::encode(&tile, tw, th, QUALITY)[2..]);
            let v = [x, y, tw, th, table + from, body.len() - from];
            u32s(&mut entries, &v.map(|v| v as u32));
        }
    }
    u32s(&mut head, &[(table + body.len()) as u32]);
    head.extend(entries);
    let s = seal::derived_key(&KEY, &MIX);
    seal::encrypt(&s, &mut head);
    let mut out = vec![0x22, 20];
    // the mark of the key: the key itself, sealed
    let mut mark = KEY[..16].to_vec();
    seal::encrypt(&s, &mut mark);
    out.extend(mark);
    out.extend(&KEY[16..]);
    u32s(&mut out, &[0, table as u32, 0]);
    out.extend(head);
    out.extend(body);
    out
}

/// The bytes of the key file that opens the pictures on any SD card.
pub fn key_file() -> Vec<u8> {
    let s = seal::derived_key(&KEY, &MIX);
    let mut out = vec![0xffu8; 0x62];
    out[0..2].copy_from_slice(&(20u16 + 0x60).to_le_bytes());
    out[6..10].copy_from_slice(&1u32.to_le_bytes());
    out[0x0a..0x0c].copy_from_slice(&0x40u16.to_le_bytes());
    out[0x0c] = 20;
    let mut key = KEY.to_vec();
    seal::encrypt(&s, &mut key);
    out[0x0d..0x0d + 20].copy_from_slice(&key);
    let crc = seal::crc32(&out[..0x5e]);
    out[0x5e..0x62].copy_from_slice(&crc.to_le_bytes());
    out.extend(key);
    out
}

fn record(out: &mut Vec<u8>, tag: u16, value: &[u8]) {
    out.extend(tag.to_le_bytes());
    if tag & 0xc0 == 0 {
        out.push(value.len() as u8);
    } else {
        out.extend((value.len() as u16).to_le_bytes());
    }
    out.extend(value);
}

/// The records of numbered texts: each holds texts of consecutive numbers, about 200 bytes.
fn texts(all: &[(u16, &str)]) -> Vec<u8> {
    fn flush(out: &mut Vec<u8>, cur: &mut Vec<u8>, ids: (u16, u16)) {
        if cur.is_empty() {
            return;
        }
        let mut v = [ids.0.to_le_bytes(), ids.1.to_le_bytes()].concat();
        v.append(cur);
        record(out, if v.len() < 256 { 0x8030 } else { 0x8070 }, &v);
    }
    let (mut out, mut cur, mut ids) = (Vec::new(), Vec::new(), (0, 0));
    for (id, text) in all {
        let text: Vec<u8> = text
            .chars()
            .map(|c| u8::try_from(c as u32).unwrap_or(b'?'))
            .collect();
        if cur.is_empty() || ids.1 + 1 != *id || 8 + cur.len() + text.len() > 200 {
            flush(&mut out, &mut cur, ids);
            ids.0 = *id;
        }
        ids.1 = *id;
        cur.extend(id.to_le_bytes());
        cur.extend((text.len() as u16).to_le_bytes());
        cur.extend(text);
    }
    flush(&mut out, &mut cur, ids);
    out
}

/// So many pictures fit into one index.
pub const MAX_PHOTOS: usize = 0xffff - 20;

/// The bytes of the index with the base name `name`.  `up`: put before the name of every picture
/// (an index in a folder below the charts names the pictures beside them).  `day`: YYYYMMDD.
pub fn index(photos: &[Photo], name: &str, up: &str, day: &str) -> Vec<u8> {
    const START: usize = 0x102;
    const AREA: i32 = 10;
    const SCALE: i32 = 19;
    assert!(!photos.is_empty() && photos.len() <= MAX_PHOTOS && day.len() == 8);
    let min = |f: fn(&Photo) -> i64| photos.iter().map(f).min().unwrap_or(0) as i32;
    let max = |f: fn(&Photo) -> i64| photos.iter().map(f).max().unwrap_or(0) as i32;
    let extent = [min(|p| p.x0), min(|p| p.y0), max(|p| p.x1), max(|p| p.y1)];

    let code: String = name.chars().take(8).collect();
    let mut named = vec![
        (9, code.as_str()),
        (10, name),
        (11, "own imagery"),
        (12, "private use"),
        (19, "1"),
    ];
    named.extend((20..).zip(photos.iter().map(|p| p.stem.as_str())));
    let strings = texts(&named);
    let mut records = Vec::new();
    for (k, p) in photos.iter().enumerate() {
        let file = format!("{up}{}.TPG", p.stem);
        let mut v = Vec::new();
        let level = p.level as i32;
        for n in [
            20 + k as i32,
            p.x0 as i32,
            p.y0 as i32,
            p.x1 as i32,
            p.y1 as i32,
            AREA,
            p.width as i32,
            p.height as i32,
            SCALE,
            level,
            level,
        ] {
            v.extend(n.to_le_bytes());
        }
        v.extend([0; 9]);
        v.push(file.len() as u8);
        v.extend(file.as_bytes());
        record(&mut records, 0x8011, &v);
    }

    let mut end = Vec::new();
    record(&mut end, 0x8000, &[0xff; 4]);
    let mut front = Vec::new();
    let mut lang = b"EN\0".to_vec();
    lang.extend((START as u32 + 7 + 10 + 7).to_le_bytes());
    let mut lang_record = Vec::new();
    record(&mut lang_record, 0x8005, &lang);
    lang_record.extend(&end);
    let start = START + 7 + lang_record.len() + strings.len() + end.len();
    record(&mut front, 0x8004, &(start as u32).to_le_bytes());
    front.extend(lang_record);
    front.extend(strings);
    front.extend(&end);

    // one node around everything; outside of it the search goes on behind the pictures
    let mut node = Vec::new();
    for n in [extent[0] - 1, extent[1] - 1, extent[2] + 1, extent[3] + 1] {
        node.extend(n.to_le_bytes());
    }
    node.extend(((start + 24 + records.len()) as u32).to_le_bytes());
    let mut block = Vec::new();
    record(&mut block, 0x8153, &node);
    block.extend(records);

    let size = start + block.len() + end.len();
    let mut h = vec![0xffu8; START];
    let mut put = |at: usize, v: &[u8]| h[at..at + v.len()].copy_from_slice(v);
    put(0, &0x8050u16.to_le_bytes());
    put(2, &0xfeu16.to_le_bytes());
    put(4, &0x1103_ef70u32.to_le_bytes());
    put(8, &[0]);
    put(9, &13u16.to_le_bytes());
    put(0x0b, &(size as u32).to_le_bytes());
    for (k, v) in [9u16, 10, 0x321, 1, 11, 12, 0x8001].iter().enumerate() {
        put(0x0f + 2 * k, &v.to_le_bytes());
    }
    let n = |r: std::ops::Range<usize>| day[r].parse::<u32>().unwrap_or(1);
    put(
        0x1d,
        format!("{}{:2}{:2}", &day[..4], n(4..6), n(6..8)).as_bytes(),
    );
    put(0x25, day.as_bytes());
    for (k, v) in extent.iter().enumerate() {
        put(0x2d + 4 * k, &v.to_le_bytes());
    }
    put(0x3d, &[0; 0x43]);
    for (k, v) in [11u16, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2].iter().enumerate() {
        put(0x3d + 2 * k, &v.to_le_bytes());
    }
    put(0x5a, &[6]);
    put(0x74, &[1]);
    put(0x7a, &[1]);
    put(0x80, &0u16.to_le_bytes());
    put(0x84, &0x5a6c_d89fu32.to_le_bytes());
    put(0x9b, &[0xff; 16]);
    put(0x100, &[0, 0]);
    let last = start + block.len() - 1;
    let mut out = h;
    out.extend(front);
    out.extend(block);
    out.extend(end);
    seal::seal(&mut out, start, last, 0).expect("the block lies behind the header");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::photogrid::{plan, to_world};

    #[test]
    fn files_have_the_known_bytes() {
        // CRC-32 of the files of an independent writer
        let w = to_world(&[10.9, 54.35, 11.1, 54.45]).unwrap();
        let p: Vec<Photo> = plan(&w, &[1, 2, 3, 4])
            .unwrap()
            .into_iter()
            .map(|s| s.photo)
            .collect();
        assert_eq!(seal::crc32(&key_file()), KEY_CRC);
        assert_eq!(
            seal::crc32(&index(&p, "DE521860", "", "20260102")),
            INDEX_CRC
        );
        let rgb: Vec<u8> = (0..300 * 270 * 3).map(|i| (i / 7 % 256) as u8).collect();
        assert_eq!(seal::crc32(&picture(&rgb, 300, 270)), PICTURE_CRC);
    }
    const KEY_CRC: u32 = 0x4cc22d48;
    const INDEX_CRC: u32 = 0x4ec14c31;
    const PICTURE_CRC: u32 = 0x676cbce6;
}
