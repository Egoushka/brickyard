#!/usr/bin/env python3
"""Writes THIRD-PARTY-NOTICES.md: the licence texts of everything linked into a release build.

    python3 .github/notices.py            rewrite it
    python3 .github/notices.py --check    fail when it differs (tests/notices.rs runs this)
"""

import json
import os
import subprocess
import sys
from pathlib import Path

# The systems release builds are made for.
TARGETS = ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu", "aarch64-apple-darwin"]
ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "THIRD-PARTY-NOTICES.md"
LICENCE_FILES = ("license", "licence", "copying", "notice", "unlicense", "copyright")


def linked(target):
    """Packages that end up in the program for one target: normal dependencies, no build or dev ones."""
    meta = json.loads(
        subprocess.run(
            [os.environ.get("CARGO", "cargo"), "metadata", "--format-version", "1", "--locked",
             "--filter-platform", target],
            cwd=ROOT, check=True, stdout=subprocess.PIPE,
        ).stdout
    )
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    seen, todo = set(), [meta["resolve"]["root"]]
    while todo:
        for dep in nodes[todo.pop()]["deps"]:
            normal = any(k["kind"] is None for k in dep["dep_kinds"])
            macro = any("proc-macro" in t["kind"] for t in packages[dep["pkg"]]["targets"])
            if normal and not macro and dep["pkg"] not in seen:
                seen.add(dep["pkg"])
                todo.append(dep["pkg"])
    return [packages[i] for i in seen]


def texts(package):
    folder = Path(package["manifest_path"]).parent
    found = sorted(
        p for p in folder.iterdir() if p.is_file() and p.name.lower().startswith(LICENCE_FILES)
    )
    return [(p.name, p.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()) for p in found]


def notices():
    packages = {}
    for target in TARGETS:
        for p in linked(target):
            packages[(p["name"], p["version"])] = p
    # One entry per text: copies that differ only in line breaks and indentation are the same licence.
    by_words, bare = {}, []
    for (name, version), p in sorted(packages.items()):
        files = texts(p)
        if not files:
            bare.append(p)
        for _, text in files:
            by_words.setdefault(" ".join(text.split()), (text, []))[1].append(f"{name} {version}")
    out = [
        "# Third-party notices",
        "",
        "A brickyard release build contains the packages below, each under its own licence. SQLite, which is in",
        "the public domain, comes with libsqlite3-sys. This file is written by `.github/notices.py`; do not edit it.",
        "",
        "## Packages",
        "",
    ]
    for (name, version), p in sorted(packages.items()):
        licence = p["license"] or "see its licence text below"
        source = p["repository"] or p["homepage"] or f"https://crates.io/crates/{name}"
        out.append(f"- {name} {version}: {licence}. {source}")
    if bare:
        out += ["", "## Packages that ship no licence file", ""]
        for p in bare:
            authors = ", ".join(a.split(" <")[0] for a in p["authors"]) or "its authors"
            out.append(f"- {p['name']} {p['version']}: {p['license']}, copyright {authors}.")
        out += ["", "The texts of these licences appear below, as shipped by other packages."]
    out += ["", "## Licence texts"]
    for text, names in sorted(by_words.values(), key=lambda item: (item[1][0], item[0])):
        fence = "````" if "```" in text else "```"
        out += ["", "### " + ", ".join(names), "", fence + "text", text, fence]
    return "\n".join(line.rstrip() for line in "\n".join(out).split("\n")) + "\n"


if __name__ == "__main__":
    wanted = notices()
    if "--check" in sys.argv:
        if not OUT.exists() or OUT.read_text(encoding="utf-8") != wanted:
            sys.exit(f"{OUT.name} does not match Cargo.lock: run python3 .github/notices.py")
    else:
        OUT.write_text(wanted, encoding="utf-8")
