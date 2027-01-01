#!/usr/bin/env python3
"""The licences of everything that is in the app, as one text: `licences.py OUT`. Fails if one has no text and no name."""
import json, os, pathlib, subprocess, sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
meta = json.loads(subprocess.run(["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", "aarch64-apple-darwin"], cwd=ROOT, check=True, capture_output=True, text=True).stdout)
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
# What the app is built from, without what only builds or tests it.
todo, seen = [next(i for i, p in packages.items() if p["name"] == "mac-app")], set()
while todo:
    i = todo.pop()
    if i in seen: continue
    seen.add(i)
    todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
texts, unknown = {}, []
for p in sorted((packages[i] for i in seen), key=lambda p: p["name"]):
    folder = pathlib.Path(p["manifest_path"]).parent
    if p["source"] is None and "openjoc" not in p["name"] and "blitz" not in p["name"]: continue  # ours: LICENSE
    files = sorted(f for f in folder.iterdir() if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE", "COPYRIGHT")))
    if p.get("license_file"): files.append((folder / p["license_file"]).resolve())
    name = f"{p['name']} {p['version']} ({p['license'] or 'see below'}) {p['repository'] or ''}".strip()
    if not files and not p["license"]: unknown.append(name)
    text = "\n\n".join(dict.fromkeys(f.read_text(errors="replace").strip() for f in files)) or "No text comes with it; the licence is the one named."
    texts.setdefault(text, []).append(name)
if unknown: sys.exit(f"no licence known: {unknown}")
joc = ROOT / "crates/openjoc"
out = ["MyBRIR is licensed under the GNU AGPL 3.0 (LICENSE); its source is at https://github.com/palipeli/MyBRIR.\nIt contains the following parts of others.",
       "OpenJOC (Apache-2.0) https://github.com/chyinan/OpenJOC\n\n" + (joc / "LICENSE").read_text().strip() + "\n\n" + (joc / "THIRD_PARTY_NOTICES.md").read_text().strip(),
       "AutoEq, the headphone measurements (MIT) https://github.com/jaakkopasanen/AutoEq\n\n" + (ROOT / "crates/headphones/data/LICENSE-AutoEq").read_text().strip(),
       "Meslo LGS NF, the font (Apache-2.0) https://github.com/andreberg/Meslo-Font; its text is that of OpenJOC above."]
out += ["\n".join(names) + "\n\n" + text for text, names in texts.items()]
pathlib.Path(sys.argv[1]).write_text(("\n\n" + "-" * 100 + "\n\n").join(out) + "\n")
print(f"{len(seen)} crates, {len(texts)} texts, {os.path.getsize(sys.argv[1]) // 1024} KB")
