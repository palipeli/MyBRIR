#!/usr/bin/env python3
"""Draws a page natively and compares it with Chrome's picture of it: DIR/NAME.{html,css,png}
from tools/page-reference/dump.py. Usage: tests/mac-page-compare.py DIR NAME dark|light"""
import os, subprocess, sys, numpy as np
from PIL import Image
root = os.path.dirname(os.path.dirname(os.path.abspath(__file__))); d, n, theme = sys.argv[1:4]
sys.path.insert(0, root + "/tools")
import re, ui
t = open(f"{d}/{n}.html").read()
mark = lambda m: m.group(0).replace("border-collapse", "border-collapse eq-rows", 1) if "eq-rows" not in m.group(0) and re.search(r"<tbody[^>]*>\s*<tr", m.group(0)) else m.group(0)
# The app shows the picture on a layer of its own; here it belongs to the page.
open(f"{d}/picture.css", "w").write('[data-theme="dark"][data-picture] body::before{background:var(--bg-image-dark) no-repeat center center;background-size:cover}[data-theme="light"][data-picture] body::before{background:var(--bg-image-light) no-repeat center center;background-size:cover}')
open(f"{d}/{n}-native.html", "w").write(ui.icons(re.sub(r"<table.*?</table>", mark, t, flags=re.S)))
ref = Image.open(f"{d}/{n}.png").convert("RGB"); w, h = ref.size
print(subprocess.run([f"{root}/target/release/page-shot", f"{d}/{n}-native.html", f"{root}/crates/mac-app/ui/style.css,{root}/crates/mac-app/ui/app.css,{d}/picture.css", f"{root}/crates/mac-app/ui", f"{root}/crates/mac-app/ui/fonts", str(w // 2), str(h // 2), theme, f"{d}/{n}.rgba"], capture_output=True, text=True, check=True).stdout.strip())
got = Image.frombytes("RGBA", (w, h), open(f"{d}/{n}.rgba", "rb").read()); base = Image.new("RGBA", (w, h), "white"); base.alpha_composite(got); got = base.convert("RGB")
got.save(f"{d}/{n}-native.png")
a, b = np.asarray(ref).astype(int), np.asarray(got).astype(int); diff = np.abs(a - b).max(2)
flat = np.zeros((h, w), bool); g = a.sum(2); flat[2:-2, 2:-2] = np.max([np.abs(g[2:-2, 2:-2] - np.roll(np.roll(g, y, 0), x, 1)[2:-2, 2:-2]) for y in (-2, 0, 2) for x in (-2, 0, 2)], 0) <= 6
print(f"{n}: over 2 of 255 in {100 * (diff > 2).mean():.2f}% of all, {100 * (diff[flat] > 2).mean():.2f}% of flat areas; over 40 in {100 * (diff > 40).mean():.2f}%")
Image.fromarray(np.clip(diff * 4, 0, 255).astype("uint8")).save(f"{d}/{n}-diff.png")
