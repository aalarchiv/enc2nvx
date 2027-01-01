#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# The quality gate of enc2nvx: format, lints, tests, dependency and license policy.
set -eu
cd "$(dirname "$0")/.."
# a release tag must name the version in Cargo.toml
cargo_version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
tag=$(git tag --points-at HEAD --list 'v[0-9]*')
if [ -n "$tag" ] && [ "$tag" != "v$cargo_version" ]; then
	echo "CHECK FAILED: tag $tag, but Cargo.toml has version $cargo_version" >&2
	exit 1
fi
if ! grep -qx "pkgver=$cargo_version" packaging/arch/PKGBUILD; then
	echo "CHECK FAILED: packaging/arch/PKGBUILD has another version than Cargo.toml ($cargo_version)" >&2
	exit 1
fi
if ! grep -qF "This README describes version $cargo_version." README.md; then
	echo "CHECK FAILED: README.md describes another version than Cargo.toml ($cargo_version)" >&2
	exit 1
fi
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --quiet
tests/smoke.sh
cargo deny --all-features check
echo "CHECK PASSED"
