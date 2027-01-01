# enc2nvx

> **NOT FOR NAVIGATION.** This is a private research project. It cannot make valid ENCs or any other
> official chart. Whatever it writes is **not** a proven ENC, even if it was made from one:
> it is not checked or approved by any hydrographic office, does not meet the carriage requirements
> for ships, and must never be used to navigate or to plan a passage.
>
> Rocks, depths, marks and other dangers can be missing, moved or drawn wrongly, without any warning.
> Navigate only with official, up-to-date charts. There is no warranty (see `COPYING`).

Research on converting electronic chart data into a file format that can be read by many commercial
marine chart plotters capable of displaying Navionics type maps.

You give it official electronic charts (S-57 ENC, or the SENC files of OpenCPN) or your own chart
data (GeoJSON). It writes chart files in the nv2 format, for plotters that read charts from a
folder `Navionic/Charts` on an SD card.

**Status: early development.** Converted charts were loaded and drawn on a Simrad Go7 plotter running
B&G Vulcan firmware with stock MFDapp and unmodified Navionics library.
Other models and software versions are untested, so your plotter may not show them.

This README describes version 0.3.7.

This is an independent project. It is not affiliated with, endorsed or supported by any maker of
charts or plotters. Product names and trademarks belong to their owners.

## Command line options

This is the text of `enc2nvx --help`:

```text
usage: enc2nvx INPUT... --out DIR [options]
       enc2nvx activate DIR --card-id HEX|auto [--valid-until YYYY-MM-DD]
                        [--vendor TEXT] [--chart-title TEXT]
       enc2nvx raster SOURCE --out DIR [--bbox W S E N] [options]

examples:
  enc2nvx ENC_ROOT --out card
  enc2nvx ENC_ROOT harbour.S57 notes.geojson --out card
  enc2nvx ENC_ROOT --out card --card-id auto
  enc2nvx raster harbour.mbtiles --out card

INPUT: one or more files or directories, formats mixed as you like:
  ENC cells (.000) with their update files (.001, .002 ...), which are applied; a
    missing or damaged one is an error; a cell withdrawn by its producer is left out
  OpenCPN SENC cells
  GeoJSON files (.geojson); together with cells they are drawn on all zoom levels
  directories, such as ENC_ROOT: everything of the above in them is converted

Sonar charts: with --sonar the survey data in INPUT also goes into sonar chart files
(.nv3), which a plotter draws when its sonar chart option is on. They are complete
charts; where the depth areas of the survey data cover them, their depth areas,
contours and soundings come from the survey data (ENC, SENC or GeoJSON with the
classes DEPARE, DEPCNT, SOUNDG; other classes are ignored). Only the area around the
survey is written: elsewhere, and zoomed out, a plotter shows its built-in map until
the sonar chart option is switched off.

The chart files are written to DIR/Navionic/Charts. DIR/report.txt lists what was
converted and what was left out (DIR/report.jsn: the same for programs);
DIR/sonar.txt and sonar.jsn are the reports of the sonar chart files.

Validity: charts get old. With --card-id, DIR also gets a file that tells the plotter
until when the charts are valid (one year, or --valid-until). While they are valid, a
plotter offers its depth options, such as shallow water; afterwards it asks for an
update. The file is made for one SD card and does not work on another one; the charts
do not depend on it. The command activate writes it for charts converted before
(DIR: the card directory, or the SD card itself) and changes no chart.

Pictures: the command raster puts your own satellite or aerial pictures onto a card with
charts of this program, as the photo layer of the plotter. SOURCE is an MBTiles file, a
PMTiles file (version 3) or a directory zoom/column/row.png (also .jpg, .webp) of
WebMercator tiles, as gdal2tiles, QGIS or MOBAC write it. The charts are not changed.
Charts added later get the pictures, too. Without charts in DIR a small empty one is
made. DIR/raster.txt lists the layers.

options of raster (output directory, date, threads and seal options are as below):
  --bbox W S E N     the area: west, south, east, north in degrees (default: the area the
                     file says it covers; a directory does not say it)
  --levels A-B       detail of the pictures: 1 (about 1.2 m per pixel in the middle
                     latitudes) to 9 (300 m), each twice as coarse as the one before
                     (default: 1-4). With 1-9 they also show when zoomed out; the
                     source needs its coarse zooms for that
  --name NAME        name of the layer, up to 8 letters, digits or _ (default: PHOTO); a
                     card can hold several
  --attribution TEXT who made the pictures (default: what the source says); it is kept in
                     raster.txt, the plotter does not show it
  --rows auto|xyz|tms
                     directory: rows count from the north (xyz) or from the south (tms);
                     auto finds it out (default)
  --max-size MB      stop if the pictures need more (default: 2000)

options:
  -o, --out DIR      output directory (required): new, empty, or with charts of the same key
                     in DIR/Navionic/Charts; the new charts are added to those
  --sonar INPUT      survey data for sonar chart files (experimental); switch the
                     sonar chart option off away from the survey: detailed charts are
                     hidden there; repeat it for more inputs
  --on-top           for a directory (a card) that also holds other charts of the same
                     waters: show the new charts over them wherever they have data.
                     Without it the plotter picks one of the charts, which also hides
                     the others beside its own data. The new charts go into
                     DIR/Navionic/Charts/ENCMBM. At the edge of their coverage, and
                     zoomed out until it is small on the screen, the other charts stay
                     visible. Not together with --sonar
  --overwrite        replace charts and reports of the same name in DIR; without it
                     nothing that exists is changed. Other files stay in any case
  --force            the same as --overwrite
  --default-class CLASS
                     the S-57 class of the GeoJSON features that name none, for example
                     LNDARE. Default: such features are left out, and a file in which no
                     feature names its class is refused
  --ignore-errors    convert although update files are missing or damaged or a cell
                     cannot be read: such a cell is as of its last good update or
                     left out; report.txt names every error (exit code 2)
  --vendor TEXT      vendor name stored in the chart files (default: enc2nvx)
  --chart-title TEXT title stored in the chart files (default: the corners
                     of the chart area)
  --card-id HEX|auto store until when the charts are valid, for this SD card: its id, 32
                     hex digits as the operating system reports them, or auto = read
                     it from the card in the built-in reader (Linux)
  --valid-until YYYY-MM-DD
                     last day the charts are valid (default: one year after --date)
  -h, --help         show this help
  -V, --version      show the version

advanced options (normally not needed):
  --date YYYYMMDDHHMMSS
                     chart date, UTC (default: now); the same input, options,
                     program version and date always give the same files
  --producer TEXT    the same as --vendor
  --sub-cid HEX|auto the same as --card-id
  --expiration YYYY-MM-DD
                     the same as --valid-until
  --threads N        number of CPU threads (default: all); does not change the result
  --max-blocks N     split a chart into several files of at most N map tiles each
                     (default: no split)
  --zmin N           zoom level of the detailed tiles (default: 6); higher = larger
                     tiles; not used if the input has several usage bands
  --overview N       coarsest zoom level with an overview (default: 11, 0 = none)
  --no-usage-bands   treat all cells as one scale; by default each S-57 usage band
                     (overview ... berthing) gets its own zoom levels
  --promote-marks    show rocks, wrecks, obstructions, buoys, beacons and lights one
                     zoom step earlier when zooming in. Benefit: dangers and marked
                     channels are already visible on the wider view used for planning
                     and coastal passages, where the coarser chart often leaves them
                     out. Coastline and depths stay those of the coarser chart, and
                     marks the source reserves for larger scales stay hidden: water
                     without a mark is not proven clear. Needs cells of several usage
                     bands. Off by default: the view gets busier, and good coarse
                     charts already hold the marks that matter
  --nested-areas cut|keep
                     a depth area inside another one: cut it out of the outer area
                     (default) or keep both as they are
  --seal-key HEX     chart key for the seal (hex), used verbatim. Default: the public demo
                     key, twenty ASCII '0' (3030...30); with it the chart loads in the chart
                     engine with no card. Mutually exclusive with --seal-cid
  --seal-cid HEX     bind the chart to one SD card: the card's own 16-byte identifier, exactly
                     as the operating system reports it (32 hex digits). Its last byte is a
                     check byte, recomputed for you, so the value needs no adjustment by hand.
                     The chart then loads only on that card. Mutually exclusive with --seal-key.
                     Per-card distribution is otherwise outside this tool's scope
  --seal-mix HEX     mix constant for the seal (hex, 4 bytes). Default: fa12340b, derived
                     from the demo cell's own clear bytes (S_tail XOR K_tail). It is a
                     fixed interoperability constant the chart engine uses, the same for
                     every card; normally leave it unset. Accepts spaces and a leading 0x,
                     any case

The charts are NOT FOR NAVIGATION: use official charts to navigate.

exit codes:
  0  charts written, nothing left out
  2  charts written, but some features were left out or errors ignored
     (see report.txt); raster: a part of the area has no pictures
  1  error, no charts written

license: AGPL-3.0-or-later (GNU Affero General Public License, version 3 or
  later), <https://www.gnu.org/licenses/agpl-3.0.html>. This is free software: you
  may change and redistribute it under that license. There is no warranty.
```

## Step by step

You need a computer with Linux or Windows, a spare SD card that your plotter can read, and an internet
connection. Commands are typed in a terminal.

### 1. Install

Download the file for your system from the
[release page](https://github.com/aalarchiv/enc2nvx/releases/latest). Everything the program needs is
inside.

| system | file | how |
|---|---|---|
| Debian 12, Ubuntu 22.04 and later | `enc2nvx_..._amd64.deb` (PC) or `..._arm64.deb` (such as Raspberry Pi, 64 bit) | `sudo apt install ./enc2nvx_*.deb` |
| Arch Linux | `PKGBUILD` in `packaging/arch` | copy it into an empty folder, there: `makepkg -si` |
| other Linux | `enc2nvx-...-linux-....tar.gz` | unpack it, then `sudo cp enc2nvx-*/enc2nvx /usr/local/bin/` |
| Windows 10 and 11 | `enc2nvx-...-windows-x86_64.zip` | unpack it, open the folder, right-click into it and choose "Open in Terminal"; type `.\enc2nvx` instead of `enc2nvx` in the commands below |

The Windows program is not signed, so Windows may warn before it starts it. `SHA256SUMS` on the release page
has the checksums of all files. The Windows program is tested automatically, but was not yet tried by hand.
To build the program yourself, see [Build from source](#build-from-source).

```sh
enc2nvx --version
```

shows the version if all went well.

### 2. Try it

Download the tiny made-up chart
[smoke.geojson](https://github.com/aalarchiv/enc2nvx/raw/main/tests/data/smoke.geojson), open a
terminal in the download folder and convert it:

```sh
enc2nvx smoke.geojson --out test-card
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

Look into `report.txt`; missing depths and dangers come first. It is normal that a few objects are left out, because the chart format does
not have everything an ENC has.

### 5. Copy to the SD card

1. Use a spare, empty SD card. **Do not use a card with charts you bought**: you could damage it.
2. Copy the folder `Navionic` from `card` to the top level of the SD card, not into another folder.
   The charts are then in `Navionic/Charts` on the SD card.
3. Eject the SD card properly before you take it out.

### Optional: how long the charts are valid

Charts get old: marks are moved, depths change. You can store on the SD card until when your charts are
valid. While they are, the plotter offers its depth options, such as the shallow water colouring; after
that day it asks for an update. Take that as the reminder to download new charts and convert them again.

The information is made for one SD card. If your computer has a built-in SD card reader (Linux), put the
card in, copy the charts to it as in step 5, and type (replace the path by the one of your SD card):

```sh
enc2nvx activate /media/me/SDCARD --card-id auto
```

USB readers do not tell the id of the card; `--card-id` then needs the 32 digits. The charts are valid for one
year; `--valid-until 2027-06-30` sets another day. The year counts from the day of
the conversion, not from the age of the charts, so convert fresh ones. Everything else about the charts stays the same, and they are drawn
without this step, too.

This was tried on one plotter model. A card holding only the files enc2nvx writes was accepted and drawn.
Before the last day the plotter offered its depth options. After the last day the charts still draw, but the plotter switches the
depth options off and shows that the chart subscription has expired -- so depth settings made earlier are no longer applied. The
depth options also need the plotter to have a position fix; without one it reports a missing GPS signal whatever the validity.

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
| `--out card is not empty ... holds no charts` | Choose another name after `--out`. |
| `already holds ... pass --overwrite` | These charts are in the folder already. Add `--overwrite` to replace them, or choose another name after `--out`. |
| `has another key than the new charts` | The folder holds charts made for something else, for example for one SD card. Choose another name after `--out`. |
| an update file is missing or damaged, or a cell cannot be read | Download the charts again. If an old chart is better than none, add `--ignore-errors`; `report.txt` names what is out of date or missing. |
| `none of its ... feature(s) says what it is` | The GeoJSON file does not name S-57 classes: see `GeoJSON` in [What happens to the data](#what-happens-to-the-data). |
| `NOT IN THE CHART` | A depth area, a sounding, a danger or a mark is missing in the new chart. Look at the place in the official chart and keep it in mind. |
| the plotter does not show the charts | Check the folder names on the SD card, the chart source and the sonar chart option (steps 5 and 6). Zoom in to the area of the charts. Your plotter model may also not be supported. |
| wind turbines or roads are missing | Set the chart details of the plotter to show everything. |
| rocks, wrecks or buoys are missing when zoomed out | Convert again with `--promote-marks` (see [What happens to the data](#what-happens-to-the-data)). |

## What it does not do

* It only writes chart files, and with `--card-id` their validity. It does not decode, decrypt or copy existing nv2 charts. (It compares the key
  mark of the charts in the `--out` folder with its own, nothing more.)
* It does not read encrypted ENC cells (S-63).
* It writes no harbour guides, raster charts or user edits. Satellite and aerial pictures can be added as a
  layer, see [Your own satellite or aerial pictures](#your-own-satellite-or-aerial-pictures).
* Charts beyond 76 degrees north or south are refused; `--overview 9` converts them up to 82
  degrees, without the coarsest zoom levels.
* It does not cut GeoJSON shapes at the 180 degree meridian. A shape that crosses it must be split
  there (as RFC 7946 asks) or use longitudes beyond 180, such as 179.5 to 180.5. Charts on both sides
  of the meridian are fine, but have only been tried in software, not on a real plotter.

## More about converting

All options are listed under [Command line options](#command-line-options).

* The input is one or more files and folders, formats mixed: ENC cells (`.000`) with their updates,
  OpenCPN SENC cells, GeoJSON files (`.geojson`), and folders with any of them. For example:
  `enc2nvx ENC_ROOT harbour.S57 notes.geojson --out card`
* The folder after `--out` must be new or empty, or hold charts with the same key in `Navionic/Charts`;
  the new charts are then added to them. A folder with anything else is refused, because a plotter
  reads only charts of one key on a card.
* Nothing that exists is overwritten unless you add `--overwrite` (or `--force`, the same). It replaces
  charts and reports of the same name; all other files stay. Without it the reports of a second
  conversion are called `report2.txt` and `report2.jsn`.
* Convert charts of the same waters together, in one go. Where charts of separate conversions
  overlap, the plotter shows only one of them, not always the better one.
* The card already holds other charts of the same waters, with the same key? Convert into its directory
  with `--on-top`: the new charts are shown over the others wherever they have data.
* Convert into a folder on your computer and copy the result, not directly to the SD card.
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
* **Age of the charts**: `report.txt` and the console name the oldest and the newest cell with the date of issue
  and the last update. A warning comes when even the newest one is more than a year older than the
  chart date: then the whole set is probably out of date. One old cell alone is normal, a cell without changes keeps
  its date. Some producers write no date or always the same one; GeoJSON has none.
* **Units**: a cell must have its depths and heights in metres, as every ENC does. One in feet or
  fathoms is refused; with `--ignore-errors` it is left out.
* **Very small objects**: an object smaller than the finest step of the map tiles that hold it is drawn one
  step long, so it is not lost; the report counts them (`enlarged-to-grid`). Only a depth area that small is
  left out: enlarged, it could cover land.
* **GeoJSON**: the property `s57` (or `class`) names the S-57 class, the other properties are its
  attributes; the third coordinate of a point is its depth. For example a rock:
  `{"s57": "UWTROC", "VALSOU": 1.5}`. A feature without a class is left out, and a file without
  any class is refused: a track or a park must not become land. `--default-class LNDARE` gives one
  class to all features that have none.
  A list attribute such as `COLOUR` or `CATLMK` may be `[4, 1]`, `"4,1"` or a single number.
* **Inland charts** (rivers and canals): their own classes are read, such as the lateral buoys and beacons, landing stages
  and gauges. The side of the waterway that only inland charts give (`CATLAM` above 4) is named in the report; the plotter
  draws these marks by their colour and shape.
* **Classes and attributes** the chart format does not have are left out and named in the report.
* **Depth areas** need depths between -20 and 12000 m. If a depth area has only one of its two
  limits, the other is set 0.1 m away (a warning in the report says so).
* **Soundings** need a depth in the same range; one without is left out, not written as 0 m.
  Soundings deeper than 8191 m are stored in steps of 10 m.
* **Wrecks, rocks and obstructions** are always kept. A depth that cannot be right (text, or outside
  that range) is left out: the danger is in the chart without a depth, a warning names it, exit code 2.
* **Lost depths, dangers and marks** (depth areas, soundings, wrecks, rocks, obstructions, lights,
  buoys, beacons) head `report.txt` with their position and are named on the console.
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
* **Magnetic variation** is written as text, as on printed charts: `MAGNETIC VARIATION` with `4°E 2025 (9'E)` below it
  (value, year, yearly change), about every 8 nautical miles. The value is that of the source and its year, it is not
  calculated to today. Plotters would fill the areas of the source with solid magenta.
* **Local magnetic anomalies** are written as caution areas or caution marks with the text `MAGNETIC ANOMALY` and the
  value; tap the mark to read the text of the source. Many sources hold no anomalies at all: no mark on the
  chart does not mean that there is none.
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

## Your own satellite or aerial pictures

A plotter with a photo overlay can show your own pictures together with the charts:

```sh
enc2nvx raster harbour.mbtiles --out card
```

The source is an MBTiles file, a PMTiles file (version 3) or a directory of tiles (`zoom/column/row.png`, `.jpg` or
`.webp`), all in WebMercator, the usual grid of web maps. Other pictures with a position, such as GeoTIFF, can be
converted with GDAL:

```sh
gdal_translate -of MBTiles photo.tif harbour.mbtiles
gdaladdo -r average harbour.mbtiles 2 4 8 16
```

A PNG or JPEG with a world file (`.wld`, `.pgw`, `.jgw`) works the same way, but you must know its coordinate system and
add it to the first command, for example `-a_srs EPSG:25832` for UTM zone 32 north.

Then copy the folder `Navionic` to the SD card as in step 5 and switch the photo overlay on in the chart menu of the
plotter.

* **Use only pictures you may copy.** Most web map services allow viewing only. enc2nvx does not download any.
  The plotter does not show who made the pictures; `raster.txt` in the card directory keeps it.
* The charts are not changed. The pictures go to `Navionic/Charts/topdown`, next to each chart in the area comes a
  small index file (`.ap`), and `PHOTO.ck` opens the pictures. Copy all of them.
* A plotter shows pictures only where the card has a chart. Charts you convert into the same directory later get the
  pictures, too. A card without charts gets a small empty one, which hides the built-in map of the plotter around the
  pictures; it goes when you add real charts.
* `--bbox WEST SOUTH EAST NORTH` cuts out an area. One harbour needs a few MB, 30 x 30 km with the finest level about
  300 MB. The program stops above 2000 MB (`--max-size`).
* By default the pictures disappear when you zoom out far. `--levels 1-9` also writes coarse ones, up to a scale bar
  of about 10 nautical miles, if the source has them.
* Places without a picture show the chart. Along a slanted or round edge a narrow rim of the picture can be missing.
* A plotter draws the picture over the depth areas, the land and the lines of the chart, with the strength set in its menu.
  Buoys, lights, soundings and names stay on top of it. **Rocks, wrecks, depth contours and cables can be hidden.**
  Pictures also stay as bright as they are in the night mode of the plotter.
* Some plotters have built-in pictures of a few areas and show those instead.
* `--name` gives a set of pictures a name, so a card can hold several. Where two sets overlap, the one whose name comes
  last in the alphabet covers the other (`A_BASE` lies under `B_DETAIL`), whatever the order you add them in. It covers
  it fully: pictures are never mixed with each other. Without charts on the card the order is not
  certain. Give both the same `--levels`: a set without the level for a zoom step is not on top there. `--overwrite` replaces the set of that name.

Seen on one plotter (the one named at the top): pictures next to normal charts, next to charts made with `--on-top`, without
charts, and two overlapping sets.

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

## Build from source

This works on Linux with the libraries of the system: GDAL 3.4 to 3.12 and GEOS 3.10 or later. It was
tested on Debian 12 and Ubuntu 22.04 and 24.04.

```sh
sudo apt install build-essential curl pkg-config libgdal-dev libgeos-dev libsqlite3-dev
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

The second command installs Rust (1.85 or later is needed; the version in your Linux distribution is often
too old). Open a new terminal, go into the folder with the source code and type:

```sh
cargo install --locked --path .
```

`cargo install --locked --path . --features bundled` builds GDAL and GEOS into the program instead, as in the
packages. That takes about 20 minutes, needs `cmake` and `sqlite3` but no GDAL or GEOS on the system, and
works with any version of them. The exact bytes of a chart can depend on the version of GEOS.

## Development

`scripts/check.sh` runs format, lints, tests, the command line test and the dependency policy
(needs `cargo-deny`). `tests/data/<case>/` holds the expected charts and report of
`tests/data/<case>.geojson`. The tables in `data/` are built into the program.

Versions are git tags in semantic versioning (`v0.3.7`). The program takes its version from
`git describe` when it is built and shows it in `--version`, `--help` and the reports:

| version | built from |
|---|---|
| `0.3.7` | the tag `v0.3.7` |
| `0.3.7-3-g1a2b3c4` | revision `1a2b3c4`, three commits after the tag |
| `0.3.7-g1a2b3c4` | revision `1a2b3c4`, where git has no tag `v0.3.7` (version from `Cargo.toml`) |
| `...-dirty` | the same, with uncommitted changes |
| `0.3.7+nogit` | a source archive without git (version from `Cargo.toml`) |

Only the first one is a release. Every other build prints a warning that it is a development build, each time it runs.

`scripts/package.sh` builds, tests and packs the program for the system it runs on;
`scripts/package-linux.sh` and `packaging/arch/build.sh` do it in a container (docker). The GitHub workflow
`release` does all of them. Started by hand it only builds the packages; a new version tag also puts
them on the release page.

For a release, set `version` in `Cargo.toml`, `pkgver` in `packaging/arch/PKGBUILD` and the version at the top
of this README, commit, then
`git tag -a v0.3.7 -m "enc2nvx 0.3.7"` and push the tag. `scripts/check.sh` fails if they differ.

## License and dependencies

AGPL-3.0-or-later (see `COPYING`).

The packages contain GDAL with its S-57 driver and PROJ (MIT and other permissive licenses), SQLite (public domain),
GEOS (LGPL-2.1) and the Rust crates; `THIRD-PARTY.txt` in each package has all license texts. A program built
from source without the feature `bundled` links GDAL and GEOS of your system. Your GDAL may bring in more
libraries under other licenses, which matters if you distribute such a program.

| direct Rust dependency | license |
|---|---|
| `gdal`, `gdal-sys` | MIT |
| `blowfish` | MIT or Apache-2.0 |
| `serde_json` | MIT or Apache-2.0 |
| `flate2`, `image-webp`, `png` | MIT or Apache-2.0 |
| `zune-jpeg` | MIT, Apache-2.0 or Zlib |

`cargo tree --format '{p} {l}'` lists all of them; `cargo deny --all-features check` tests their licenses against
`deny.toml`.
