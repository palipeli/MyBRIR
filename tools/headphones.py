#!/usr/bin/env python3
"""AutoEq's headphone measurements for the app, each with the diffuse field of the rig it was measured on.

    tools/headphones.py fields DIR AUTOEQ   writes crates/headphones/data/fields.csv from the published curves in DIR
    tools/headphones.py pack AUTOEQ         writes crates/headphones/data/headphones.bin from a clone of jaakkopasanen/AutoEq

The clone needs only a part of the 4 GB: git clone --depth 1 --filter=blob:none --no-checkout, then
`git sparse-checkout set --no-cone /measurements/ /targets/ /LICENSE` and `git checkout`.

Nothing is left out without being named, and a measurement without a rig or without a diffuse field ends the program."""

import collections, csv, glob, math, os, re, struct, subprocess, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = f"{ROOT}/crates/headphones/data"
POINTS = 695
GRID = [20 * 1.01 ** i for i in range(POINTS)]

# ---- Diffuse fields ----------------------------------------------------------------------------------------------

# Column in fields.csv, short name, what it is, from whom. The order is the order in the packed file.
FIELDS = [
    ("kemar_kb500x", "KEMAR, KB500x pinnae",
     "GRAS KEMAR with anthropometric pinnae (KB500x) and RA0045 ear simulators (IEC 711), measured in an HRTF laboratory",
     "Measured by oratory1990; diffuse field by listener, Blaine LaCross and oratory1990 (Headphones.com)"),
    ("kemar_kb006x", "KEMAR, KB006x pinnae",
     "GRAS KEMAR with the KB0065 pinna and RA0045 ear simulators (IEC 711)",
     "SONICOM HRTF dataset (Imperial College London); diffuse field by listener (Headphones.com)"),
    ("bk5128", "B&K 5128",
     "Br\u00fcel & Kj\u00e6r 5128 head and torso simulator",
     "Br\u00fcel & Kj\u00e6r's free-field data; diffuse field by oratory1990 and Blaine LaCross (Headphones.com)"),
    ("iem_711", "711 ear canal, human pinnae",
     "In-ears on an IEC 711 ear simulator: its ear canal with the average human outer ear, which an in-ear bypasses",
     "Headphones.com IEM diffuse field, for 711 couplers"),
    ("iem_5128", "5128 ear canal, human pinnae",
     "In-ears on the ear simulator of the B&K 5128 (type 4620): its ear canal with the average human outer ear",
     "Headphones.com IEM diffuse field, for the 5128"),
    ("hms_headroom", "HMS II.3",
     "HEAD acoustics HMS II.3 of Headphone.com and Innerfidelity: the correction that Headphone.com used on it, kept within the limits of ITU-T P.58, which this head complies with",
     "From Headphone.com's raw and compensated data (AutoEq); ITU-T P.58 (05/2013), table 3"),
    ("hms_p58", "HMS II.3 (ITU-T P.58)",
     "HEAD acoustics HMS II.3 of Rtings, whose ear measures unlike that of the other two: the diffuse-field response that ITU-T P.58 sets for this head",
     "ITU-T P.58 (05/2013), annex A"),
]

# https://forum.headphones.com/t/df-hrtfs-used-at-headphones-com/27095 (2026-11-02), as CSV from the sheets linked there.
SHEETS = {"kemar_kb500x": "kb500x_ra0045.csv", "kemar_kb006x": "kb0065.csv", "bk5128": "5128.csv", "iem_711": "iem711.csv", "iem_5128": "iem5128.csv"}

# ITU-T P.58 (05/2013), table 3: Hz, dB, upper and lower tolerance.
P58 = [(100, 0, 1, 1), (125, 0, 1, 1), (160, 0, 1, 1), (200, 0, 1, 1), (250, .5, 1, 1), (315, .5, 1, 1), (400, 1, 1, 1), (500, 1.5, 1.5, 1.5), (630, 2, 1.5, 1.5),
       (800, 4, 2, 2), (1000, 5, 2, 2), (1250, 6.5, 1.5, 2), (1600, 8, 1.5, 2), (2000, 10.5, 2, 1), (2500, 14, 2, 3), (3150, 12, 6, 1), (4000, 11.5, 6, 2), (5000, 11, 5, 2),
       (6300, 8, 2, 3), (8000, 6.5, 5, 4), (10000, 10.5, 0, 10), (12500, 4, 3, 3), (16000, 1, 4, 4), (20000, -3, 5, 5)]
# The same, annex A: interpolated, 12 to an octave.
P58_FINE = """97 0.0 103 0.0 109 0.0 115 0.0 122 0.0 130 0.0 137 0.0 145 0.0 154 0.0 163 0.0 173 0.0 183 0.0 194 0.0 205 0.1 218 0.2 230 0.3 244 0.4 259 0.5 274 0.5 290 0.5 307 0.5
325 0.6 345 0.7 365 0.8 387 0.9 410 1.1 434 1.2 460 1.3 487 1.4 516 1.6 546 1.7 579 1.8 613 1.9 649 2.2 688 2.7 729 3.2 772 3.7 818 4.1 866 4.3 917 4.6 972 4.9 1029 5.2 1090 5.5
1155 5.9 1223 6.3 1296 6.7 1372 7.0 1454 7.4 1540 7.7 1631 8.2 1728 8.8 1830 9.4 1939 10.1 2054 10.9 2175 11.7 2304 12.6 2441 13.6 2585 13.7 2738 13.3 2901 12.8 3073 12.2 3255 11.9
3447 11.8 3652 11.7 3868 11.6 4097 11.5 4340 11.3 4597 11.2 4870 11.1 5158 10.6 5464 9.9 5788 9.2 6131 8.4 6494 7.8 6879 7.5 7286 7.1 7718 6.7 8175 6.9 8660 7.8 9173 8.8 9716 9.9
10292 9.7 10902 8.2 11548 6.5 12232 4.7 12957 3.6 13725 3.0 14538 2.3 15399 1.5 16312 0.7 17278 -0.1 18302 -1.0 19387 -1.9 20535 -2.9 21752 -3.9"""


def along(points, f):
    """dB at a frequency, straight between the points over a logarithmic axis, level beyond them."""
    if f <= points[0][0]:
        return points[0][1]
    for (a, x), (b, y) in zip(points, points[1:]):
        if f <= b:
            return x + (y - x) * math.log(f / a) / math.log(b / a)
    return points[-1][1]


def curve(points):
    """On our grid, 0 dB at 1 kHz: only the shape of a diffuse field matters, for the level of a measurement is arbitrary."""
    at = along(points, 1000)
    return [along(points, f) - at for f in GRID]


def read(path):
    """Frequency and dB, of AutoEq's files and of the sheets."""
    out = []
    for line in csv.reader(open(path, encoding="utf-8")):
        try:
            out.append((float(line[0]), float(line[1])))
        except (ValueError, IndexError):
            if out:
                raise ValueError(f"{path}: not a number in {line}")
    if len(out) < 100:
        raise ValueError(f"{path}: only {len(out)} points")
    return out


def headroom(path):
    """Headphone.com's correction for its HMS II.3, kept within P.58: its level is the one that leaves the least outside."""
    own = [along(read(path), f) for f in GRID]
    low, high = ([along([(f, db + s * t) for f, db, *ts in P58 for t in [ts[i]]], f) for f in GRID] for s, i in ((-1, 1), (1, 0)))
    inside = [100 <= f <= 10000 for f in GRID]
    out_of = lambda by: sum((max(0, v + by - h) + max(0, l - v - by)) ** 2 for v, l, h, i in zip(own, low, high, inside) if i)
    by = min((i / 20 for i in range(200)), key=out_of)
    return [min(max(v + by, l), h) for v, l, h in zip(own, low, high)]


def fields(folder, autoeq):
    n = [float(x) for x in P58_FINE.split()]
    made = {name: curve(read(f"{folder}/{file}")) for name, file in SHEETS.items()}
    made["hms_headroom"] = curve(list(zip(GRID, headroom(f"{autoeq}/targets/Headphone.com Legacy original.csv"))))
    made["hms_p58"] = curve(list(zip(n[::2], n[1::2])))
    with open(f"{OUT}/fields.csv", "w") as f:
        f.write("frequency," + ",".join(k for k, *_ in FIELDS) + "\n")
        for i, hz in enumerate(GRID):
            f.write(f"{hz:.2f}," + ",".join(f"{made[k][i]:.2f}" for k, *_ in FIELDS) + "\n")
    print(f"fields.csv: {len(FIELDS)} curves of {POINTS} points")


# ---- Measurements ------------------------------------------------------------------------------------------------

FORMS = ["over-ear", "in-ear", "earbud"]
HMS = "HMS II.3"
# AutoEq's names of the rigs, and ours.
RIGS = {"711": "IEC 711 coupler", "": "IEC 711 coupler", "GRAS RA0045": "GRAS RA0045", "GRAS 43AC": "GRAS 43AC", "GRAS 43ACB": "GRAS 43AC", "GRAS GRAS 43AC": "GRAS 43AC",
        "GRAS 43AG": "GRAS 43AG", "GRAS 45BC": "GRAS KEMAR 45BC", "GRAS 45BC-10": "GRAS KEMAR 45BC-10", "KB501x + 711": "KB501x pinna, 711", "KB500x + 711": "KB500x pinna, 711",
        "KB006x + 711": "KB006x pinna, 711", "Bruel & Kjaer 5128": "B&K 5128", HMS: HMS}
COUPLERS = {"IEC 711 coupler", "GRAS RA0045", "GRAS 43AC"}
# AutoEq's own order of accuracy, best first (dbtools/update_result_indexes.py): source, then a rig or nothing.
BEST = {
    "over-ear": ["oratory1990", "Kuulokenurkka", "Super Review", "Auriculares Argentina", "kr0mka", "Filk", "RikudouGoku", "Regan Cipher", "DHRME", ("Rtings", "B&K 5128"), "HypetheSonics",
                 ("Rtings", HMS), "Innerfidelity", "Headphone.com Legacy"],
    "in-ear": ["oratory1990", ("HypetheSonics", "GRAS RA0045"), "Super Review", "freeryder05", "Harpo", "kr0mka", "Fahryst", "RikudouGoku", "Hi End Portable", "Bakkwatan", "Auriculares Argentina",
               "ToneDeafMonk", "Ted's Squig Hoard", "Regan Cipher", "Kazi", "Jaytiss", "DHRME", "Filk", ("Rtings", "B&K 5128"), ("HypetheSonics", "B&K 5128"), ("Rtings", HMS), "Innerfidelity",
               "Headphone.com Legacy"],
    "earbud": ["oratory1990", "HypetheSonics", ("Rtings", "B&K 5128"), "Super Review", "kr0mka", "Regan Cipher", "Kazi", "Innerfidelity", ("Rtings", HMS), "Headphone.com Legacy"],
}


def place(form, source, rig):
    for i, s in enumerate(BEST[form]):
        if s == source or s == (source, rig):
            return i
    raise ValueError(f"no place in the order for {source}, {form}, {rig}")


def rig_of(source, form, label):
    """The rig of a measurement. Where a reviewer's list only says "711" for an over-ear, it was measured on the pinna of the others."""
    rig = RIGS[label]
    if form == "over-ear" and rig in COUPLERS:
        return {"Filk": "KB006x pinna, 711", "Regan Cipher": "KB500x pinna, 711"}.get(source, "KB500x pinna, 711")
    return rig


def field_of(source, form, rig):
    """Its diffuse field. An in-ear sits in the ear canal and does not hear the pinna around it, whatever head that belongs to."""
    if form == "in-ear" or rig in COUPLERS:
        return "iem_5128" if rig == "B&K 5128" else "iem_711"
    if rig == HMS:
        return "hms_p58" if source == "Rtings" else "hms_headroom"
    return {"B&K 5128": "bk5128", "KB006x pinna, 711": "kemar_kb006x"}.get(rig, "kemar_kb500x")


def natural(name):
    """HD 600 before HD 1000."""
    return [(0, int(p), "") if p.isdigit() else (1, 0, p) for p in re.split(r"(\d+)", name.lower()) if p]


def squeeze(values):
    """Lossless: how far each value lies off the straight line through the two before it, in Rice's code with a parameter that follows
    the last values. 695 values of 0.01 dB become 300 bytes. Read by `headphones::unpack`."""
    bits, held, out = 0, 0, bytearray()

    def put(x, n):
        nonlocal bits, held
        bits, held = bits << n | x, held + n
        while held >= 8:
            held -= 8
            out.append(bits >> held & 255)
            bits &= (1 << held) - 1

    for v in values[:2]:
        put(v & 0xFFFF, 16)
    mean = 128
    for a, b, v in zip(values, values[1:], values[2:]):
        off = v - (2 * b - a)
        u = 2 * off if off >= 0 else -2 * off - 1
        k = max(0, (mean * 11 >> 7).bit_length() - 1)
        q = u >> k
        if q < 24:
            put((1 << q) - 1 << 1, q + 1)
            put(u & (1 << k) - 1, k)
        else:
            put((1 << 24) - 1, 24)
            put(u, 20)
        mean += u - (mean >> 3)
    if held:
        put(0, 8 - held)
    return bytes(out)


def pack(autoeq):
    commit, day = subprocess.run(["git", "-C", autoeq, "log", "-1", "--format=%H %cs"], check=True, capture_output=True, text=True).stdout.split()
    index = collections.defaultdict(collections.Counter)
    for path in glob.glob(f"{glob.escape(autoeq)}/measurements/*/name_index.tsv"):
        for r in csv.DictReader(open(path, encoding="utf-8"), delimiter="\t"):
            if r["form"] != "ignore" and r["name"]:
                index[os.path.basename(os.path.dirname(path)), r["form"], r["name"].lower()][r["rig"].strip()] += 1
    names = {k: i for i, (k, *_) in enumerate(FIELDS)}
    items, skipped = [], []
    for path in sorted(glob.glob(f"{glob.escape(autoeq)}/measurements/**/*.csv", recursive=True)):
        source, _, form, *rest = os.path.relpath(path, f"{autoeq}/measurements").split("/")
        name = rest[-1][:-4]
        # Both of AutoEq's folders are of the same laboratory; the file system of a Mac may have made one of them.
        if source == "rtings":
            source = "Rtings"
        if len(rest) == 2:
            label = rest[0]
        elif source in ("Innerfidelity", "Headphone.com Legacy"):
            label = HMS
        else:
            known = index[source, form, name.lower()]
            if not known:
                raise ValueError(f"no rig for {path}")
            label = known.most_common(1)[0][0]
        rig = rig_of(source, form, label)
        data = read(path)
        if len(data) != POINTS or any(abs(f - g) > 0.011 for (f, _), g in zip(data, GRID)):
            raise ValueError(f"another grid: {path}")
        values = [round(db * 100) for _, db in data]
        if not all(-32768 <= v <= 32767 for v in values):
            raise ValueError(f"out of range: {path}")
        items.append((name, place(form, source, rig), source, form, rig, names[field_of(source, form, rig)], values))
    items.sort(key=lambda i: (natural(i[0]), i[0], FORMS.index(i[3]), i[1], i[4]))

    text = bytearray()
    def string(s):
        b = s.encode()
        text.extend(b)
        return struct.pack("<IH", len(text) - len(b), len(b))
    sources, rigs = sorted({i[2] for i in items}, key=str.lower), sorted({i[4] for i in items}, key=str.lower)
    models, rows, data = bytearray(), bytearray(), bytearray()
    groups = collections.OrderedDict()
    for i in items:
        # One line for a model: those that differ in their form are different things.
        groups.setdefault((i[0], i[3]), []).append(i)
    at = 0
    for (name, _), group in groups.items():
        if len(group) > 255:
            raise ValueError(f"too many of {name}")
        models += string(name) + struct.pack("<HB", at, len(group))
        at += len(group)
        for _, _, source, form, rig, field, values in group:
            rows += struct.pack("<IBBBB", len(data), sources.index(source), FORMS.index(form), rigs.index(rig), field)
            data += squeeze(values)
    table = list(csv.DictReader(open(f"{OUT}/fields.csv")))
    curves = b"".join(struct.pack(f"<{POINTS}h", *(round(float(r[k]) * 100) for r in table)) for k, *_ in FIELDS)
    about = b"".join(string(x) for _, *words in FIELDS for x in words)
    listed = b"".join(string(x) for x in [*sources, *rigs])
    origin = string(commit) + string(day)
    parts = [curves, origin + about + listed, bytes(models), bytes(rows), bytes(data), bytes(text)]
    # Over all values in the order of the file, so that the reader's tests can tell that it unpacks every one of them as it was.
    total = 0
    for i in items:
        for v in i[6]:
            total = (total * 31 + (v & 0xFFFF)) & 0xFFFFFFFFFFFFFFFF
    head = struct.pack("<4sHHHHHHQ", b"MBHP", 1, len(groups), len(items), len(FIELDS), len(sources), len(rigs), total)
    offsets, where = [], len(head) + 4 * (len(parts) + 1)
    for p in parts:
        offsets.append(where)
        where += len(p)
    with open(f"{OUT}/headphones.bin", "wb") as f:
        f.write(head + struct.pack(f"<{len(parts) + 1}I", *offsets, where) + b"".join(parts))
    print(f"AutoEq {commit[:10]} of {day}: {len(items)} measurements of {len(groups)} models by {len(sources)} sources, {where / 1e6:.2f} MB")
    for (rig, form, field), n in sorted(collections.Counter((i[4], i[3], FIELDS[i[5]][1]) for i in items).items()):
        print(f"  {n:5} {form:9} {rig:22} {field}")


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["fields", folder, autoeq]:
            fields(folder, autoeq)
        case ["pack", autoeq]:
            pack(autoeq)
        case _:
            sys.exit(__doc__)
