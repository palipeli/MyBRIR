#!/usr/bin/env python3
"""Lists the files of ASH-Toolset that the app can download, and who made them, for `crates/page/src/app/datasets/`.

    tools/datasets.py [ASH-TOOLSET]     (default ../ASH-Toolset; the commit is the one in ash_data.rs)
"""

import csv, json, os, re, subprocess, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
REPO = sys.argv[1] if len(sys.argv) > 1 else f"{ROOT}/../ASH-Toolset"
OUT = f"{ROOT}/crates/page/src/app/datasets"
COMMIT = re.search(r'COMMIT: &str = "(\w+)"', open(f"{ROOT}/crates/page/src/app/ash_data.rs").read()).group(1)
# The same choice as `lists::kind_of`.
WANTED = re.compile(r"data/interim/(reverberation/datasets/AS-[^/]*\.npy|hrir/dh/h/.*\.npy|lf_brir/lf_brir_dataset_[a-p]\.npy|room_targets/room_targets_firs\.npy|"
                    r"headphone_comp/headphone_ear_comp_dataset\.npy|loudness_comp/loudness_comp_dataset\.npy|low_frequency_roll-off_compensation\.wav|"
                    r"hrir/intrp/hrir_averaged_reference\.npy|hrir/hrir_metadata\.csv|reverberation/reverberation_metadata_v3\.csv)")


def git(*args):
    return subprocess.run(["git", "-C", REPO, *args], check=True, capture_output=True).stdout.decode("utf-8-sig")


def rows(path):
    return list(csv.DictReader(git("show", f"{COMMIT}:{path}").splitlines(keepends=True)))


def main():
    files = []
    for line in git("-c", "core.quotepath=off", "ls-tree", "-r", "-l", COMMIT, "data/interim").splitlines():
        about, path = line.split("\t")
        _, _, sha, size = about.split()
        if WANTED.fullmatch(path):
            files.append(f"{sha} {size} {path}\n")
    open(f"{OUT}/files.txt", "w").write(f"{COMMIT}\n" + "".join(files))

    text = lambda s: " ".join(s.split())
    rooms, listeners = {}, {}
    for r in rows("data/interim/reverberation/reverberation_metadata_v3.csv"):
        key = (text(r["source_dataset"]), text(r["citation"]), text(r["citation_link"]))
        rooms.setdefault(key, []).append(r["id"])
    for r in rows("data/interim/hrir/hrir_metadata.csv"):
        key = (text(r["attribution"]), text(r["license"]))
        of = listeners.setdefault(r["dataset"] or "Other", [])
        if key not in of:
            of.append(key)
    json.dump({"rooms": [[*k, ids] for k, ids in rooms.items()], "listeners": listeners}, open(f"{OUT}/credits.json", "w"), ensure_ascii=False, indent=0)
    print(f"{len(files)} files, {len(rooms)} sources of rooms, {len(listeners)} datasets of listeners")


if __name__ == "__main__":
    main()
