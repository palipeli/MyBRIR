#!/usr/bin/env python3
"""Who holds the heap: groups the output of `malloc_history PID -allBySize` (a process started with MallocStackLogging=lite) by
the innermost crate and by our nearest functions. `tools/memory.py FILE [OLDER FILE]`: with two, what has changed between them.
See AGENTS.md, 1.1: `STAGE_HOLD=NAME MYBRIR_PART=memory` holds a stage for a minute."""
import collections, re, sys

SKIP = {"core", "alloc", "std", "hashbrown", "dispatch2", "objc2", "block2", "smallvec", "servo_arc", "indexmap", "slab", "thin_vec", "bytes", "mybrir", "objc2_foundation", "objc2_app_kit", "objc2_core_foundation"}


def names(symbol):
    """The identifiers in a mangled Rust name, in their order."""
    out, i = [], 0
    while m := re.compile(r"(?<![0-9])([1-9][0-9]?)_?([A-Za-z_])").search(symbol, i):
        n, at = int(m[1]), m.start(2)
        word = symbol[at:at + n]
        if len(word) == n and re.fullmatch(r"\w+", word) and n > 1:
            out.append(word); i = at + n
        else:
            i = m.end(1)
    return out


def read(path):
    crates, places, count = collections.Counter(), collections.Counter(), collections.Counter()
    for line in open(path, errors="replace"):
        m = re.match(r"\s*(\d+) calls? for (\d+) bytes: (.*)", line)
        # Above that it is reserved address space, a stack or a mapped file.
        if not m or int(m[2]) / int(m[1]) > 16 << 20 or "mapped file" in line:
            continue
        frames = [names(f.split("(")[1].split(")")[1] if f.count("(") else f) for f in m[3].split(" | ") if "_R" in f]
        ours = [f for f in frames if f and f[0] not in SKIP]
        crate = ours[-1][0] if ours else "(macOS)"
        crates[crate] += int(m[2]); count[crate] += int(m[1])
        places[(crate, " < ".join("::".join(f[:5]) for f in reversed(ours[-3:])))] += int(m[2])
    return crates, places, count


a = read(sys.argv[1])
b = read(sys.argv[2]) if len(sys.argv) > 2 else (collections.Counter(),) * 3
mb = lambda v: v / 1048576
print(f"{mb(sum(a[0].values()) - sum(b[0].values())):.1f} MB")
for part, most in ((0, 20), (1, 50)):
    diff = {k: a[part][k] - b[part][k] for k in set(a[part]) | set(b[part])}
    for k, v in sorted(diff.items(), key=lambda p: -abs(p[1]))[:most]:
        print(f"{mb(v):7.2f}  " + (f"{a[2][k]:7d}  {k}" if part == 0 else k[1][:230]))
    print()
