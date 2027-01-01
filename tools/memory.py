#!/usr/bin/env python3
"""Who holds the memory: groups the output of `malloc_history PID -allBySize` (a process started with MallocStackLogging=lite) by
the innermost crate and by our nearest functions. `tools/memory.py FILE [OLDER FILE]`: with two, what has changed between them.
Heap blocks and regions of other kinds (pictures, macOS's own) are listed apart. Mapped files are left out: they are not dirty.
See AGENTS.md, 1.1: `STAGE_HOLD=NAME MYBRIR_PART=memory` holds a stage for a minute."""
import collections, re, sys

SKIP = {"core", "alloc", "std", "hashbrown", "dispatch2", "objc2", "block2", "smallvec", "servo_arc", "indexmap", "slab", "thin_vec", "bytes", "mybrir", "objc2_foundation", "objc2_app_kit", "objc2_core_foundation"}
TOKEN = re.compile(r"s[0-9A-Za-z]*_(?=[0-9NCM])|B[0-9A-Za-z]*_|([0-9]+)_?")


def names(symbol):
    """The identifiers in a mangled Rust name (v0), in their order."""
    out, i = [], 2
    while i < len(symbol):
        m = TOKEN.match(symbol, i)
        if not m:
            i += 1
        elif m[1] and 0 < int(m[1]) <= len(symbol) - m.end():
            out.append(symbol[m.end():m.end() + int(m[1])])
            i = m.end() + int(m[1])
        else:
            i = m.end()
    return out


def read(path):
    """For heap and regions: bytes by crate and by place, and the number of blocks by crate."""
    found = [[collections.Counter() for _ in range(3)] for _ in range(2)]
    for line in open(path, errors="replace"):
        m = re.match(r"\s*(\d+) calls? for (\d+) bytes: (.*)", line)
        # Above that it is reserved address space, a stack or a mapped file.
        if not m or int(m[2]) / int(m[1]) > 32 << 20 or "mapped file" in line:
            continue
        heap = re.search(r"alloc|strdup|new", m[3].rsplit(" | ", 1)[-1]) is not None and "vm_alloc" not in m[3].rsplit(" | ", 1)[-1]
        crates, places, count = found[0 if heap else 1]
        frames = [names(s) for s in re.findall(r"\) (_R\w+)", m[3])]
        ours = [f for f in frames if f and f[0] not in SKIP]
        crate = ours[-1][0] if ours else "(macOS)"
        crates[crate] += int(m[2]); count[crate] += int(m[1])
        # One after the other in the same function is one place.
        near = []
        for f in reversed(ours):
            n = "::".join(dict.fromkeys(f[:5]))
            if n not in near:
                near.append(n)
        places[crate + "\0" + " < ".join(near[:4])] += int(m[2])
    return found


a = read(sys.argv[1])
b = read(sys.argv[2]) if len(sys.argv) > 2 else [[collections.Counter()] * 3] * 2
mb = lambda v: v / 1048576
for kind, name in enumerate(("heap", "other regions")):
    print(f"== {name}: {mb(sum(a[kind][0].values()) - sum(b[kind][0].values())):.1f} MB")
    for part, most in ((0, 24 if kind == 0 else 8), (1, 70 if kind == 0 else 14)):
        diff = {k: a[kind][part][k] - b[kind][part][k] for k in set(a[kind][part]) | set(b[kind][part])}
        for k, v in sorted(diff.items(), key=lambda p: -abs(p[1]))[:most]:
            print(f"{mb(v):7.2f}  " + (f"{a[kind][2][k]:7d}  {k}" if part == 0 else k.split("\0")[1][:230]))
        print()
