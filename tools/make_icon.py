#!/usr/bin/env python3
"""Generate assets/icon.ico: a gold map pin on a dark rounded square.

Usage:
    python -I tools/make_icon.py

Requires Pillow (same dependency as build_assets.py). The .ico is committed to
the repo; run this only when the icon needs to change.
"""

from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter

MASTER = 1024
ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "assets" / "icon.ico"
PREVIEW = ROOT / "target" / "icon-preview.png"

TOP = (31, 40, 56)
BOTTOM = (9, 13, 20)
GOLD_TOP = (255, 216, 110)
GOLD_BOTTOM = (231, 156, 26)


def lerp(a, b, t):
    return tuple(round(x + (y - x) * t) for x, y in zip(a, b))


def vertical_gradient(size, top, bottom):
    grad = Image.new("RGBA", (1, size))
    for y in range(size):
        grad.putpixel((0, y), lerp(top, bottom, y / (size - 1)) + (255,))
    return grad.resize((size, size), Image.NEAREST)


def main():
    bg = vertical_gradient(MASTER, TOP, BOTTOM)

    rounded = Image.new("L", (MASTER, MASTER), 0)
    ImageDraw.Draw(rounded).rounded_rectangle(
        (0, 0, MASTER - 1, MASTER - 1), radius=208, fill=255
    )

    img = Image.new("RGBA", (MASTER, MASTER), (0, 0, 0, 0))
    img.paste(bg, (0, 0), rounded)

    cx, cy, r = MASTER // 2, 396, 196
    tip_y = 824

    # Soft drop shadow under the pin.
    shadow = Image.new("L", (MASTER, MASTER), 0)
    sd = ImageDraw.Draw(shadow)
    sd.ellipse((cx - r, cy - r + 30, cx + r, cy + r + 30), fill=110)
    sd.polygon(
        [
            (cx - int(r * 0.88), cy + int(r * 0.40) + 30),
            (cx + int(r * 0.88), cy + int(r * 0.40) + 30),
            (cx, tip_y + 30),
        ],
        fill=110,
    )
    shadow = shadow.filter(ImageFilter.GaussianBlur(20))
    shadow = ImageChops.multiply(shadow, rounded)
    img.paste((0, 0, 0, 255), (0, 0), shadow)

    # Pin silhouette: circular head + tapering tip.
    body = Image.new("L", (MASTER, MASTER), 0)
    bd = ImageDraw.Draw(body)
    bd.ellipse((cx - r, cy - r, cx + r, cy + r), fill=255)
    bd.polygon(
        [
            (cx - int(r * 0.90), cy + int(r * 0.38)),
            (cx + int(r * 0.90), cy + int(r * 0.38)),
            (cx, tip_y),
        ],
        fill=255,
    )

    gold = vertical_gradient(MASTER, GOLD_TOP, GOLD_BOTTOM)
    img.paste(gold, (0, 0), body)

    # Inner hole shows the dark background again.
    hole = Image.new("L", (MASTER, MASTER), 0)
    ImageDraw.Draw(hole).ellipse((cx - 74, cy - 74, cx + 74, cy + 74), fill=255)
    img.paste(bg, (0, 0), hole)

    sizes = [(256, 256), (128, 128), (64, 64), (48, 48), (32, 32), (24, 24), (20, 20), (16, 16)]
    OUT.parent.mkdir(parents=True, exist_ok=True)
    img.save(OUT, format="ICO", sizes=sizes)

    PREVIEW.parent.mkdir(parents=True, exist_ok=True)
    img.resize((256, 256), Image.LANCZOS).save(PREVIEW)
    print(f"wrote {OUT} ({OUT.stat().st_size} bytes)")
    print(f"preview {PREVIEW}")


if __name__ == "__main__":
    main()
