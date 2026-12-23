"""Draws the icons one can choose for Tern.

    python scripts/icons.py                 writes assets/app/<name>.png, <name>-small.png and tern.ico
    python scripts/icons.py sheet out.png   shows them in the sizes Windows uses, on a dark and a light taskbar

Every icon is drawn twice: 256 pixels wide with some air around it, and once more for 48 pixels and less,
where it fills its square and what is on it is larger and heavier. assets/app/tern.png, which the bird is
traced from, stays as it is.
Needs numpy, opencv-python and Pillow.
"""
import io
import re
import struct
import sys
from pathlib import Path

import cv2
import numpy as np
from PIL import Image

OUT = Path(__file__).parent.parent / "assets" / "app"
FINE = 8  # Everything is drawn this much larger first.

SIZES = (16, 20, 24, 32, 40, 48)  # What the small picture is for.

# On a square of 256: the bird, the cap on its head, and a speech bubble.
BIRD = "M73 51C97.5 71.5 108 100.3 115.9 129.9L126.4 126.4C102.7 143.6 79 157.2 50.8 173.1C63 169.5 74 167.7 86.3 167.3C77.4 172.7 69.7 181 61.2 189.2C88 178.6 115.2 170.4 139.3 152.7L145.4 157.1C165 140.3 184 125.9 207.6 113.4L195.2 113C187.5 109.3 180 107.9 172.3 109.2L172.2 111.4C163.8 106.8 152.5 108.5 144.6 113C129.3 83 105 62.2 73 51Z"
CAP = "M172.3 109.2C182 107.4 191 110.8 201.6 117.2C191.6 118.1 182 118.2 172.6 118Z"
BUBBLE = "M97 66L159 66C182.2 66 201 84.8 201 108L201 132C201 147.5 192.6 161 180 168.3C180.5 181 184.5 192 192 201C174 198 158 189 148.5 174L97 174C73.8 174 55 155.2 55 132L55 108C55 84.8 73.8 66 97 66Z"

PAPER, CORAL, SUN, INK = "f7f3ec", "ff6a4d", "ffc857", "17181a"
# The colours of the ground from top to bottom, of the drawing, of what stands out in it, and of the edge that
# keeps a light ground apart from a light taskbar.
ICONS = {
    "tern": (["2d4652", "14222a"], PAPER, CORAL, None),
    "green": (["35a578", "0b5f46"], PAPER, SUN, None),
    "blue": (["3f74ee", "1b2d95"], PAPER, SUN, None),
    "sunset": (["4b2a7b", "d9486f", "ffa14f"], PAPER, "3a1d5f", None),
    "mono": (["ffffff", "ebebed"], INK, "9a9a9f", "c4c5c9"),
    "bubble": (["fdf9f2", "f1e8da"], CORAL, PAPER, "d8c9b3"),
}


def rgb(text):
    return np.array([int(text[i:i + 2], 16) for i in (0, 2, 4)], float)


def outline(path):
    """The points of an SVG path made of M, L, C and Z."""
    words, out, i = re.findall(r"[MLCZ]|-?[\d.]+", path), [], 0
    while i < len(words):
        kind, n = words[i], {"M": 2, "L": 2, "C": 6, "Z": 0}[words[i]]
        p = np.array(words[i + 1:i + 1 + n], float).reshape(-1, 2)
        if kind == "C":
            t = np.linspace(0, 1, 40)[1:, None]
            out.extend((1 - t) ** 3 * out[-1] + 3 * (1 - t) ** 2 * t * p[0] + 3 * (1 - t) * t**2 * p[1] + t**3 * p[2])
        else:
            out.extend(p)
        i += 1 + n
    return np.array(out)


class Sheet:
    """A square picture that is drawn on in layers."""

    def __init__(self, side):
        self.side = side
        self.color = np.zeros((side * FINE, side * FINE, 3))
        self.alpha = np.zeros((side * FINE, side * FINE))
        self.y, self.x = (np.mgrid[0:side * FINE, 0:side * FINE] + 0.5) / FINE

    def fill(self, points, heavier=0.0):
        """What a shape covers, all around `heavier` pixels larger than it is."""
        at = np.round((points * FINE - 0.5) * 16).astype(np.int32)
        mask = np.zeros(self.alpha.shape, np.uint8)
        cv2.fillPoly(mask, [at], 255, cv2.LINE_8, 4)
        if heavier:
            cv2.polylines(mask, [at], True, 255, round(heavier * 2 * FINE), cv2.LINE_8, 4)
        return mask > 0

    def ground(self, colors, half, edge, wide):
        """The square with round corners, shaded from the top to the bottom."""
        x, y = np.abs(self.x - self.side / 2), np.abs(self.y - self.side / 2)
        inside = lambda half: (x / half) ** 5 + (y / half) ** 5 <= 1
        at = np.clip((self.y - self.side / 2 + half) / (2 * half), 0, 1)
        stops = np.linspace(0, 1, len(colors))
        self.color = np.stack([np.interp(at, stops, [rgb(c)[i] for c in colors]) for i in range(3)], 2)
        self.alpha = inside(half).astype(float)
        if edge:
            self.paint(~inside(half - wide), edge)

    def paint(self, mask, color):
        self.color[mask] = rgb(color)

    def picture(self):
        size = (self.side, self.side)
        alpha = cv2.resize(self.alpha, size, interpolation=cv2.INTER_AREA)
        color = cv2.resize(self.color * self.alpha[..., None], size, interpolation=cv2.INTER_AREA)
        color = color / np.maximum(alpha, 1e-6)[..., None]
        return Image.fromarray(np.dstack([color, alpha * 255]).round().clip(0, 255).astype(np.uint8), "RGBA")


def draw(name, small):
    colors, ink, accent, edge = ICONS[name]
    sheet = Sheet(64 if small else 256)
    sheet.ground(colors, *((32, edge, 2.4) if small else (118, edge, 1.6)))
    if name == "bubble":
        # The dots of the small one fall on whole pixels when it is 16 wide.
        middle, scale, dots, gap, dot = ((128, 133.5), 0.35, 28, 12, 4) if small else ((128, 128), 1, 120, 34, 11)
        sheet.paint(sheet.fill((outline(BUBBLE) - middle) * scale + sheet.side / 2), ink)
        for i in (-1, 0, 1):
            sheet.paint(np.hypot(sheet.x - sheet.side / 2 - i * gap, sheet.y - dots) <= dot, accent)
    else:
        bird, cap = outline(BIRD), outline(CAP)
        middle, scale, heavier = ((bird.min(0) + bird.max(0)) / 2, 0.345, 0.55) if small else ((128, 128), 1, 0)
        for shape, color in ((bird, ink), (cap, accent)):
            sheet.paint(sheet.fill((shape - middle) * scale + sheet.side / 2, heavier), color)
    return sheet.picture()


def shrunk(picture, side):
    """Colours count by how much they cover, so that the edges do not turn dark."""
    return picture.convert("RGBa").resize((side, side), Image.LANCZOS).convert("RGBA")


def ico(frames):
    """Pillow makes the frames of an icon from one picture; these come from two."""
    pngs = []
    for frame in frames:
        out = io.BytesIO()
        frame.save(out, "PNG", optimize=True)
        pngs.append(out.getvalue())
    head, at = struct.pack("<HHH", 0, 1, len(frames)), 6 + 16 * len(frames)
    for frame, png in zip(frames, pngs):
        head += struct.pack("<BBBBHHII", frame.width % 256, frame.height % 256, 0, 0, 1, 32, len(png), at)
        at += len(png)
    return head + b"".join(pngs)


def contact_sheet():
    rows = []
    for ground in ("101114", "e9eaec"):
        row = Image.new("RGB", (len(ICONS) * 300, 390), "#" + ground)
        for i, name in enumerate(ICONS):
            large, small = draw(name, False), draw(name, True)
            large = Image.open(OUT / "tern.png").convert("RGBA") if name == "tern" else large
            place = lambda icon, x, y: row.paste(icon, (i * 300 + 10 + x, y), icon)
            place(large, 0, 0)
            x = 0
            for side in SIZES:
                place(shrunk(small, side), x, 262)
                x += side + 12
            for x, side in ((0, 16), (90, 24), (192, 32)):
                place(shrunk(small, side).resize((side * (4 if side < 32 else 2),) * 2, Image.NEAREST), x, 316 if side != 24 else 300)
        rows.append(row)
    sheet = Image.new("RGB", (rows[0].width, 390 * len(rows)))
    for i, row in enumerate(rows):
        sheet.paste(row, (0, i * 390))
    return sheet


def main():
    if sys.argv[1:2] == ["sheet"]:
        return contact_sheet().save(sys.argv[2])
    for name in ICONS:
        draw(name, True).save(OUT / f"{name}-small.png", optimize=True)
        if name != "tern":
            draw(name, False).save(OUT / f"{name}.png", optimize=True)
    small, large = Image.open(OUT / "tern-small.png"), Image.open(OUT / "tern.png")
    (OUT / "tern.ico").write_bytes(ico([shrunk(small, side) for side in SIZES] + [shrunk(large, 64), shrunk(large, 128), large]))


if __name__ == "__main__":
    main()
