#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Prints the license texts of everything that is linked into a program built with the feature
`bundled`: the Rust crates and the C / C++ libraries in them. Stops if a text is missing.

    python3 scripts/licenses.py [TARGET] > THIRD-PARTY.txt"""
import glob
import json
import os
import subprocess
import sys
import tarfile

# crates whose archive has no license file: a copy from their repository (packaging/licenses)
COPIES = {"gdal": "gdal.txt", "gdal-sys": "gdal.txt", "gdal-src": "gdal.txt", "geos-src": "geos-src.txt"}
HERE = os.path.dirname(os.path.abspath(__file__))
SQLITE = "SQLite is in the public domain, see https://www.sqlite.org/copyright.html\n"


def read(path):
    with open(path, encoding="utf-8", errors="replace") as f:
        return f.read()


def texts(folder):
    names = [n for n in sorted(os.listdir(folder))
             if n.upper().startswith(("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "UNLICENSE"))]
    return [read(os.path.join(folder, n)) for n in names if os.path.isfile(os.path.join(folder, n))]


def libraries(name, folder):
    """(title, text) of the C / C++ libraries inside a crate."""
    if name == "gdal-src":
        yield "GDAL and the libraries inside it", read(os.path.join(folder, "source", "LICENSE.TXT"))
    elif name == "geos-src":
        yield "GEOS", read(os.path.join(folder, "source", "COPYING"))
    elif name == "libsqlite3-sys":
        yield "SQLite", SQLITE
    elif name == "proj-sys":
        archive, = glob.glob(os.path.join(folder, "PROJSRC", "*.tar.gz"))
        with tarfile.open(archive) as t:
            member, = [m for m in t.getmembers() if m.name.count("/") <= 2 and m.name.endswith("/COPYING")]
            yield "PROJ", t.extractfile(member).read().decode("utf-8", "replace")


def main():
    target = sys.argv[1] if len(sys.argv) > 1 else next(
        line.split()[1] for line in subprocess.check_output(["rustc", "-vV"], text=True).splitlines()
        if line.startswith("host:"))
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--features", "bundled",
         "--filter-platform", target]))
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    todo, linked = [meta["resolve"]["root"]], set()
    while todo:  # what is linked: not the crates that are only used while building
        for dep in nodes[todo.pop()]["deps"]:
            if dep["pkg"] not in linked and any(k["kind"] is None for k in dep["dep_kinds"]):
                linked.add(dep["pkg"])
                todo.append(dep["pkg"])
    folders = {packages[i]["name"]: os.path.dirname(packages[i]["manifest_path"]) for i in linked}
    missing, out = [], []
    for pkg in sorted((packages[i] for i in linked), key=lambda p: p["name"]):
        name = pkg["name"]
        found = texts(folders[name])
        if not found and name in COPIES:
            found = [read(os.path.join(HERE, "..", "packaging", "licenses", COPIES[name]))]
        if not found:
            missing.append(f"{name} {pkg['version']} ({pkg['license']}, {pkg['repository']})")
        title = f"{name} {pkg['version']} -- {pkg['license'] or 'see the text'}"
        out += [(title, "\n".join(found))] + list(libraries(name, folders[name]))
    if missing:
        sys.exit("no license text for: " + ", ".join(missing))
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")
    print("enc2nvx is licensed under the AGPL-3.0-or-later (see COPYING). This program also contains:\n")
    print("\n".join(f"  {title}" for title, _ in out))
    for title, text in out:
        print(f"\n{'=' * 78}\n{title}\n{'=' * 78}\n\n{text.strip()}")


main()
