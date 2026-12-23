#!/usr/bin/env python3
"""The licences of the Rust libraries that OxiTone uses.

  notices.py write FILE   the notices of everything linked into the program,
                          for the packages
  notices.py check        fails unless docs/Credits.md names every direct
                          dependency with its licence, and no other

Both read the manifests through cargo, so the locked libraries have to be
downloaded already or be downloadable.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGET = "x86_64-unknown-linux-gnu"
LICENCE_FILE = re.compile(r"(licen[cs]e|copying|copyright|notice|unlicense)", re.I)
# Libraries whose manifest does not say it, and where it is written instead.
UNDECLARED = {"demucs-core": "Apache-2.0"}  # LICENSE in the repository's root

MIT = """\
Permission is hereby granted, free of charge, to any person obtaining a copy of
this software and associated documentation files (the "Software"), to deal in
the Software without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software is furnished to do so,
subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS
FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN
AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION
WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
"""


# In the program, but not a library: the networks for ONNX Runtime.
DEMUCS = "Demucs (the networks for ONNX Runtime are exported from it): MIT\n" \
    "    https://github.com/adefossez/demucs\n" \
    "    Copyright (c) Meta Platforms, Inc. and affiliates.\n"


def cargo(*args):
    done = subprocess.run(["cargo", *args], cwd=ROOT, stdout=subprocess.PIPE, text=True)
    if done.returncode:
        sys.exit(done.returncode)
    return done.stdout


def metadata(*args):
    return json.loads(cargo("metadata", "--format-version", "1", *args))


def licence(package):
    return package["license"] or UNDECLARED.get(package["name"])


def direct(meta):
    """Name and licence of every library that a manifest of ours names."""
    ours = set(meta["workspace_members"])
    names = {
        dependency["name"]
        for package in meta["packages"]
        if package["id"] in ours
        for dependency in package["dependencies"]
        if not dependency.get("path")
    }
    return {p["name"]: licence(p) for p in meta["packages"] if p["name"] in names}


def check():
    text = (ROOT / "docs/Credits.md").read_text()
    table = text.split("## Libraries", 1)[1]
    rows = re.findall(r"^\| (`[^|]+) \|[^|]*\| ([^|]+) \|", table, re.M)
    named = {name: terms for names, terms in rows for name in re.findall(r"`([^`]+)`", names)}
    wanted = direct(metadata("--locked"))
    faults = [f"{n} ({wanted[n]}) is missing" for n in sorted(wanted.keys() - named.keys())]
    faults += [f"{n} is not a direct dependency" for n in sorted(named.keys() - wanted.keys())]
    faults += [
        f"{n} is under {wanted[n]}, not {named[n]}"
        for n in sorted(wanted.keys() & named.keys())
        if wanted[n] != named[n]
    ]
    if faults:
        sys.exit("docs/Credits.md: " + "\ndocs/Credits.md: ".join(faults))
    print(f"docs/Credits.md names all {len(wanted)} direct dependencies")


def texts(package):
    """The licence files that come with a library."""
    folder = Path(package["manifest_path"]).parent
    found = [f for f in sorted(folder.iterdir()) if LICENCE_FILE.match(f.name)]
    if not found and package["name"] in UNDECLARED:
        found = [f for f in sorted(folder.parent.iterdir()) if LICENCE_FILE.match(f.name)]
    files = [g for f in found for g in (sorted(f.iterdir()) if f.is_dir() else [f])]
    # Slint offers three licences. OxiTone uses the GPL, which is its own too.
    files = [f for f in files if "LicenseRef-Slint" not in f.name and "GPL-3" not in f.name]
    return [f.read_text(errors="replace").strip() + "\n" for f in files]


def write(path):
    linked = set()
    # Not --locked: a build has just stamped its version into Cargo.toml, and the
    # lock file still has the old one.
    tree = cargo("tree", "-p", "oxitone-app", "--target", TARGET,
                 "-e", "normal,no-proc-macro", "--prefix", "none", "-f", "{p}")
    for line in tree.splitlines():
        name, version = line.split()[:2]
        linked.add((name, version.removeprefix("v")))
    packages = [
        p for p in metadata()["packages"]
        if (p["name"], p["version"]) in linked and not p["name"].startswith("oxitone")
    ]
    packages.sort(key=lambda p: (p["name"], p["version"]))

    users, bare = {}, []
    for p in packages:
        own = texts(p)
        for text in own:
            # The same licence with other line breaks is printed once.
            users.setdefault(" ".join(text.split()), (text, []))[1].append(p["name"])
        if not own and "GPL-3.0" not in licence(p):
            bare.append(p)

    line = "=" * 78 + "\n"
    out = ["Libraries linked into OxiTone, and their licences. Where several are offered,\n"
           "each may be chosen. Made by packaging/notices.py.\n\n"]
    for p in packages:
        out.append(f"{p['name']} {p['version']}: {licence(p)}\n    {p['repository'] or p['source']}\n")
    out += [DEMUCS]
    for text, names in users.values():
        out += ["\n", line, "Used by: ", ", ".join(sorted(set(names))), "\n", line, "\n", text]
    if bare:
        out += ["\n", line, "Demucs, and libraries that come without a file of their licence, with their authors.\n",
                "The texts of the licences they name are above; the MIT licence follows.\n", line, "\n"]
        for p in bare:
            authors = ", ".join(p["authors"]) or "the authors of " + p["name"]
            out.append(f"{p['name']} {p['version']} ({licence(p)}), copyright {authors}\n")
        out += ["\n", MIT]
    Path(path).parent.mkdir(parents=True, exist_ok=True)
    Path(path).write_text("".join(out))
    print(f"{path}: {len(packages)} libraries, {len(users)} texts, {len(bare)} without one")


if __name__ == "__main__":
    if sys.argv[1:] == ["check"]:
        check()
    elif len(sys.argv) == 3 and sys.argv[1] == "write":
        write(sys.argv[2])
    else:
        sys.exit(__doc__)
