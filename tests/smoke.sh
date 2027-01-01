#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Smoke test of the command line: exit codes, card directory, report files,
# out-dir guard, the options --help names.
# Uses only the synthetic fixture tests/data/smoke.geojson (one depth area without depths is
# dropped).  Prints SMOKE PASSED or the first failing check, exit 1.
set -u
cd "$(dirname "$0")/.."
# ENC2NVX=<program> tests that program instead of building one
[ -n "${ENC2NVX:-}" ] || cargo build --release --quiet || exit 1
BIN=${ENC2NVX:-target/release/enc2nvx}
IN=tests/data/smoke.geojson
T=$(mktemp -d "${TMPDIR:-/tmp}/enc2nvx-smoke.XXXXXX")
trap 'rm -rf "$T"' EXIT
n=0
fail() { echo "SMOKE FAILED: $*"; exit 1; }
ok() { n=$((n + 1)); echo "ok $n - $*"; }
# Windows (Git Bash) has no file permissions, links, TMPDIR and limits of the kind some checks use
case $(uname -s) in MINGW* | MSYS*) windows=1 ;; *) windows= ;; esac
# the warning of a development build goes to err.all only: the checks of $T/err are about the other messages
run() {
    "$BIN" "$@" >"$T/out" 2>"$T/err.all"
    rc_=$?
    grep -v "warning: this is a development build" "$T/err.all" >"$T/err"
    echo $rc_
}

rc=$(run "$IN" --out "$T/a")
[ "$rc" = 2 ] || fail "a dropped feature: exit $rc, want 2"
[ -f "$T/a/Navionic/Charts/smoke.nv2" ] || fail "no Navionic/Charts/smoke.nv2"
[ -f "$T/a/report.txt" ] && [ -f "$T/a/report.jsn" ] || fail "no report.txt / report.jsn"
grep -q "invalid-depth" "$T/a/report.txt" || fail "report.txt does not name the dropped feature"
grep -q "3 = 2 + 1 + 0  -- accounting ok" "$T/a/report.txt" || fail "accounting line"
[ "$(find "$T/a" -type f | wc -l)" = 3 ] || fail "files other than the chart and the reports"
ok "exit 2 with a dropped feature, the card directory and the report name it"

grep -q "warning: 1 input feature(s) dropped" "$T/err" || fail "exit 2 without a warning on stderr"
ok "the drop is a warning on stderr"

# several inputs: the same charts as the directory that holds them, all of them in the report
mkdir -p "$T/in/sub"
cp "$IN" "$T/in/one.geojson"
cp tests/data/areas.geojson "$T/in/two.geojson"
D="--date 20260101000000"
rc=$(run "$T/in/one.geojson" "$T/in/two.geojson" --out "$T/m1" $D)
[ "$rc" = 2 ] || fail "two inputs: exit $rc, want 2"
run "$T/in" --out "$T/m2" $D >/dev/null
run "$T/in" "$T/in/one.geojson" --out "$T/m3" $D >/dev/null
run "$T/in/one.geojson" --out "$T/m4" $D "$T/in/two.geojson" >/dev/null
for m in m2 m3 m4; do
    diff -r "$T/m1/Navionic" "$T/$m/Navionic" >/dev/null || fail "two inputs: $m has other charts"
done
grep -q "^input = .*: 42 = 33 + 8 + 1 " "$T/m1/report.txt" || fail "two inputs: not all features counted"
grep -q "^  one  *#1  *DEPARE" "$T/m1/report.txt" && grep -q "^  two  *#" "$T/m1/report.txt" ||
    fail "two inputs: the report does not name both"
cp "$IN" "$T/in/sub/one.geojson"
run "$T/in" --out "$T/m5" $D >/dev/null
grep -q "is called one-2 here" "$T/m5/report.txt" || fail "a taken GeoJSON name is not reported"
rc=$(run "$IN" "$T/missing" --out "$T/m6")
[ "$rc" = 1 ] && [ ! -e "$T/m6" ] && grep -q "input not found" "$T/err" ||
    fail "one of two inputs missing: exit $rc, want 1 and no output"
: >"$T/in/X.000"
: >"$T/in/sub/X.000"
rc=$(run "$T/in" --out "$T/m7")
[ "$rc" = 1 ] && [ ! -e "$T/m7" ] && grep -q "cell X is in the input twice" "$T/err" ||
    fail "a cell given twice: exit $rc, want 1 and no output"
ok "several inputs give the charts of their directory; a missing input and a double cell are refused"

# an islet smaller than a grid step of the overview, alone in its tile: that tile is left out
sq() { printf '{"type":"Feature","properties":{"s57":"%s"%s},"geometry":{"type":"Polygon","coordinates":[[[%s,%s],[%s,%s],[%s,%s],[%s,%s],[%s,%s]]]}}' "$1" "$2" "$3" "$4" "$5" "$4" "$5" "$6" "$3" "$6" "$3" "$4"; }
chart() {
    printf '{"type":"FeatureCollection","features":['
    sq M_COVR ',"CATCOV":1' 14.6 "$1.40" 14.7 "$1.50"; printf ,
    sq DEPARE ',"DRVAL1":5,"DRVAL2":10' 14.6 "$1.40" 14.7 "$1.50"; printf ,
    sq LNDARE '' 14.8 "$1.45" 14.8003 "$1.4503"; printf ']}'
}
chart 54 >"$T/islet.geojson"
rc=$(run "$T/islet.geojson" --out "$T/islet")
[ "$rc" = 0 ] || fail "a small islet alone in a tile: exit $rc, want 0"
ok "a small islet alone in a tile of the overview is converted"

# beyond the last tiles of the overview
chart 78 >"$T/north.geojson"
rc=$(run "$T/north.geojson" --out "$T/north")
[ "$rc" = 1 ] && [ ! -e "$T/north" ] && grep -q "north (78.5 degrees).*--overview 10 would do" "$T/err" ||
    fail "a chart at 78 degrees north: exit $rc, want 1 and the option that helps"
rc=$(run "$T/north.geojson" --out "$T/north" --overview 10)
[ "$rc" = 0 ] || fail "a chart at 78 degrees north with --overview 10: exit $rc, want 0"
ok "a chart too close to a pole is named, and the option that converts it"

# charts across the 180 degree meridian: both ways to write the same place, and one side only
square() {
    printf '{"type":"Feature","properties":{"s57":"LNDARE"},"geometry":{"type":"Polygon","coordinates":'
    printf '[[[%s,-17],[%s,-17],[%s,-16.9],[%s,-16.9],[%s,-17]]]}}' "$1" "$2" "$2" "$1" "$1"
}
collection() { printf '{"type":"FeatureCollection","features":[%s]}' "$1"; }
mkdir "$T/dl1" "$T/dl2" "$T/dl3"
collection "$(square 179.8 179.9),$(square -179.9 -179.8)" >"$T/dl1/d.geojson"
collection "$(square 179.8 179.9),$(square 180.1 180.2)" >"$T/dl2/d.geojson"
collection "$(square -179.9 -179.8)" >"$T/dl3/d.geojson"
for k in 1 2 3; do
    rc=$(run "$T/dl$k/d.geojson" --out "$T/dlo$k" $D)
    [ "$rc" = 0 ] && [ -s "$T/dlo$k/Navionic/Charts/d.nv2" ] || fail "date line, input $k: exit $rc, want 0"
done
cmp -s "$T/dlo1/Navionic/Charts/d.nv2" "$T/dlo2/Navionic/Charts/d.nv2" ||
    fail "date line: -179.9 and 180.1 give different charts"
ok "charts across the 180 degree meridian are converted"

# an unreadable cell: an error that names it, left out with --ignore-errors
mkdir "$T/bad"
cp "$IN" "$T/bad/"
echo "no chart" >"$T/bad/X.000"
rc=$(run "$T/bad" --out "$T/e1")
[ "$rc" = 1 ] && [ ! -e "$T/e1" ] && grep -q "X.000 cannot be read" "$T/err" ||
    fail "an unreadable cell: exit $rc, want 1, no output and its name"
rc=$(run "$T/bad" --out "$T/e2" --ignore-errors)
[ "$rc" = 2 ] && [ -f "$T/e2/Navionic/Charts/smoke.nv2" ] && grep -q "warning: .*X.000" "$T/err" &&
    grep -q "input-error.*X.000" "$T/e2/report.txt" ||
    fail "--ignore-errors: exit $rc, want 2, the other chart and a warning"
echo "no update" >"$T/bad/X.001"
rc=$(run "$T/bad" --out "$T/e3")
[ "$rc" = 1 ] && grep -q "its 1 update file(s) cannot be applied" "$T/err" ||
    fail "a bad cell with an update: exit $rc, want 1"
ok "an unreadable cell is an error; --ignore-errors leaves it out and says so"

# nothing of the input is left out without a word (file permissions do not stop root)
mkdir -p "$T/lost/sub" "$T/elsewhere"
cp "$IN" "$T/lost/one.geojson"
cp tests/data/roads.geojson "$T/lost/sub/TWO.GEOJSON"
rc=$(run "$T/lost" --out "$T/l1")
[ "$rc" = 2 ] && [ "$(ls "$T/l1/Navionic/Charts" | wc -l)" = 2 ] || fail "X.GEOJSON in a directory is not read"
if [ "$(id -u)" != 0 ] && [ -z "$windows" ]; then
    chmod 000 "$T/lost/sub"
    rc=$(run "$T/lost" --out "$T/l2")
    [ "$rc" = 1 ] && [ ! -e "$T/l2" ] && grep -q "lost/sub cannot be listed" "$T/err" ||
        fail "an unreadable directory: exit $rc, want 1, no output and its name"
    rc=$(run "$T/lost" --out "$T/l3" --ignore-errors)
    [ "$rc" = 2 ] && grep -q "input-error.*lost/sub" "$T/l3/report.txt" ||
        fail "an unreadable directory with --ignore-errors: exit $rc, want 2 and a warning"
    chmod 755 "$T/lost/sub"
    chmod 000 "$T/lost/sub/TWO.GEOJSON"
    rc=$(run "$T/lost" --out "$T/l4")
    [ "$rc" = 1 ] && grep -q "TWO.GEOJSON cannot be read: Permission denied" "$T/err" ||
        fail "an unreadable file: exit $rc, want 1 and the cause"
    chmod 644 "$T/lost/sub/TWO.GEOJSON"
fi
if [ -z "$windows" ]; then
    ln -s "$T/elsewhere" "$T/lost/link"
    rc=$(run "$T/lost" --out "$T/l5")
    [ "$rc" = 1 ] && grep -q "lost/link is a link to a directory" "$T/err" || fail "a linked directory: exit $rc, want 1"
fi
square 10 10.1 >"$T/feature.geojson"
rc=$(run "$T/feature.geojson" --out "$T/l6")
[ "$rc" = 0 ] && [ -s "$T/l6/Navionic/Charts/feature.nv2" ] || fail "a single GeoJSON Feature: exit $rc, want 0"
echo '{"type":"Point","coordinates":[1,1]}' >"$T/geometry.geojson"
rc=$(run "$IN" "$T/geometry.geojson" --out "$T/l7")
[ "$rc" = 1 ] && grep -q "no GeoJSON FeatureCollection" "$T/err" || fail "a file without features: exit $rc, want 1"
if [ -z "$windows" ]; then
    cp "$T/bad/X.000" "$T/Y.000"
    rc=$(TMPDIR="$T/missing" run "$T/Y.000" --out "$T/l8")
    [ "$rc" = 1 ] && grep -q "temporary directory $T/missing" "$T/err" || fail "no temporary directory: the cause is not named"
else
    echo "skipped on Windows: unreadable and linked directories, missing temporary directory"
fi
ok "unreadable, linked and featureless input is an error with its cause"

# a cell is read by the S-57 driver of GDAL only: a file that names another file is no cell
mkdir "$T/vrt"
square 10 10.1 >"$T/other.json"
printf '<OGRVRTDataSource><OGRVRTLayer name="LNDARE"><SrcDataSource>%s</SrcDataSource><SrcLayer>other</SrcLayer></OGRVRTLayer></OGRVRTDataSource>' \
    "$T/other.json" >"$T/vrt/DE5AAAAA.000"
rc=$(run "$T/vrt" --out "$T/v1")
[ "$rc" = 1 ] && [ ! -e "$T/v1" ] && grep -q "DE5AAAAA.000 cannot be read" "$T/err" ||
    fail "a cell file that names another file: exit $rc, want 1 and no output"
ok "a cell file that refers to another file is refused"

# damaged positions and counts: an error, no endless loop, no crash
point() { printf '{"type":"Feature","properties":{"s57":"WRECKS"},"geometry":{"type":"Point","coordinates":[%s]}}' "$1"; }
for p in "1e308,54" "-1e308,54" "400,54" "10,91"; do
    collection "$(point "$p")" >"$T/p.geojson"
    timeout 20 "$BIN" "$T/p.geojson" --out "$T/p1" >"$T/out" 2>"$T/err"
    rc=$?
    [ "$rc" = 1 ] && [ ! -e "$T/p1" ] && grep -q "not on the globe" "$T/err" ||
        fail "position $p: exit $rc, want 1 and no output"
done
for p in "10,-90" "10,90"; do
    collection "$(point "$p")" >"$T/p.geojson"
    timeout 20 "$BIN" "$T/p.geojson" --out "$T/p1" >"$T/out" 2>"$T/err"
    rc=$?
    [ "$rc" = 1 ] && [ ! -e "$T/p1" ] && grep -q "too close to a pole" "$T/err" ||
        fail "a pole: exit $rc, want 1 and no output"
done
# SENC header records, then an edge with 0xffffffff points
printf '\001\000\010\000\000\000\311\000\140\000\022\000\000\000\001\000\000\000\001\000\000\000\377\377\377\377' >"$T/c.S57"
([ -n "$windows" ] || ulimit -v 4000000; exec "$BIN" "$T/c.S57" --out "$T/p1" --threads 1 >"$T/out" 2>"$T/err")
rc=$?
[ "$rc" = 1 ] && [ ! -e "$T/p1" ] && grep -q "c.S57 cannot be read" "$T/err" ||
    fail "a SENC cell with a wrong count: exit $rc, want 1 and no output"
ok "positions off the globe and wrong counts are errors"

# depths that are missing or cannot be right: no sounding of 0 m, no silent loss
feat() { printf '{"type":"Feature","properties":%s,"geometry":{"type":"Point","coordinates":%s}}' "$1" "$2"; }
W='{"s57":"WRECKS","OBJNAM":"Anna"'
one() { # name properties coordinates; a second wreck makes sure that there is a chart
    collection "$(feat "$2" "$3"),$(feat '{"s57":"WRECKS"}' '[10.01,54.01]')" >"$T/$1.geojson"
    run "$T/$1.geojson" --out "$T/o_$1" $D
}
rc=$(one none '{"s57":"SOUNDG"}' '[10,54]')
[ "$rc" = 2 ] && grep -q "NOT IN THE CHART: 1 " "$T/err" && grep -q "SOUNDG #0 of none at 54.0000., 10.0000.: sounding-without-depth" "$T/err" &&
    grep -q "NOT IN THE CHART: 1 " "$T/o_none/report.txt" && grep -q "lost_depths_and_dangers" "$T/o_none/report.jsn" ||
    fail "a sounding without a depth: exit $rc, want 2 and its place"
collection "$(feat '{"s57":"SOUNDG"}' '[10,54]')" >"$T/only.geojson"
rc=$(run "$T/only.geojson" --out "$T/only")
[ "$rc" = 1 ] && [ ! -e "$T/only" ] && grep -q "nothing to convert: all 1 .*sounding-without-depth 1" "$T/err" ||
    fail "only a sounding without a depth: exit $rc, want 1 and the reason"
rc=$(one zero '{"s57":"SOUNDG"}' '[10,54,0]')
[ "$rc" = 0 ] && [ ! -s "$T/err" ] || fail "a sounding of 0 m: exit $rc, want 0 and no warning"
rc=$(one deep '{"s57":"SOUNDG"}' '[10,54,99999]')
[ "$rc" = 2 ] && grep -q "invalid-depth" "$T/err" || fail "a sounding of 99999 m: exit $rc, want 2"
rc=$(one nodep "$W}" '[10,54]')
[ "$rc" = 0 ] && [ ! -s "$T/err" ] || fail "a wreck without a depth: exit $rc, want 0 and no warning"
for v in -99999 99999 '"3,5"'; do
    rm -rf "$T/o_nodep2"
    rc=$(one nodep2 "$W,\"VALSOU\":$v}" '[10,54]')
    [ "$rc" = 2 ] && grep -q "1 unusable depth" "$T/err" && grep -q "TOTAL  *2  *2  *0" "$T/o_nodep2/report.txt" ||
        fail "a wreck with the depth $v: exit $rc, want 2, a warning and the wreck in the chart"
done
ok "missing and impossible depths are left out and named with their place"

# GeoJSON that does not say what it is: no coastline, no land
rc=$(collection "$(feat '{}' '[10,54]')" >"$T/noclass.geojson"; run "$T/noclass.geojson" --out "$T/nc")
[ "$rc" = 1 ] && [ ! -e "$T/nc" ] && grep -q "needs a property s57" "$T/err" || fail "no class at all: exit $rc, want 1"
rc=$(run "$T/noclass.geojson" --out "$T/nc" --default-class uwtroc)
[ "$rc" = 0 ] && grep -q "^UWTROC  *1  *1 " "$T/nc/report.txt" || fail "--default-class: exit $rc, want 0"
rc=$(run "$T/noclass.geojson" --out "$T/nc2" --default-class PARK)
[ "$rc" = 1 ] && [ ! -e "$T/nc2" ] && grep -q "default-class" "$T/err" || fail "--default-class PARK: exit $rc, want 1"
rc=$(one some '{"class":""}' '[10,54]')
[ "$rc" = 2 ] && grep -q "no-class" "$T/o_some/report.txt" || fail "one feature without a class: exit $rc, want 2"
ok "GeoJSON features without a class are left out, a file without any is refused"

# Sonar chart files: only with --sonar, next to the unchanged chart, with their own report
rc=$(run tests/data/sonar.geojson --out "$T/s0" $D)
[ "$rc" = 0 ] && [ -z "$(find "$T/s0" -name "*.nv3")" ] || fail "an .nv3 file without --sonar"
rc=$(run tests/data/sonar.geojson --out "$T/s1" $D --sonar tests/data/survey.geojson)
[ "$rc" = 0 ] || fail "--sonar: exit $rc, want 0"
cmp -s "$T/s0/Navionic/Charts/sonar.nv2" "$T/s1/Navionic/Charts/sonar.nv2" || fail "--sonar changes the .nv2 file"
[ -f "$T/s1/Navionic/Charts/sona3.nv3" ] && [ -f "$T/s1/sonar.jsn" ] || fail "--sonar: no sona3.nv3 / sonar.jsn"
grep -q "not-sonar-data" "$T/s1/sonar.txt" || fail "sonar.txt does not name the ignored buoy"
rc=$(run tests/data/sonar.geojson --out "$T/s2" --sonar "$T/missing")
[ "$rc" = 1 ] && [ ! -e "$T/s2" ] || fail "missing sonar input: exit $rc, want 1 and no output"
rc=$(run tests/data/sonar.geojson --out "$T/s2" --sonar tests/data/survey.geojson --date 20020101000000)
[ "$rc" = 1 ] && [ ! -e "$T/s2" ] || fail "--sonar with an old date: exit $rc, want 1 and no output"
ok "--sonar writes a sonar chart file and its report; the plain chart stays the same"

# --out with charts: other charts of the same key are added, nothing that exists changes unless
# --overwrite (or --force) is given; anything else that is not empty is refused
D="--date 20260101000000"
sums() { (cd "$1" && find . -type f -exec cksum {} + | sort -k3); }
sums "$T/a" >"$T/before"
rc=$(run "$IN" --out "$T/a" $D)
[ "$rc" = 1 ] || fail "a chart that exists: exit $rc, want 1"
grep -q "already holds smoke.nv2 -- pass --overwrite" "$T/err" || fail "a chart that exists: no message"
sums "$T/a" | cmp -s - "$T/before" || fail "a refused conversion changed --out"
ok "a chart that exists is not overwritten without --overwrite"

# --on-top: the charts go into a folder of their own, beside a chart of the same name; the guard
# for existing files and other keys looks there, too
cp -r "$T/a" "$T/top"
rc=$(run "$IN" --out "$T/top" $D --on-top)
[ "$rc" = 2 ] && [ -f "$T/top/Navionic/Charts/ENCMBM/smoke.nv2" ] || fail "--on-top: exit $rc or no ENCMBM/smoke.nv2"
cmp -s "$T/a/Navionic/Charts/smoke.nv2" "$T/top/Navionic/Charts/smoke.nv2" || fail "--on-top changed the other chart"
rc=$(run "$IN" --out "$T/top" $D --on-top)
[ "$rc" = 1 ] && grep -q "ENCMBM already holds smoke.nv2 -- pass --overwrite" "$T/err" || fail "--on-top twice: exit $rc, want 1"
rc=$(run "$IN" --out "$T/top2" $D --on-top)
rc=$(run tests/data/areas.geojson --out "$T/top2" $D --seal-key a1b2c3d4)
[ "$rc" = 1 ] && grep -q "has another key" "$T/err" || fail "another key beside ENCMBM: exit $rc, want 1"
rc=$(run "$IN" --out "$T/top3" $D --on-top --sonar tests/data/survey.geojson)
[ "$rc" = 1 ] && [ ! -e "$T/top3" ] || fail "--on-top with --sonar: exit $rc, want 1 and no output"
ok "--on-top writes to ENCMBM and leaves the other charts alone"

# --card-id: the validity file for one SD card, one year from --date; without it no such file
ID=$(printf "0123456789abcdef%.0s" 1 2)
[ ! -e "$T/a/eligibility.xml" ] && [ ! -e "$T/a/config.xml" ] || fail "card files without --card-id"
rc=$(run "$IN" --out "$T/v" $D --card-id $ID)
[ "$rc" = 2 ] && [ -f "$T/v/eligibility.xml" ] && grep -q "<vendorName>enc2nvx<" "$T/v/config.xml" &&
    grep -q "valid until 2027-01-01" "$T/out" || fail "--card-id: exit $rc"
run "$IN" --out "$T/v0" $D >/dev/null
diff -r "$T/v0/Navionic" "$T/v/Navionic" >/dev/null || fail "--card-id changes the chart"
grep -q "expiration" "$T/v/eligibility.xml" && fail "the validity file is not encrypted"
cp -r "$T/v" "$T/v2"
rc=$(run activate "$T/v2" --card-id $ID --valid-until 2027-01-01 --chart-title "Converted chart smoke")
[ "$rc" = 0 ] && diff -r "$T/v" "$T/v2" >/dev/null || fail "activate: exit $rc, or not the files of --card-id"
rc=$(run activate "$T/v2" --card-id $ID --valid-until 2020-01-01)
[ "$rc" = 0 ] && grep -q "warning: the validity is over since 2020-01-01" "$T/err" || fail "activate with a day in the past: exit $rc or no hint"
for bad in "--card-id 12" "--card-id $ID --valid-until 2027-02-30" "--valid-until 2027-01-01" ""; do
    rc=$(run activate "$T/v2" $bad)
    [ "$rc" = 1 ] || fail "activate $bad: exit $rc, want 1"
done
rc=$(run "$IN" --out "$T/v3" --valid-until 2027-01-01)
grep -q "chart data: 1 input cell(s), date unknown" "$T/v/report.txt" || fail "no line about the age of the charts"
[ "$rc" = 1 ] && [ ! -e "$T/v3" ] || fail "--valid-until without --card-id: exit $rc, want 1 and no output"
rc=$(run activate "$T/missing" --card-id $ID)
[ "$rc" = 1 ] && [ ! -e "$T/missing" ] || fail "activate without a card: exit $rc, want 1"
ok "--card-id and activate write the validity for one SD card and change no chart"

echo keep >"$T/a/user-file"
sums "$T/a" >"$T/before"
rc=$(run tests/data/areas.geojson --out "$T/a" $D)
[ "$rc" = 0 ] || [ "$rc" = 2 ] || fail "adding a chart: exit $rc"
[ -f "$T/a/Navionic/Charts/areas.nv2" ] && [ -f "$T/a/report2.txt" ] && [ -f "$T/a/report2.jsn" ] ||
    fail "adding a chart: no areas.nv2 / report2"
sums "$T/a" | grep -v "areas.nv2\|report2" | cmp -s - "$T/before" || fail "adding a chart changed another file"
grep -q "warning: 1 other chart(s) were in" "$T/err" || fail "adding a chart: no word about the others"
run tests/data/areas.geojson --out "$T/fresh" $D >/dev/null
cmp -s "$T/a/Navionic/Charts/areas.nv2" "$T/fresh/Navionic/Charts/areas.nv2" || fail "an added chart differs"
ok "charts are added to charts of the same key; the files that were there stay as they are"

for o in --overwrite --force; do
    cp "$T/fresh/Navionic/Charts/areas.nv2" "$T/a/Navionic/Charts/smoke.nv2"
    rc=$(run "$IN" --out "$T/a" $o $D)
    [ "$rc" = 2 ] || fail "$o: exit $rc, want 2"
    run "$IN" --out "$T/fresh2" $D >/dev/null
    cmp -s "$T/a/Navionic/Charts/smoke.nv2" "$T/fresh2/Navionic/Charts/smoke.nv2" || fail "$o does not replace the chart"
    cmp -s "$T/a/report.txt" "$T/fresh2/report.txt" || fail "$o does not replace the report"
    [ "$(cat "$T/a/user-file")" = keep ] && [ -f "$T/a/Navionic/Charts/areas.nv2" ] || fail "$o touches other files"
done
[ -z "$(find "$T" -name "*.part" -o -name "*.backup-*")" ] || fail "temporary files or backups are left"
ok "--overwrite and --force replace the files of the same name and no others"

# upper and lower case are the same name on an SD card
mkdir -p "$T/case/Navionic/Charts" && cp "$T/fresh2/Navionic/Charts/smoke.nv2" "$T/case/Navionic/Charts/SMOKE.NV2"
rc=$(run "$IN" --out "$T/case" $D)
[ "$rc" = 1 ] || fail "SMOKE.NV2 is there: exit $rc, want 1"
rc=$(run "$IN" --out "$T/case" $D --overwrite)
[ "$rc" = 2 ] && [ "$(ls "$T/case/Navionic/Charts")" = SMOKE.NV2 ] || fail "SMOKE.NV2 is not replaced in place"
ok "a name in other letter case is the same file"

# never, not even with --overwrite: another key, a damaged chart, a directory of other things
mkdir -p "$T/other" "$T/bad/Navionic/Charts"
echo mine >"$T/other/notes.txt"
echo short >"$T/bad/Navionic/Charts/x.nv2"
run "$IN" --out "$T/cid" $D --seal-cid "11223344 55667788 99aabbcc ddeeff10" >/dev/null
for d in cid other bad; do
    sums "$T/$d" >"$T/before"
    for o in "" --overwrite; do
        rc=$(run tests/data/areas.geojson --out "$T/$d" $D $o)
        [ "$rc" = 1 ] || fail "--out $d $o: exit $rc, want 1"
        sums "$T/$d" | cmp -s - "$T/before" || fail "--out $d $o: refused, but changed"
    done
done
rc=$(run tests/data/areas.geojson --out "$T/cid" $D --seal-cid "11223344 55667788 99aabbcc ddeeff10")
[ "$rc" != 1 ] && [ -f "$T/cid/Navionic/Charts/areas.nv2" ] || fail "the key of the card is not accepted: exit $rc"
ok "a directory with charts of another key, damaged charts or no charts is refused, with --overwrite too"

: >"$T/file"
rc=$(run "$IN" --out "$T/file")
[ "$rc" = 1 ] || fail "--out is a file: exit $rc, want 1"
rc=$(run "$T/missing.geojson" --out "$T/c")
[ "$rc" = 1 ] && [ ! -e "$T/c" ] || fail "missing input: exit $rc, want 1 and no output"
rc=$(run "$IN" --out "$T/c" --no-such-option)
[ "$rc" = 1 ] && [ ! -e "$T/c" ] || fail "unknown option: exit $rc, want 1 and no output"
ok "exit 1 and no output: --out is a file, missing input, bad arguments"

run "$IN" --out "$T/d1" --date 20260101000000 >/dev/null
run "$IN" --out "$T/d2" --date 20260101000000 >/dev/null
diff -r "$T/d1" "$T/d2" >/dev/null || fail "the same --date: two runs differ"
run "$IN" --out "$T/d3" --date 20260102000000 >/dev/null
for f in Navionic/Charts/smoke.nv2 report.txt report.jsn; do
    cmp -s "$T/d1/$f" "$T/d3/$f" && fail "another --date gives the same $f"
done
ok "the same --date gives the same directory (reports too), another date another"

run "$IN" --out "$T/t1" --date 20260101000000 --threads 1 >/dev/null
run "$IN" --out "$T/t3" --date 20260101000000 --threads 3 >/dev/null
cmp -s "$T/t1/Navionic/Charts/smoke.nv2" "$T/t3/Navionic/Charts/smoke.nv2" &&
    cmp -s "$T/d1/Navionic/Charts/smoke.nv2" "$T/t1/Navionic/Charts/smoke.nv2" ||
    fail "--threads changes the file"
for bad in 0 x; do
    rc=$(run "$IN" --out "$T/t$bad" --threads $bad)
    [ "$rc" = 1 ] && [ ! -e "$T/t$bad" ] || fail "--threads $bad: exit $rc, want 1 and no output"
done
ok "--threads 1 and 3 give the same file; --threads 0 / x are refused"

run "$IN" --out "$T/n1" --date 20260101000000 --vendor "Sailing Club" --chart-title "Kiel Bay" >/dev/null
run "$IN" --out "$T/n2" --date 20260101000000 --producer "Sailing Club" --chart-title "Kiel Bay" >/dev/null
run "$IN" --out "$T/n3" --date 20260101000000 --vendor enc2nvx --chart-title "" >/dev/null
cmp -s "$T/n1/Navionic/Charts/smoke.nv2" "$T/d1/Navionic/Charts/smoke.nv2" && fail "--vendor / --chart-title change nothing"
cmp -s "$T/n1/Navionic/Charts/smoke.nv2" "$T/n2/Navionic/Charts/smoke.nv2" || fail "--producer is not --vendor"
cmp -s "$T/n3/Navionic/Charts/smoke.nv2" "$T/d1/Navionic/Charts/smoke.nv2" || fail "the documented default names are others"
for o in --vendor --chart-title; do
    rc=$(run "$IN" --out "$T/nx" $o "$(printf 'x%.0s' $(seq 256))")
    [ "$rc" = 1 ] && [ ! -e "$T/nx" ] && grep -q -- "$o" "$T/err" || fail "$o with 256 letters: exit $rc, want 1"
done
ok "--vendor and --chart-title are stored; too long ones are refused"

"$BIN" --help >"$T/help" || fail "--help exit"
# the options --help names are exactly these
want="--attribution --bbox --levels --max-size --name --rows --card-id --chart-title --date --default-class --expiration --force --help --ignore-errors --max-blocks --nested-areas
--no-usage-bands --on-top --out --overview --overwrite --producer --promote-marks --seal-cid --seal-key --seal-mix
--sonar --sub-cid --threads --valid-until --vendor --version --zmin"
got=$(grep -o -E -- "--[a-z][a-z-]*" "$T/help" | sort -u | tr '\n' ' ')
[ "$got" = "$(echo $want | tr ' ' '\n' | sort -u | tr '\n' ' ')" ] ||
    fail "--help lists other options: $got"
# every option has its own entry with an explanation on that line or the next
for o in $want; do
    grep -A1 -E -- "^  (-[a-zA-Z], )?$o( |\$)" "$T/help" | grep -q "[a-z] [a-z]" ||
        fail "--help does not explain $o"
done
rc=$(run "$IN" --out "$T/h" --help)
[ "$rc" = 0 ] && [ ! -e "$T/h" ] && cmp -s "$T/out" "$T/help" || fail "--help after other arguments"
rc=$(run "$IN")
[ "$rc" = 1 ] && [ "$(wc -l <"$T/err")" = 3 ] || fail "no --out: not the short usage message"
ok "--help explains every option, works anywhere on the line; usage errors are short"
grep -q "AGPL-3.0-or-later" "$T/help" || fail "--help does not name the license"
ok "--help lists exactly the known options"

# the seal options: the default equals an explicit demo key + mix, a bad value is refused,
# and the seal value never reaches the reports
# a fixed date so only the seal differs between the runs
D="--date 20260101000000"
rc=$(run "$IN" --out "$T/d" $D)
[ "$rc" = 2 ] || fail "seal default: exit $rc"
# twenty ASCII '0' = 3030...30 (20 bytes); the default mix fa12340b, forgiving spelling
rc=$(run "$IN" --out "$T/e" $D \
    --seal-key 3030303030303030303030303030303030303030 --seal-mix "0xfA 1234 0b")
[ "$rc" = 2 ] || fail "seal explicit-default: exit $rc"
cmp -s "$T/d/Navionic/Charts/smoke.nv2" "$T/e/Navionic/Charts/smoke.nv2" ||
    fail "explicit default key+mix is not byte-identical to the built-in default"
# a different mix changes the chart bytes
rc=$(run "$IN" --out "$T/f" $D --seal-mix 11223344)
[ "$rc" = 2 ] || fail "seal other mix: exit $rc"
cmp -s "$T/d/Navionic/Charts/smoke.nv2" "$T/f/Navionic/Charts/smoke.nv2" &&
    fail "a different --seal-mix produced the same bytes"
# the seal value is not in the reports
grep -q -i "fa12340b\|seal-key\|seal-cid\|seal-mix" "$T/d/report.txt" "$T/d/report.jsn" &&
    fail "the seal value or option leaked into the report"
# bad values are refused with exit 1 and no output
for bad in "--seal-mix fa1234" "--seal-mix zz zz zz zz" "--seal-key 303030" "--seal-key 0xGG"; do
    rc=$(run "$IN" --out "$T/badseal" $bad)
    [ "$rc" = 1 ] && [ ! -e "$T/badseal" ] || fail "bad seal value not refused: $bad (exit $rc)"
    grep -q -i -E "seal-(key|mix)" "$T/err" || fail "bad seal value: error does not name the option: $bad"
done
ok "seal default = explicit demo key+mix; other mix differs; bad values refused; value not in report"

# --seal-cid: a card's own identifier used as the chart key, with its check byte recomputed;
# distinct from the demo default, independent of the given check byte, excludes --seal-key
rc=$(run "$IN" --out "$T/c1" $D --seal-cid "11223344 55667788 99aabbcc ddeeff10")
[ "$rc" = 2 ] || fail "seal-cid: exit $rc"
cmp -s "$T/d/Navionic/Charts/smoke.nv2" "$T/c1/Navionic/Charts/smoke.nv2" &&
    fail "a card identifier produced the demo-default bytes"
# the same identifier with its check byte already correct gives the same cell (byte recomputed)
rc=$(run "$IN" --out "$T/c2" $D --seal-cid "0x11223344 55667788 99aabbcc ddeeff43")
[ "$rc" = 2 ] || fail "seal-cid corrected form: exit $rc"
cmp -s "$T/c1/Navionic/Charts/smoke.nv2" "$T/c2/Navionic/Charts/smoke.nv2" ||
    fail "seal-cid does not recompute the check byte (raw and corrected forms differ)"
# --seal-key and --seal-cid together are refused, naming both options
rc=$(run "$IN" --out "$T/both" $D --seal-key 30303030 --seal-cid "11223344 55667788 99aabbcc ddeeff10")
[ "$rc" = 1 ] && [ ! -e "$T/both" ] || fail "seal-key + seal-cid not refused: exit $rc"
grep -q -i -- "--seal-key and --seal-cid" "$T/err" || fail "seal-key+seal-cid: error does not name both options"
# a wrong length or non-hex identifier is refused, naming the option
for bad in "--seal-cid 1122334455667788" "--seal-cid 0xZZ"; do
    rc=$(run "$IN" --out "$T/badcid" $bad)
    [ "$rc" = 1 ] && [ ! -e "$T/badcid" ] || fail "bad seal-cid not refused: $bad (exit $rc)"
    grep -q -i -- "--seal-cid" "$T/err" || fail "bad seal-cid: error does not name the option: $bad"
done
ok "seal-cid recomputes the check byte, differs from the demo default, excludes --seal-key, refuses bad values"

if [ -z "$windows" ]; then
# writing fails part of the way (a file size limit stands in for a full disk): exit 1, and no
# file of the unfinished card stays
rc=$(trap '' XFSZ; ulimit -f 1; run "$IN" --out "$T/full" $D)
[ "$rc" = 1 ] || fail "a failed write: exit $rc, want 1"
grep -q "no charts written" "$T/err" || fail "a failed write: no message"
[ -z "$(find "$T/full" -type f)" ] || fail "a failed write leaves files: $(find "$T/full" -type f)"
sums "$T/fresh2" >"$T/before"
rc=$(trap '' XFSZ; ulimit -f 1; run "$IN" --out "$T/fresh2" $D --overwrite)
[ "$rc" = 1 ] || fail "a failed overwrite: exit $rc, want 1"
sums "$T/fresh2" | cmp -s - "$T/before" || fail "a failed overwrite costs the old files"
ok "a failed write leaves no unfinished card and keeps the files that were there"

grep -q "chart file" "$T/out" && fail "a failed write names chart files"

# a run that is killed while it writes: the next one succeeds and cleans up, a foreign file stays
# (a file size limit nobody handles kills the program in the middle of a file)
(ulimit -c 0; ulimit -f 1; exec "$BIN" "$IN" --out "$T/kill" $D >/dev/null 2>&1) 2>/dev/null
[ -n "$(find "$T/kill" -name "*.part")" ] || fail "the killed run left no unfinished file: the test tests nothing"
rc=$(run "$IN" --out "$T/kill" $D)
[ "$rc" = 2 ] && [ -z "$(find "$T/kill" -name "*.part")" ] && diff -r "$T/kill" "$T/d1" >/dev/null ||
    fail "after a killed run: exit $rc, want 2, the normal card and no unfinished file"
echo mine >"$T/kill/Navionic/Charts/smoke.nv2.part"
(ulimit -c 0; ulimit -f 1; exec "$BIN" "$IN" --out "$T/kill" $D --overwrite >/dev/null 2>&1) 2>/dev/null
rc=$(run "$IN" --out "$T/kill" $D --overwrite)
[ "$rc" = 2 ] && [ "$(find "$T/kill" -name "*.part")" = "$T/kill/Navionic/Charts/smoke.nv2.part" ] &&
    [ "$(cat "$T/kill/Navionic/Charts/smoke.nv2.part")" = mine ] || fail "a foreign .part file: exit $rc, or it is gone"
ok "a killed run does not block the next one; foreign files stay"
else
    echo "skipped on Windows: failed writes, killed runs (their clean-up is a unit test, too)"
fi

# pictures: a directory of tiles in both orders of the rows, an MBTiles and a PMTiles file
R=tests/data/raster
mkdir -p "$T/north/13/4324" "$T/south/13/4324" "$T/vector/0/0"
cp $R/tile.png "$T/north/13/4324/2629.png"
cp $R/tile.png "$T/south/13/4324/5562.png"
cp $R/tile.png "$T/vector/0/0/0.pbf"
BOX="--bbox 10.0215 54.0098 10.0615 54.0316"
run "$IN" --out "$T/r" $D >/dev/null
sums "$T/r" >"$T/before"
rc=$(run raster $R/pics.mbtiles --out "$T/r" $D)
[ "$rc" = 0 ] || fail "raster: exit $rc, want 0: $(cat "$T/err")"
grep -q "level(s) 1 2 3 left out" "$T/out" && grep -q "attribution: Test pictures" "$T/out" ||
    fail "raster: levels the source is too coarse for, or the attribution, are not named"
sums "$T/r" | grep -E "smoke.nv2|report" >"$T/after"
cmp -s "$T/before" "$T/after" || fail "raster changes the charts or the report"
C=$T/r/Navionic/Charts
[ -s "$C/smoke.ap" ] && [ -s "$C/PHOTO.ck" ] && [ -n "$(ls "$C/topdown")" ] && [ -s "$T/r/raster.jsn" ] &&
    grep -q "Test pictures" "$T/r/raster.txt" || fail "raster: files missing"
for s in "$T/north" "$T/south" $R/pics.pmtiles; do
    rm -rf "$T/r2"
    run "$IN" --out "$T/r2" $D >/dev/null
    rc=$(run raster "$s" --out "$T/r2" $BOX $D)
    [ "$rc" = 0 ] && diff -r "$C" "$T/r2/Navionic/Charts" >/dev/null || fail "raster $s: exit $rc, or other pictures"
done
ok "raster puts the same pictures from MBTiles, PMTiles and directories next to unchanged charts"

sums "$T/r" >"$T/before"
refused() { # a word of the message, then the arguments
    w=$1; shift
    rc=$(run raster "$@" $D)
    [ "$rc" = 1 ] && grep -q -e "$w" "$T/err" || fail "raster $*: exit $rc, want 1 and '$w': $(cat "$T/err")"
}
refused "--overwrite" $R/pics.mbtiles --out "$T/r"
refused "no chart of the card" "$T/north" --out "$T/r" --name B --bbox 30 54 30.1 54.1
refused "no pictures" $R/pics.mbtiles --out "$T/r" --name B --bbox 30 54 30.1 54.1
refused "west south east north" $R/pics.mbtiles --out "$T/r" --name B --bbox 10.1 54
refused "needs two runs" $R/pics.mbtiles --out "$T/r" --name B --bbox 10.1 54 10 55
refused "another key" $R/pics.mbtiles --out "$T/r" --name B --seal-key 30303030
refused "--max-size" $R/pics.mbtiles --out "$T/r" --name B --max-size 0.01
refused "--bbox" "$T/north" --out "$T/r" --name B
refused "--rows tms" "$T/south" --out "$T/r" --name B $BOX --rows xyz
refused "vector" "$T/vector" --out "$T/r" --name B $BOX
refused "neither an MBTiles" "$IN" --out "$T/r" --name B $BOX
refused "1 to 8" $R/pics.mbtiles --out "$T/r" --name too-long-name
refused "a source" --out "$T/r"
head -c 1500 $R/pics.mbtiles >"$T/cut.mbtiles"
head -c 300 $R/pics.pmtiles >"$T/cut.pmtiles"
refused "cut.mbtiles" "$T/cut.mbtiles" --out "$T/r" --name B $BOX
refused "cut.pmtiles" "$T/cut.pmtiles" --out "$T/r" --name B $BOX
sums "$T/r" | cmp -s - "$T/before" || fail "a refused raster changes the card"
: >"$C/other.ck"
refused "another program" $R/pics.mbtiles --out "$T/r" --name B
rm "$C/other.ck"
refused "no pictures" "$T/north" --out "$T/r3" --bbox 30 54 30.1 54.1
[ ! -e "$T/r3" ] || fail "a refused raster leaves a directory"
ok "raster refuses wrong areas, sources, keys and cards in plain words and changes nothing"

# a card without charts gets a small one, which goes when a real one comes
rc=$(run raster $R/pics.mbtiles --out "$T/r3" --bbox 10.0215 54.0098 10.1 54.0316 $D)
[ "$rc" = 2 ] && grep -q "% of the area has pictures" "$T/err" || fail "raster with a gap: exit $rc, want 2"
[ -s "$T/r3/Navionic/Charts/PHOTO.nv2" ] && [ -s "$T/r3/Navionic/Charts/PHOTO.ap" ] || fail "raster on a new card: no small chart"
rc=$(run "$IN" --out "$T/r3" $D)
[ "$rc" = 2 ] && [ ! -e "$T/r3/Navionic/Charts/PHOTO.nv2" ] && [ ! -e "$T/r3/Navionic/Charts/PHOTO.ap" ] &&
    [ -s "$T/r3/Navionic/Charts/smoke.ap" ] || fail "a chart after the pictures: exit $rc, or the index is not moved"
grep -q "other chart(s)" "$T/err" && fail "the small chart counts as another chart"
rc=$(run raster $R/pics.mbtiles --out "$T/r3" --name TWO $D)
[ "$rc" = 0 ] && grep -q "^TWO:" "$T/r3/raster.txt" && grep -q "^PHOTO:" "$T/r3/raster.txt" || fail "a second layer: exit $rc"
rc=$(run raster $R/pics.mbtiles --out "$T/r3" --name two --overwrite $D)
[ "$rc" = 0 ] && [ "$(ls "$T/r3/Navionic/Charts/topdown" | wc -l)" = "$(grep -o '[0-9]* files' "$T/r3/raster.txt" | awk '{n += $1} END {print n}')" ] ||
    fail "replacing a layer: exit $rc, or other files than raster.txt says"
ok "raster makes a card without charts, holds several layers, and charts that come later carry them"

# the README shows the help text as it is (without the first line, which holds the version)
"$BIN" --help | sed 1,2d >"$T/help"
sed -n '/^## Command line options$/,/^## Step by step/p' README.md | sed -n '/^```text$/,/^```$/p' | sed '1d;$d' >"$T/readme"
[ -s "$T/help" ] && cmp -s "$T/help" "$T/readme" ||
    fail "README.md, Command line options, differs from --help: $(diff "$T/readme" "$T/help" | head -5)"
ok "the README has the current help text"

# only the program of a release tag may go without the warning; RELEASE=v0.3.7 (release workflow): it must be that one
cargo_version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
for v in --version -V; do
    rc=$(run $v)
    version=$(tr -d '\r' <"$T/out" | sed -n 's/^enc2nvx //p')
    [ "$rc" = 0 ] && [ -n "$version" ] || fail "$v: exit $rc, $(cat "$T/out")"
    case $version in "$cargo_version" | "$cargo_version"[-+]*) ;; *) fail "$v shows $version, Cargo.toml has $cargo_version" ;; esac
    if [ "$version" = "$cargo_version" ]; then want=0; else want=1; fi
    [ "$(grep -c "warning: this is a development build" "$T/err.all")" = $want ] ||
        fail "version $version: development warning wrong: $(cat "$T/err.all")"
done
[ -z "${RELEASE:-}" ] || [ "$version" = "${RELEASE#v}" ] || fail "release $RELEASE, but the program is $version"
ok "--version and -V show the version of Cargo.toml; a build that is no release warns"

# the reader of the pipe is gone before the program writes
{ sleep 0.3; "$BIN" --help 2>"$T/err"; echo $? >"$T/rc"; } | true
[ "$(cat "$T/rc")" = 0 ] && ! grep -qv "warning: this is a development build" "$T/err" || fail "--help into a closed pipe: exit $(cat "$T/rc")"
{ sleep 0.3; "$BIN" "$IN" --out "$T/p" 2>&1; echo $? >"$T/rc"; } | true
[ "$(cat "$T/rc")" = 2 ] || fail "conversion with closed output: exit $(cat "$T/rc"), want 2"
[ -s "$T/p/Navionic/Charts/smoke.nv2" ] && [ -s "$T/p/report.txt" ] && [ -s "$T/p/report.jsn" ] ||
    fail "conversion with closed output: files missing"
ok "a closed output pipe stops neither --help nor a conversion"
echo "SMOKE PASSED ($n checks)"
