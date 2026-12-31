#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Builds enc2nvx with GDAL and GEOS inside, tests that program and packs it into dist/:
#   Linux    enc2nvx-VERSION-linux-ARCH.tar.gz and enc2nvx_VERSION_ARCH.deb
#   Windows  enc2nvx-VERSION-windows-ARCH.zip  (in Git Bash)
#   macOS    enc2nvx-VERSION-macos-ARCH.tar.gz
# Needs cargo, cmake, a C++ compiler, the program sqlite3 and python3.
# For a release use scripts/package-linux.sh: the program then also runs on older systems.
set -eu
cd "$(dirname "$0")/.."
cargo test --release --locked --features bundled
cargo build --release --locked --features bundled
target=${CARGO_TARGET_DIR:-target}
arch=$(uname -m)
exe=
case $(uname -s) in
Linux) system=linux ;;
Darwin) system=macos ;;
*) system=windows exe=.exe ;;
esac
bin=$target/release/enc2nvx$exe
ENC2NVX=$bin tests/smoke.sh
version=$("$bin" --version | tr -d '\r' | cut -d ' ' -f 2)

name=enc2nvx-$version-$system-$arch
rm -rf "dist/$name"
mkdir -p "dist/$name"
cp "$bin" README.md COPYING "dist/$name/"
python3 scripts/licenses.py >"dist/$name/THIRD-PARTY.txt"
cat >"dist/$name/SOURCE.txt" <<END
Source code of this program: https://github.com/aalarchiv/enc2nvx
Version $version. scripts/package.sh builds this package from it. Cargo.lock names the exact versions
of the parts listed in THIRD-PARTY.txt; their source code is on https://crates.io.
END
if [ $system = windows ]; then
	(cd dist && rm -f "$name.zip" && 7z a -bso0 "$name.zip" "$name")
else
	tar -C dist -czf "dist/$name.tar.gz" "$name"
fi

if [ $system = linux ]; then
	debarch=$(dpkg --print-architecture)
	root=dist/deb
	doc=$root/usr/share/doc/enc2nvx
	rm -rf $root
	mkdir -p $root/DEBIAN $root/usr/bin $doc
	install -s -m 755 "$bin" $root/usr/bin/enc2nvx
	cp README.md COPYING "dist/$name/THIRD-PARTY.txt" "dist/$name/SOURCE.txt" $doc/
	gzip -9n $doc/THIRD-PARTY.txt
	cat >$doc/copyright <<-END
		enc2nvx is licensed under the AGPL-3.0-or-later, see COPYING in this folder.
		The libraries inside the program and their licenses are in THIRD-PARTY.txt.gz.
	END
	# a newer glibc than the one it was built with is always fine
	glibc=$(dpkg-query -W -f '${Version}' libc6 | cut -d - -f 1)
	cat >$root/DEBIAN/control <<-END
		Package: enc2nvx
		Version: $(echo "$version" | tr - +)
		Architecture: $debarch
		Maintainer: enc2nvx <https://github.com/aalarchiv/enc2nvx>
		Depends: libc6 (>= $glibc), libstdc++6
		Section: utils
		Priority: optional
		Homepage: https://github.com/aalarchiv/enc2nvx
		Description: converts S-57 ENC and GeoJSON chart data into nv2 chart cells
		 For plotters that read charts from a folder Navionic/Charts on an SD card.
		 NOT FOR NAVIGATION.
	END
	chmod -R u=rwX,go=rX $root
	dpkg-deb --root-owner-group --build $root "dist/enc2nvx_${version}_$debarch.deb"
	rm -rf $root
fi
rm -rf "dist/$name"
ls -l dist
