// SPDX-License-Identifier: AGPL-3.0-or-later
//! The validity of the charts of a card: `eligibility.xml` and `config.xml` in the card root.
//!
//! Charts get old.  A plotter reads from `eligibility.xml` until when the charts of a card are
//! valid.  While they are, it offers its depth options (shallow water, depth range); afterwards
//! it asks for an update.  The file is made for ONE SD card: it is encrypted with the id the card
//! itself reports, so it says nothing about a copy on another card.  The charts do not depend on it.
//!
//! `config.xml` names who made the charts; a plotter that finds none writes one with the name of
//! its own chart vendor.

use blowfish::cipher::{Block, BlockCipherEncrypt, KeyInit};
use blowfish::Blowfish;
use std::path::{Path, PathBuf};

pub const VALIDITY: &str = "eligibility.xml";
pub const CONFIG: &str = "config.xml";
/// The tag of a card without a file nTag.txt; a plotter does not compare it.
const NO_TAG: &str = "00000000000000";
/// The start of the validity: any day before the first use.
const START: &str = "2021-01-01";

/// What the validity file says.
pub struct Validity<'a> {
    /// the id of the SD card, its check byte computed (`seal::normalize_id`)
    pub id: [u8; 16],
    pub tag: &'a str,
    pub title: &'a str,
    /// the last day, YYYY-MM-DD
    pub until: &'a str,
}

fn escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            c => out.push(c),
        }
    }
    out
}

/// The bytes of the validity file.
pub fn validity_file(v: &Validity) -> Vec<u8> {
    let mut data = format!(
        "<encrypted_block><card><ntag>{}</ntag><chart_group>Converted charts</chart_group>\
         <chart_code>CONVERTED</chart_code><chart_title>{}</chart_title>\
         <chart_release>1.0</chart_release><valid_for_plotter_synch>true</valid_for_plotter_synch>\
         <valid_for_plotter_biz>true</valid_for_plotter_biz><blacklisted>false</blacklisted>\
         <production_date>{START}</production_date><expiration_date>{}</expiration_date>\
         <activation_date>{START}</activation_date><regions></regions></card></encrypted_block>\n",
        escape(v.tag),
        escape(v.title),
        v.until
    )
    .into_bytes();
    data.resize(data.len().next_multiple_of(8), 0);
    let cipher = <Blowfish>::new_from_slice(&v.id).expect("a key of 16 bytes");
    for chunk in data.chunks_exact_mut(8) {
        let mut block = Block::<Blowfish>::try_from(&*chunk).expect("8-byte block");
        cipher.encrypt_block(&mut block);
        chunk.copy_from_slice(&block);
    }
    data
}

/// The bytes of the config file.
pub fn config_file(vendor: &str) -> Vec<u8> {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\" ?>\r\n<configuration>\r\n    \
         <version>2</version>\r\n    <vendorName>{}</vendorName>\r\n</configuration>\r\n",
        escape(vendor)
    )
    .into_bytes()
}

/// The tag in nTag.txt of the card `out`, if there is one.
pub fn tag_of(out: &Path) -> String {
    let text = std::fs::read(out.join("nTag.txt")).unwrap_or_default();
    let line: Vec<u8> = text.into_iter().take_while(|b| *b != b'\r').collect();
    match String::from_utf8(line) {
        Ok(s) if !s.trim().is_empty() && s.is_ascii() => s.trim().to_string(),
        _ => NO_TAG.to_string(),
    }
}

/// The ids of the SD cards in the readers of this computer (Linux; a USB reader reports none).
fn ids_in_readers(sys_block: &Path) -> Vec<String> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(sys_block)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("mmcblk"))
        .map(|e| e.path())
        .collect();
    dirs.sort();
    let mut out: Vec<String> = Vec::new();
    for d in dirs {
        if let Ok(v) = std::fs::read_to_string(d.join("device/cid")) {
            let v = v.trim().to_string();
            if v.len() == 32 && !out.contains(&v) {
                out.push(v);
            }
        }
    }
    out
}

/// Is the directory `p` on an SD card, a USB stick or another medium one can pull out (Linux)?
/// `sys`: /sys/dev/block.
#[cfg(unix)]
pub fn is_removable(p: &Path, sys: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(m) = std::fs::metadata(p) else {
        return false;
    };
    // the usual split of a Linux device number
    let dev = m.dev();
    let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
    let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
    let Ok(node) = sys.join(format!("{major}:{minor}")).canonicalize() else {
        return false;
    };
    // a partition lies in the folder of its disk; a built-in reader's card is "mmcblk" and SD
    let read = |f: &Path| std::fs::read_to_string(f).unwrap_or_default();
    node.ancestors().take(2).any(|d| {
        read(&d.join("removable")).trim() == "1" || read(&d.join("device/type")).trim() == "SD"
    })
}

#[cfg(not(unix))]
pub fn is_removable(_: &Path, _: &Path) -> bool {
    false
}

/// The text of `--card-id auto`: the id of the only SD card in a reader.
pub fn read_id(sys_block: &Path) -> Result<String, String> {
    let ids = ids_in_readers(sys_block);
    match ids.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err(
            "--card-id auto: no SD card found. It works on Linux with a built-in SD card reader; \
             USB readers do not tell the id. Otherwise give the id: --card-id HEX"
                .into(),
        ),
        _ => Err(format!(
            "--card-id auto: {} SD cards found; leave only one in, or give the id: --card-id HEX",
            ids.len()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_needs_exactly_one_card() {
        let d = std::env::temp_dir().join(format!("enc2nvx-ids-{}", std::process::id()));
        let add = |name: &str, id: &str| {
            std::fs::create_dir_all(d.join(name).join("device")).unwrap();
            std::fs::write(d.join(name).join("device/cid"), format!("{id}\n")).unwrap();
        };
        assert!(read_id(&d).unwrap_err().contains("no SD card"));
        add("sda", &"9".repeat(32));
        add("mmcblk0", &"a".repeat(32));
        assert_eq!(read_id(&d), Ok("a".repeat(32)));
        add("mmcblk1", &"b".repeat(32));
        assert!(read_id(&d).unwrap_err().contains("2 SD cards"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn texts_are_escaped() {
        assert_eq!(escape("a<b>&\"c'"), "a&lt;b&gt;&amp;&quot;c&#x27;");
        assert!(String::from_utf8(config_file("K & S"))
            .unwrap()
            .contains("K &amp; S"));
    }
}
