// SPDX-License-Identifier: AGPL-3.0-or-later
//! Sets ENC2NVX_VERSION, the version the program shows and writes into its reports, from
//! `git describe`: 0.2.0 (built from the tag v0.2.0), 0.2.0-3-g1a2b3c4 (three commits
//! later), with -dirty if tracked files were changed. If the nearest tag is not the version in
//! Cargo.toml (a clone without the newer tags, or a new version not tagged yet), the tag says
//! nothing: then it is the version in Cargo.toml and the revision, 0.2.0-g1a2b3c4. Without the
//! git repository, for example from a source archive, it is that version with +nogit.

use std::path::Path;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        // only read: do not rewrite .git/index, which would cause the next rebuild
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    (out.status.success()).then(|| text.trim_end().to_string())
}

fn describe() -> Option<String> {
    // an archive unpacked inside another repository must not get the version of that one
    if !git(&["rev-parse", "--show-prefix"])?.is_empty() {
        return None;
    }
    let version = git(&[
        "describe", "--tags", "--match", "v[0-9]*", "--always", "--dirty",
    ])?;
    // run again after a commit, a checkout, a new tag or a change of a tracked file
    for name in ["HEAD", "index", "logs/HEAD", "packed-refs", "refs/tags"] {
        if let Some(path) = git(&["rev-parse", "--git-path", name]) {
            if Path::new(&path).exists() {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    }
    for path in git(&["ls-files"])?.lines() {
        println!("cargo:rerun-if-changed={path}");
    }
    let cargo = env!("CARGO_PKG_VERSION");
    if let Some(rest) = version
        .strip_prefix('v')
        .and_then(|v| v.strip_prefix(cargo))
    {
        // "", "-dirty" or "-3-g1a2b3c4", but not the "0" of 0.2.00 or the "-rc1" of another tag
        let tag = git(&["describe", "--tags", "--match", "v[0-9]*", "--abbrev=0"])?;
        if tag.strip_prefix('v') == Some(cargo) {
            return Some(format!("{cargo}{rest}"));
        }
    }
    let revision = git(&["describe", "--always", "--dirty", "--exclude", "*"])?;
    Some(format!("{cargo}-g{revision}"))
}

fn main() {
    let version = describe().unwrap_or_else(|| format!("{}+nogit", env!("CARGO_PKG_VERSION")));
    println!("cargo:rustc-env=ENC2NVX_VERSION={version}");
}
