# enc2nvx

> # ⚠ This is a private research project, not for public. Do not use.
>
> **NOT FOR NAVIGATION.** This program cannot make valid ENCs or any other official chart. Whatever it
> writes is **not** an ENC, even if it was made from one: it is not checked or approved by any
> hydrographic office, does not meet the carriage requirements for ships, and must never be used to
> navigate or to plan a passage.
>
> Rocks, depths, marks and other dangers can be missing, moved or drawn wrongly, without any warning.
> Navigate only with official, up-to-date charts. There is no warranty (see `COPYING`).

Research on converting electronic chart data into a chart plotter's file format.

You give it official electronic charts (S-57 ENC, or the SENC files of OpenCPN) or your own chart
data (GeoJSON). It writes chart files in the nv2 format, for plotters that read charts from a
folder `Navionic/Charts` on an SD card.

**Status: early development.** Converted ENC charts were loaded and drawn on one plotter model. Other
models and software versions are untested, so your plotter may not show them.

This is an independent project. It is not affiliated with, endorsed or supported by any maker of
charts or plotters. Product names and trademarks belong to their owners.

## Step by step

You need a computer with Linux, a spare SD card that your plotter can read, and an internet
connection. Commands are typed in a terminal. The installation was tested on Debian 12 and Ubuntu 22.04
and 24.04; Windows and macOS are not tested.

### 1. Install

On Debian or Ubuntu, install the needed packages:

```sh
sudo apt update
sudo apt install build-essential curl pkg-config libgdal-dev libgeos-dev
```

Install Rust from <https://rustup.rs> (the version in your Linux distribution is often too old; 1.85
or later is needed):

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

Close the terminal and open a new one. Download the source code of enc2nvx, go into its folder
(the one with this `README.md`) and install the program:

```sh
cargo install --locked --path .
enc2nvx --version
```

The last command shows the version if all went well.

### 2. Try it

The source code contains a tiny made-up chart. Convert it, still in the same folder:

```sh
enc2nvx tests/data/smoke.geojson --out test-card
```

This writes the folder `test-card`. The warning "1 input feature(s) dropped" is expected here: one
object of this chart is faulty on purpose.

### 3. Get charts

Some hydrographic offices give away their electronic charts, for example
[NOAA](https://charts.noaa.gov/ENCs/ENCs.shtml) for the waters of the USA. The
[Free Nautical Chart](https://freenauticalchart.net) project offers charts for OpenCPN, for example of
Germany.

Respect the terms of use of the charts. If they require attribution, note that the converted charts may
not be able to show it, because of the limits of the file format, the plotter and its software. You may
then have to meet the requirement in another way, for example by keeping the attribution in a text file
together with the chart files.

Unpack the downloaded ZIP file. Charts of a hydrographic office are usually in a folder named
`ENC_ROOT`. Encrypted charts (S-63), as sold for ships, cannot be converted.

### 4. Convert

```sh
enc2nvx ENC_ROOT --out card
```

Replace `ENC_ROOT` by the folder with your charts. The result is in the new folder `card`:

| written | what |
|---|---|
| `card/Navionic/Charts/` | the charts (`.nv2` files) |
| `card/report.txt` | what was converted and what was left out, with the reasons |
| `card/report.jsn` | the same for programs (JSON) |

Look into `report.txt`. It is normal that a few objects are left out, because the chart format does
not have everything an ENC has.

### 5. Copy to the SD card

1. Use a spare, empty SD card. **Do not use a card with charts you bought**: you could damage it.
2. Copy the folder `Navionic` from `card` to the top level of the SD card, not into another folder.
   The charts are then in `Navionic/Charts` on the SD card.
3. Eject the SD card properly before you take it out.

### 6. Use it in the plotter

1. Switch the plotter off, insert the SD card and switch the plotter on. Some plotters look for new
   charts only when they start.
2. If the plotter asks whether to view the inserted charts, say yes. Otherwise choose the charts of
   the SD card as the chart source in its chart settings.
3. Switch the sonar chart option **off**. While it is on, the plotter hides these charts.

## If something goes wrong

| problem | what to do |
|---|---|
| `enc2nvx: command not found` | Open a new terminal. If that does not help, type `~/.cargo/bin/enc2nvx` instead of `enc2nvx`. |
| the installation stops with an error about `gdal` or `geos` | Install the packages of step 1. |
| `--out card is not empty` | Choose another name after `--out`, or add `--force`: the old folder is then renamed, not deleted. |
| an update file is missing or damaged, or a cell cannot be read | Download the charts again. If an old chart is better than none, add `--ignore-errors`; `report.txt` names what is out of date or missing. |
| the plotter does not show the charts | Check the folder names on the SD card, the chart source and the sonar chart option (steps 5 and 6). Zoom in to the area of the charts. Your plotter model may also not be supported. |
| wind turbines or roads are missing | Set the chart details of the plotter to show everything. |
| rocks, wrecks or buoys are missing when zoomed out | Convert again with `--promote-marks` (see [What happens to the data](#what-happens-to-the-data)). |

## What it does not do

* It only writes chart files. It does not read, decode, decrypt or copy existing nv2 charts.
* It does not read encrypted ENC cells (S-63).
* It writes no harbour guides, photos, raster charts or user edits.
* Charts beyond 76 degrees north or south are refused; `--overview 9` converts them up to 82
  degrees, without the coarsest zoom levels.
* It does not cut GeoJSON shapes at the 180 degree meridian. A shape that crosses it must be split
  there (as RFC 7946 asks) or use longitudes beyond 180, such as 179.5 to 180.5. Charts on both sides
  of the meridian are fine, but have only been tried in software, not on a real plotter.

## More about converting

`enc2nvx --help` explains every option.

* The input is one or more files and folders, formats mixed: ENC cells (`.000`) with their updates,
  OpenCPN SENC cells, GeoJSON files (`.geojson`), and folders with any of them. For example:
  `enc2nvx ENC_ROOT harbour.S57 notes.geojson --out card`
* The folder after `--out` must be new or empty. With `--force` a non-empty one is first renamed to
  `<name>.backup-<UTC time>`; nothing is deleted. Convert into a folder on your computer and copy
  the result, not directly to the SD card.
* All inputs are converted together into one card. A file reached twice is read once; two
  different files of the same cell are refused. A GeoJSON file whose name is taken is called
  `<name>-2` (a warning in the report says so).
* GeoJSON next to cells is laid over the chart: it is drawn on all zoom levels and replaces no
  chart data. Overlapping areas are resolved within one input file only, so a GeoJSON area may be
  covered by an ENC area of the same place.
* The same input, options, program version and `--date` give the same files.

For scripts, the exit codes are: 0 = written, nothing left out; 2 = written, but some features were
left out or errors ignored (see `report.txt`); 1 = error, no charts written.

## What happens to the data

Details for those who want to know why a chart looks as it does.

* **S-57 cells**: their update files (`.001`, `.002` ...) are applied, wherever they are in the input;
  `report.txt` names the last one of each cell. A cell its producer has withdrawn (cancelled by an
  update) is left out.
* **Missing or damaged update files, unreadable cells**: nothing is converted, the message names
  every such update file. With `--ignore-errors` a cell is converted as of its last good update and
  an unreadable one is left out; use this if an old chart is better than none. A checksum is
  compared when the `CATALOG.031` of the exchange set is there. Without it, a cell that was cut off is
  noticed only if the cell states how many records it has; some producers leave that empty.
* **Units**: a cell must have its depths and heights in metres, as every ENC does. One in feet or
  fathoms is refused; with `--ignore-errors` it is left out.
* **Very small objects**: an object smaller than the finest step of the map tiles that hold it is drawn one
  step long, so it is not lost; the report counts them (`enlarged-to-grid`). Only a depth area that small is
  left out: enlarged, it could cover land.
* **GeoJSON**: the property `s57` (or `class`) names the S-57 class, the other properties are its
  attributes; the third coordinate of a point is its depth.
  A list attribute such as `COLOUR` or `CATLMK` may be `[4, 1]`, `"4,1"` or a single number.
* **Classes and attributes** the chart format does not have are left out and named in the report.
* **Depth areas** need depths between -20 and 12000 m. If a depth area has only one of its two
  limits, the other is set 0.1 m away (a warning in the report says so).
* **Water is never drawn over land**: land is cut out of a depth area that overlaps it. A depth
  area inside another one is cut out of the outer one.
* **Added if the input has none**: coastlines around land areas and a coverage area. Traffic
  lanes with a direction get arrows.
* **One-way recommended tracks and deep-water routes** drawn as lines get arrows too, and **recommended traffic lane
  points** are written as an arrow along their direction (an octagon when the chart gives none), because
  plotters draw them as an arrow to the north.
* **Radio reporting points** marked inbound or outbound are written as one-way, because plotters draw a
  direction only for one-way and two-way points. The original value is kept in the information text.
* **Names and texts** are stored with Western European letters (Latin-1). A name with other letters is replaced by
  the national name (`NOBJNM`) if that has only such letters. Otherwise it is written in Latin letters: Russian by
  BGN/PCGN ("Vyborg"), Polish, Czech and similar letters without their marks ("Swinoujscie"). The report gives
  examples and names letters that could only be written as `?`. The table is `data/letters.tsv`.
* **Clearances, depths, names and bottom types as text**: a plotter draws no text from an attribute, so the converter writes
  the texts into the chart, with the wording of the IHO S-101 portrayal as the guide: the clearance of bridges and
  overhead cables (`H=18MT`, bridges that open `CLOSED=3.9MT OPEN=20MT`), the depth of wrecks, rocks and obstructions
  (`7.9MT`), the dredged depth, names of buoys, beacons, lights and landmarks, the kind of bottom (`S`, `Wd`) and light
  descriptions (`Fl(2) R 9s`). The clearance stands where the bridge crosses the water. Texts are left out where they would
  cover each other, the lowest clearance and the shallowest depth come first; the report counts texts without
  room. The value is always there when you tap the object.
* **Clearances and depths are never written better than they are**: the chart format stores 0.1 m, so a clearance of 5.98 m
  becomes 5.9 m, not 6.0 m.
* **Limits of zones** (cable, restricted, anchorage, military areas and others) are drawn only where they are a limit: not along the
  shore, not between two areas of one zone and not where the source chart ends.
* **Roads** given as areas are written as their outline, because plotters draw roads only as lines. The category of
  the road (`CATROD`) sets the colour. Like wind turbines, roads show only with all chart details on.
* **Sea areas** are written as their name only. Plotters would draw an outline around them that looks like a limit.
  A sea area with an information text (for example river depths) keeps its shape, because a plotter can show the
  text only for an area. One without a name or a text is left out and named in the report.
* **Wind turbines and wind farm outlines** are drawn only when the chart details of the plotter are set to
  show everything. The standard setting hides them.
* **Usage bands**: cells of two or more S-57 usage bands (the third character of the cell name,
  1 overview to 6 berthing) get separate zoom levels. Each place shows the band made for the
  zoom level, or the nearest one that covers it.
* **Marks missing when zoomed out?** Coarser charts often leave out rocks, wrecks and buoys that the more
  detailed charts hold. `--promote-marks` shows them one zoom step earlier, so dangers and marked channels
  are visible on the wider view used for planning and coastal passages. Coastline and depths stay those of
  the coarser chart, and marks the source reserves for larger scales stay hidden: water without a mark is
  not proven clear. The option is off by default because the view gets busier.

## Sonar chart files (experimental)

If you have your own depth survey, enc2nvx can also write sonar chart files (`.nv3`) from it. They
have been tried on one plotter, with a small made-up survey.

**Switch the sonar chart option off when you leave the area of your survey.** While it is on, the plotter
shows only its coarse built-in map elsewhere, and also when you zoom out: your charts with their rocks,
wrecks and depths are not shown there.

```sh
enc2nvx ENC_ROOT --sonar survey.geojson --out card
```

With its sonar chart option on, a plotter shows only the `.nv3` files of a card, and only those. They
are therefore complete charts: the same charts as the `.nv2` files, with depth areas (`DEPARE`),
contours (`DEPCNT`) and soundings (`SOUNDG`) taken from the survey data where its depth areas
cover the chart. The survey data is ENC, SENC or GeoJSON; repeat `--sonar` for more inputs.

* Other classes in the survey data are ignored (named in `sonar.txt`).
* Survey data without depth areas replaces nothing: its contours and soundings are added.
* The land of the chart stays: survey data over land is cut away.
* Only the chart tiles that hold survey data are written, with all more detailed tiles that lie on them.
  Charts are not copied where there is no survey data (see the warning above).
* `sonar.txt` and `sonar.jsn` are the reports of these files.

## The seal

You can skip this section: the default works without any setting.

Every chart file carries a small seal, computed from a *chart key* and a fixed *mix constant*. A
plotter refuses a file whose seal does not match. By default all charts get the same public key, so
they are not tied to an SD card or a plotter. Three options change this:

| option | what |
|---|---|
| `--seal-cid HEX` | ties the charts to **one SD card**: they load only from that card. The value is the card's own identifier, 32 hex digits, exactly as the system reports it. On Linux with a built-in card slot it is usually in `/sys/block/mmcblk0/device/cid`; most USB card readers do not show it. The last byte is a check byte, which enc2nvx recomputes. |
| `--seal-key HEX` | sets the chart key itself, 4 to 56 bytes, used as given. Default: twenty ASCII `0` (`3030...30`). Not together with `--seal-cid`. |
| `--seal-mix HEX` | sets the mix constant, 4 bytes. Default: `fa12340b`, the same for every card. |

Hex values may have a leading `0x`, spaces and any case. enc2nvx stores no keys, and the reports do
not contain them.

## Development

`scripts/check.sh` runs format, lints, tests, the command line test and the dependency policy
(needs `cargo-deny`). `tests/data/<case>/` holds the expected charts and report of
`tests/data/<case>.geojson`. The tables in `data/` are built into the program.

Versions are git tags in semantic versioning (`v0.2.0`). The program takes its version from
`git describe` when it is built and shows it in `--version`, `--help` and the reports:

| version | built from |
|---|---|
| `0.2.0` | the tag `v0.2.0` |
| `0.2.0-3-g1a2b3c4` | revision `1a2b3c4`, three commits after the tag |
| `...-dirty` | the same, with uncommitted changes |
| `1a2b3c4` | that revision, in a clone without tags |
| `0.2.0+nogit` | a source archive without git (version from `Cargo.toml`) |

For a release, set `version` in `Cargo.toml`, commit, then `git tag -a v0.2.0 -m "enc2nvx 0.2.0"`.
`scripts/check.sh` fails if the tag and `Cargo.toml` differ.

## License and dependencies

AGPL-3.0-or-later (see `COPYING`).

Only source code is released. The program links these native libraries of your system: GDAL 3.4 or
later with its S-57 driver (MIT) and GEOS 3.10 or later (LGPL-2.1). Your GDAL may bring in more libraries under
other licenses, which matters if you distribute a binary.

| direct Rust dependency | license |
|---|---|
| `gdal`, `gdal-sys` | MIT |
| `blowfish` | MIT or Apache-2.0 |
| `serde_json` | MIT or Apache-2.0 |

`cargo tree --format '{p} {l}'` lists all of them; `cargo deny check` tests their licenses against
`deny.toml`.
