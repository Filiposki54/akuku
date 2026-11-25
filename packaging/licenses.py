#!/usr/bin/env python3
import json, pathlib, subprocess, sys

target = sys.argv[1]
meta = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target]))
used = {n["id"] for n in meta["resolve"]["nodes"]}
for p in sorted((p for p in meta["packages"] if p["id"] in used and p["source"]), key=lambda p: p["name"]):
    print("=" * 72 + f"\n{p['name']} {p['version']}  ({p['license'] or 'see below'})\n{p['repository'] or ''}\n")
    folder = pathlib.Path(p["manifest_path"]).parent
    files = [f for f in sorted(folder.iterdir())
             if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE"))]
    for f in files:
        print(f"--- {f.name}\n{f.read_text(errors='replace').strip()}\n")
    if not files:
        print("Authors: " + (", ".join(a.split(" <")[0] for a in p["authors"]) or "see repository") + "\n")
