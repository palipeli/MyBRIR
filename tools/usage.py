#!/usr/bin/env python3
"""Draws what `MYBRIR_PART=usability` has written down: memory and processor time of a whole use, step by step, as one SVG.
`tools/usage.py DIR [OUT.svg]` (default DIR/usage.svg)."""
import csv, html, os, sys

folder = sys.argv[1]
out = sys.argv[2] if len(sys.argv) > 2 else os.path.join(folder, "usage.svg")
samples = [[float(v) for v in r] for r in list(csv.reader(open(f"{folder}/usage.csv")))[1:]]
steps = list(csv.DictReader(open(f"{folder}/steps.csv")))
W, H, LEFT, TOP, GAP = 1400, 250, 52, 46, 46
end = samples[-1][0]
x = lambda t: LEFT + (W - LEFT - 12) * t / end
# The share of a core over a quarter of a second around each sample.
cpu = []
for i in range(len(samples)):
    a, b = samples[max(0, i - 2)], samples[min(len(samples) - 1, i + 3)]
    cpu.append((samples[i][0], 100 * (b[2] - a[2]) / max(1e-3, b[0] - a[0])))
parts = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {2 * H + TOP + GAP + 30}" font-family="-apple-system, sans-serif" font-size="11">',
         f'<rect width="100%" height="100%" fill="#fff"/><text x="{LEFT}" y="18" font-size="14" font-weight="600" fill="#1f2937">MyBRIR in use: memory and CPU, simulated sound</text>']
names = []
for s in steps:
    if not names or names[-1][0] != s["journey"]:
        names.append([s["journey"], float(s["from"]), float(s["to"])])
    names[-1][2] = float(s["to"])
for i, (name, a, b) in enumerate(names):
    if i % 2 == 0:
        parts.append(f'<rect x="{x(a):.1f}" y="{TOP - 14}" width="{x(b) - x(a):.1f}" height="{2 * H + GAP + 14}" fill="#f3f4f6"/>')
    parts.append(f'<text x="{x(a) + 4:.1f}" y="{TOP - 3}" fill="#6b7280">{html.escape(name)}</text>')
for k, (title, line, colour) in enumerate([("MB", [(s[0], s[1]) for s in samples], "#2563eb"), ("% of a core", cpu, "#c2410c")]):
    top = TOP + k * (H + GAP)
    most = max(v for _, v in line)
    step = next(s for s in (10, 20, 25, 50, 100) if most / s <= 6)
    full = step * (int(most / step) + 1)
    y = lambda v: top + H * (1 - v / full)
    for v in range(0, full + 1, step):
        parts.append(f'<line x1="{LEFT}" x2="{W - 12}" y1="{y(v):.1f}" y2="{y(v):.1f}" stroke="#d1d5db" stroke-width=".6"/><text x="{LEFT - 6}" y="{y(v) + 4:.1f}" text-anchor="end" fill="#6b7280">{v}</text>')
    parts.append(f'<text x="{W - 14}" y="{top + 12}" text-anchor="end" fill="{colour}" font-weight="600">{title}</text>')
    parts.append(f'<polyline fill="none" stroke="{colour}" stroke-width="1.4" points="' + " ".join(f"{x(t):.1f},{y(v):.1f}" for t, v in line) + '"/>')
parts.append(f'<text x="{W - 14}" y="{2 * H + TOP + GAP + 20}" text-anchor="end" fill="#6b7280">{end:.0f} seconds, {len(steps)} steps</text></svg>')
open(out, "w").write("\n".join(parts))
print(out)
