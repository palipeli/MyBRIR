#!/usr/bin/env python3
"""The logo for the light theme, made from the web app's: the same waves on a near-white tile. Each pixel is taken apart into
tile, blue and orange, and put together again from the light theme's colours."""
import sys
import numpy as np
from PIL import Image

BLUE, ORANGE = np.array([56, 189, 248]) / 255, np.array([251, 146, 60]) / 255
LIGHT_BLUE, LIGHT_ORANGE = np.array([2, 132, 199]) / 255, np.array([234, 88, 12]) / 255
TOP, BOTTOM = np.array([255, 255, 255]) / 255, np.array([233, 238, 245]) / 255


def light(path, out, side=128):
    a = np.asarray(Image.open(path).convert("RGB")).astype(float) / 255
    h, w, _ = a.shape
    # The tile is a dark gradient from top to bottom: its colour is that of the row's edge.
    tile = a[:, :4].mean(1)[:, None]
    waves = np.stack([np.broadcast_to(BLUE - tile, a.shape), np.broadcast_to(ORANGE - tile, a.shape)], -1)
    share = np.clip((np.linalg.pinv(waves) @ (a - tile)[..., None])[..., 0], 0, 1)
    share[share < 0.04] = 0
    share /= np.maximum(share.sum(-1, keepdims=True), 1)
    y = np.linspace(0, 1, h)[:, None, None]
    ground = TOP * (1 - y) + BOTTOM * y
    made = ground * (1 - share.sum(-1, keepdims=True)) + share[..., :1] * LIGHT_BLUE + share[..., 1:] * LIGHT_ORANGE
    Image.fromarray((made * 255).round().astype("uint8")).resize((side, side), Image.LANCZOS).save(out, optimize=True)


if __name__ == "__main__":
    light(*sys.argv[1:3])
