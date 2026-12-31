#!/usr/bin/env python3
"""Draws the scenes of tests/mac-ui-capture.py with the native code and compares the
pictures: share of pixels off by more than 2 and 24 of 255, and in areas without an
edge within 3 device pixels (gate there: at most 0.5% over 2).
Usage: python3 tests/mac-ui-compare.py DIR [NAME ...]   (build mac-app before)"""
import glob, os, subprocess, sys
import numpy as np
from PIL import Image
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
d = sys.argv[1]
for name in sys.argv[2:] or sorted(os.path.basename(f)[:-5] for f in glob.glob(f"{d}/*.json")):
    back = Image.open(f"{d}/{name}-back.png").convert("RGBA")
    open(f"{d}/{name}-back.rgba", "wb").write(back.tobytes())
    said = subprocess.run([f"{ROOT}/target/release/ui-spike", "render", f"{d}/{name}.json", f"{d}/{name}-back.rgba",
                           str(back.width), str(back.height), f"{d}/{name}.rgba", f"{ROOT}/fonts"], capture_output=True, text=True, check=True).stdout.strip()
    ours = np.frombuffer(open(f"{d}/{name}.rgba", "rb").read(), np.uint8).reshape(back.height, back.width, 4)[..., :3].astype(int)
    web = np.asarray(Image.open(f"{d}/{name}.png").convert("RGB")).astype(int)
    off = np.abs(ours - web).max(2)
    Image.fromarray(ours.astype(np.uint8)).save(f"{d}/{name}-native.png")
    Image.fromarray(np.clip(off * 4, 0, 255).astype(np.uint8)).save(f"{d}/{name}-diff.png")
    edge = np.zeros(off.shape, bool)
    for k in (1, 2, 3):
        for axis in (0, 1):
            step = np.abs(web - np.roll(web, k, axis)).max(2) > 6
            edge |= step | np.roll(step, -k, axis)
    print(f"{name}: flat areas over 2: {(off[~edge] > 2).mean():.2%}; all: over 2: {(off > 2).mean():.2%}, over 24: {(off > 24).mean():.2%}, mean {off.mean():.2f}; {said}")
