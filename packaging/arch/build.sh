#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Builds, tests and installs the Arch package of the commit checked out here in a container (needs
# docker and 5 GB on the disk). The package is in dist/. On Arch Linux itself use makepkg.
set -eu
cd "$(dirname "$0")/../.."
docker run --rm -v "$PWD:/src:ro" -e CARGO_BUILD_JOBS -e RELEASE -e MAKEFLAGS archlinux:base-devel sh -eu -c '
	pacman -Syu --noconfirm --needed cargo cmake git python sqlite namcap >&2
	useradd -m build
	git config --system --add safe.directory "*"
	install -d -o build /pkg
	# the commit instead of the tag, which may not exist yet
	sed "s|^source=.*|source=(\"enc2nvx::git+file:///src\")|" /src/packaging/arch/PKGBUILD >/pkg/PKGBUILD
	cd /pkg
	su build -c "makepkg --noconfirm" >&2
	pacman -U --noconfirm enc2nvx-*.pkg.tar.zst >&2
	namcap enc2nvx-*.pkg.tar.zst >&2
	cd /src
	ENC2NVX=/usr/bin/enc2nvx tests/smoke.sh >&2
	cd /pkg
	tar -cf - enc2nvx-*.pkg.tar.zst' >arch.tar
mkdir -p dist
tar -C dist -xf arch.tar
rm arch.tar
ls -l dist
