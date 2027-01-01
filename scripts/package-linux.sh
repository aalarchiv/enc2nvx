#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# scripts/package.sh in a container of an old distribution (needs docker): the program then runs on
# Debian 12, Ubuntu 22.04 and everything newer. The packages are in dist/. Needs 3 GB on the disk.
set -eu
cd "$(dirname "$0")/.."
docker run --rm -v "$PWD:/src" -w /src -e CARGO_BUILD_JOBS -e RELEASE -e CARGO_TARGET_DIR=/build \
	-e OWNER="$(id -u):$(id -g)" ubuntu:22.04 sh -eu -c '
	export DEBIAN_FRONTEND=noninteractive
	apt-get -qq update
	apt-get -qq install -y --no-install-recommends ca-certificates cmake curl g++ git make \
		pkg-config python3 sqlite3 >/dev/null
	curl -fsS https://sh.rustup.rs | sh -s -- -q -y --profile minimal
	. "$HOME/.cargo/env"
	git config --global --add safe.directory /src
	trap "[ ! -d dist ] || chown -R $OWNER dist" EXIT
	scripts/package.sh'
