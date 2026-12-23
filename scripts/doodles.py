"""Draws Tern's chat wallpaper: some 130 small line drawings, packed into one tile that repeats.

    python scripts/doodles.py                          writes assets/wallpaper/doodles.svg
    python scripts/doodles.py sheet out.png [name ..]  shows the drawings at three times their size

Every drawing is Tern's own, made of the strokes written down below. It is a function that moves a
`Pen`; one unit is one pixel of the finished wallpaper. Packing takes a minute or more.
Needs numpy and opencv-python.
"""
import math
import random
import re
import sys
from pathlib import Path

import cv2
import numpy as np

TILE = 640  # The tile's side. It wraps around, so its edges are as full as its middle.
LINE = 1.6  # Width of every stroke.
AIR = 4  # Free pixels around each drawing.
SEED = 11

# ---- the pen ------------------------------------------------------------------------------------


def spline(points, closed):
    """A smooth curve through `points`, sampled every half pixel. Its bend changes gradually, as a hand's does."""
    p = np.asarray(points, float)
    if closed:
        p = np.vstack([p, p[:1]])
    h = np.maximum(np.linalg.norm(np.diff(p, axis=0), axis=1), 1e-6) ** 0.7
    n = len(h)
    size = n if closed else n + 1
    a, b = np.zeros((size, size)), np.zeros((size, 2))
    for i in range(size):
        if not closed and i in (0, n):
            a[i, i] = 1
            continue
        before, after = h[i - 1], h[i % n]
        a[i, i] += 2 * (before + after)
        a[i, (i - 1) % size] += before
        a[i, (i + 1) % size] += after
        b[i] = 6 * ((p[i + 1] - p[i]) / after - (p[i] - p[i - 1 if i else n - 1]) / before)
    m = np.linalg.solve(a, b)
    if closed:
        m = np.vstack([m, m[:1]])
    out = []
    for i in range(n):
        steps = max(2, int(np.linalg.norm(p[i + 1] - p[i]) * 2))
        t = np.linspace(0, h[i], steps, endpoint=False)[:, None]
        u = h[i] - t
        out.append((m[i] * u**3 + m[i + 1] * t**3) / (6 * h[i]) + (p[i] / h[i] - m[i] * h[i] / 6) * u + (p[i + 1] / h[i] - m[i + 1] * h[i] / 6) * t)
    out.append(p[-1:])
    return np.vstack(out)


def cut(run, d):
    """`run` without its last `d` pixels, or without half of itself."""
    left = np.linalg.norm(run - run[-1], axis=1)
    keep = left > min(d, left[0] / 2)
    return run[: max(1, np.nonzero(keep)[0].max() + 1)] if keep.any() else run[:1]


def bend(runs, closed, soft):
    """Joins runs of points; where two meet, the corner is rounded a little because pens do not stop dead."""
    joints = list(range(len(runs) - 1)) + ([len(runs) - 1] if closed else [])
    runs = [np.asarray(r, float) for r in runs]
    corners = {}
    for i in joints:
        j = (i + 1) % len(runs)
        corner = runs[j][0].copy()
        head, tail = cut(runs[i], soft), cut(runs[j][::-1], soft)[::-1]
        t = np.linspace(0, 1, 7)[1:-1, None]
        corners[i] = head[-1] * (1 - t) ** 2 + 2 * corner * t * (1 - t) + tail[0] * t**2
        runs[i], runs[j] = head, tail
    out = []
    for i, r in enumerate(runs):
        out += [r] + ([corners[i]] if i in corners else [])
    return np.vstack(out)


class Pen:
    """Collects the strokes of one drawing. `keep` hides the parts of a stroke that lie behind something."""

    def __init__(self):
        self.strokes = []
        self.frame = (0.0, 0.0, 0.0)

    def add(self, points, closed=False, keep=None):
        points = np.asarray(points, float)
        if closed:
            points = np.vstack([points, points[:1]])
        pieces = [points]
        if keep:
            seen = [bool(keep(x, y)) for x, y in points]
            pieces, piece = [], []
            for point, ok in zip(points, seen):
                if ok:
                    piece.append(point)
                elif piece:
                    pieces.append(piece)
                    piece = []
            if piece:
                pieces.append(piece)
            if closed and seen[0] and seen[-1] and len(pieces) > 1:
                pieces[0] = pieces.pop() + pieces[0][1:]
        angle, cx, cy = self.frame
        turn = np.array([[math.cos(angle), math.sin(angle)], [-math.sin(angle), math.cos(angle)]])
        for piece in pieces:
            if len(piece) > 1:
                self.strokes.append((np.asarray(piece) - (cx, cy)) @ turn + (cx, cy))

    def turned(self, degrees=0, cx=0, cy=0):
        """What follows is turned around a point, until called again."""
        self.frame = (math.radians(degrees), cx, cy)

    def shape(self, text, soft=1.4, keep=None, at=(0, 0), size=1):
        """A curve through "x,y x,y ..."; "!" after a point makes it a corner and a final "z" closes it."""
        words = text.split()
        closed = words[-1] == "z"
        words = words[:-1] if closed else words
        points = [tuple(o + size * float(v) for o, v in zip(at, w.rstrip("!").split(","))) for w in words]
        corners = [i for i, w in enumerate(words) if w.endswith("!")]
        if closed and not corners:
            return self.add(spline(points, True), keep=keep)
        if closed:
            points = points[corners[0] :] + points[: corners[0]]
            corners = [i - corners[0] for i in corners]
            points.append(points[0])
        marks = sorted({0, len(points) - 1, *corners})
        runs = [spline(points[a : b + 1], False) for a, b in zip(marks, marks[1:])]
        self.add(bend(runs, closed, soft), closed, keep)

    def line(self, *xy, soft=1.4, closed=False, keep=None):
        points = list(zip(xy[::2], xy[1::2]))
        points += points[:1] if closed else []
        self.add(bend([spline(pair, False) for pair in zip(points, points[1:])], closed, soft), closed, keep)

    def rect(self, x, y, w, h, r=2.5, keep=None):
        self.line(x, y, x + w, y, x + w, y + h, x, y + h, soft=r * 1.25, closed=True, keep=keep)

    def arc(self, cx, cy, rx, ry=None, a=0, b=360, turn=0, keep=None):
        """From angle `a` to `b` in degrees, clockwise from the right."""
        ry = ry or rx
        t = np.radians(np.linspace(a, b, max(9, int(abs(b - a) / 360 * 2 * math.pi * max(rx, ry) * 2))))
        x, y, s = rx * np.cos(t), ry * np.sin(t), math.radians(turn)
        self.add(np.stack([cx + x * math.cos(s) - y * math.sin(s), cy + x * math.sin(s) + y * math.cos(s)], 1), keep=keep)

    def dot(self, x, y, r=0.55):
        self.arc(x, y, r)

    def ticks(self, *lines):
        for x0, y0, x1, y1 in lines:
            self.line(x0, y0, x1, y1)

    def heart(self, x, y, s):
        self.shape("0,-.42! .32,-.86 .78,-.84 1,-.38 .78,.2 0,.92! -.78,.2 -1,-.38 -.78,-.84 -.32,-.86 z", min(1.4, s * 0.2), at=(x, y), size=s)

    def star(self, x, y, r, inner=0.5, points=5, turn=-90, soft=2.0):
        xy = []
        for i in range(points * 2):
            a, d = math.radians(turn + i * 180 / points), r * (inner if i % 2 else 1)
            xy += [x + d * math.cos(a), y + d * math.sin(a)]
        self.line(*xy, soft=soft, closed=True)

    def puffs(self, circles, keep=None):
        """The outline of overlapping circles: clouds, tree tops, popcorn."""
        for i, (x, y, r) in enumerate(circles):
            others = [c for j, c in enumerate(circles) if j != i]
            self.arc(x, y, r, a=90, b=450, keep=lambda px, py: (keep is None or keep(px, py)) and all((px - ox) ** 2 + (py - oy) ** 2 >= (q - 0.05) ** 2 for ox, oy, q in others))

    def horn(self, x0, y0, x1, y1, one, two, keep=None):
        """Two curves between two points, each bulging sideways by so much: leaves, petals, crescents."""
        dx, dy = x1 - x0, y1 - y0
        d = math.hypot(dx, dy)
        middle = lambda b: ((x0 + x1) / 2 - dy / d * b, (y0 + y1) / 2 + dx / d * b)
        a, b = middle(one), middle(two)
        self.add(bend([spline([(x0, y0), a, (x1, y1)], False), spline([(x1, y1), b, (x0, y0)], False)], True, 1.0), True, keep)

    def ripple(self, x, y, r, depth, waves, turn=0):
        """A ring that waves: icing, wool, the edge of a stamp."""
        t = np.linspace(0, 2 * math.pi, int(r * 14))
        d = r + depth * np.cos(waves * t + turn)
        self.add(np.stack([x + d * np.cos(t), y + d * np.sin(t)], 1))

    def coil(self, x0, y0, x1, y1, turns, r):
        t = np.linspace(0, turns, int(turns * 34))
        way = np.array([x1 - x0, y1 - y0]) / turns
        a = t * 2 * math.pi - math.pi / 2
        self.add(np.stack([x0 + way[0] * t + r * np.cos(a), y0 + way[1] * t + r * np.sin(a) + r], 1))

    def face(self, x, y, w=7, smile=2.6):
        """Two eyes and a smile. (x, y) is between the eyes."""
        self.dot(x - w / 2, y)
        self.dot(x + w / 2, y)
        self.arc(x, y + 0.8, smile, a=25, b=155)


# ---- the drawings -------------------------------------------------------------------------------

DRAWINGS = {}


def drawing(turn=30, flip=True):
    """Registers a drawing. It is turned by up to `turn` degrees; `flip` allows its mirror image."""

    def register(draw):
        DRAWINGS[draw.__name__] = (draw, turn, flip)
        return draw

    return register


# Messages and music


@drawing()
def phone(p):
    p.rect(0, 0, 25, 44, 5)
    p.line(10, 4.6, 15, 4.6)
    p.heart(12.5, 21, 5.6)
    p.line(9, 39, 16, 39)


@drawing()
def receiver(p):
    p.shape("1,18! 1.5,11 8,4.5 20,1.5 32,4.5 38.5,11 39,18! 36.5,20.5 30,20.5 27.5,18! 27,14.5 20,12.5 13,14.5 12.5,18! 10,20.5 3.5,20.5 z")
    p.coil(5, 22.4, 31, 29, 4.4, 2.7)


@drawing()
def camera(p):
    p.rect(0, 7, 44, 28, 5)
    p.line(12, 7, 15, 1.5, 29, 1.5, 32, 7)
    p.arc(22, 21, 9)
    p.arc(22, 21, 4.8, a=170, b=290)
    p.dot(38, 13)
    p.line(4.5, 3.6, 8.5, 3.6)


@drawing()
def envelope(p):
    p.rect(0, 0, 43, 29, 3)
    p.shape("1.5,2.5 9,9 16,14.5")
    p.shape("41.5,2.5 34,9 27,14.5")
    p.heart(21.5, 16.5, 5)
    p.ticks((3, 26, 11, 19.5), (40, 26, 32, 19.5))


@drawing()
def paper_plane(p):
    p.line(0, 13, 43, 0, 27, 35, 17, 22, closed=True)
    p.line(43, 0, 17, 22)
    p.line(17, 22, 17, 33.5, 22, 28.5)
    p.ticks((5, 23, 0, 27), (9.5, 29, 5, 33), (0, 35, -3, 37.5))


@drawing()
def headphones(p):
    p.arc(21, 21, 17.5, 19, 180, 360)
    p.arc(21, 21, 13, 14.5, 195, 345)
    p.rect(-1, 21, 9.5, 16, 4)
    p.rect(33.5, 21, 9.5, 16, 4)
    p.ticks((4, 26, 4, 32), (38, 26, 38, 32))


@drawing()
def microphone(p):
    p.rect(9.5, 0, 17, 27, 8)
    p.ticks((10, 8, 16, 8), (20.5, 8, 26, 8), (10, 13, 16, 13), (20.5, 13, 26, 13))
    p.arc(18, 18, 14, 15, -8, 188)
    p.line(18, 33, 18, 40)
    p.line(10.5, 40.5, 25.5, 40.5)


@drawing(flip=False)
def notes(p):
    p.arc(5, 30, 5, 3.9, turn=-20)
    p.arc(26, 26, 5, 3.9, turn=-20)
    p.line(9.7, 28.5, 9.7, 6, 30.7, 1.5, 30.7, 24.5)
    p.line(9.7, 12.5, 30.7, 8)


@drawing(flip=False)
def note(p):
    p.arc(6, 28, 5.6, 4.4, turn=-20)
    p.shape("11.3,26.5! 11.3,1! 13,7 19.5,11 18.5,18.5")


@drawing(turn=18, flip=False)
def clef(p):
    p.shape("11,27.5 7.8,28 7.5,24.5 11,22 15.5,24.5 15.5,30.5 10,34 3.2,31 2,24 7,16.5 13,9.5 13.8,3 11,0.8 8.3,6 9.5,20 12.3,38.5 10,44 5.5,43.5 5.2,40")


@drawing()
def cassette(p):
    p.rect(0, 0, 47, 31, 3.5)
    p.rect(5, 4.5, 37, 15.5, 2.5)
    p.arc(15, 12.3, 3.8)
    p.arc(32, 12.3, 3.8)
    p.line(18.8, 12.3, 28.2, 12.3)
    p.line(10.5, 31, 14, 24.5, 33, 24.5, 36.5, 31)


@drawing()
def radio(p):
    p.rect(0, 9, 48, 27, 4)
    p.line(9, 9, 9, 2, 39, 2, 39, 9, soft=3.5)
    p.arc(12, 23, 7.3)
    p.arc(36, 23, 7.3)
    p.arc(12, 23, 2.6)
    p.arc(36, 23, 2.6)
    p.ticks((22, 15, 26, 15), (22, 19.5, 26, 19.5), (22, 30.5, 26, 30.5))


@drawing()
def bubble(p):
    p.shape("7,1 35,1 41,7 41,20 35,26 18,26! 9.5,33.5! 10.5,26! 7,26 1,20 1,7 z")
    p.dot(12.5, 13.5, 1)
    p.dot(21, 13.5, 1)
    p.dot(29.5, 13.5, 1)


@drawing()
def love_bubble(p):
    p.shape("16,0.8 27,3.5 31.5,13 28,22.5 18,26! 10,33.5! 11,25.5! 3.5,21.5 0.8,13 5,3.8 z")
    p.heart(16, 13.6, 7)


@drawing()
def two_bubbles(p):
    p.shape("6,0.8 25,0.8 30,6 30,14.5 25,19.5 14,19.5! 7.5,26! 7.5,19.5! 5,19.2 0.8,14.5 0.8,6 z")
    p.ticks((7, 7.5, 23, 7.5), (7, 12.7, 17, 12.7))
    p.shape("34,9.5 41,10 45,14.5 45,24 41,28.5 40,28.6! 40.5,35! 33.5,28.8! 23,28.8 18.5,25.5 17.8,23.5")


# Food


@drawing()
def popcorn(p):
    p.line(3, 17, 7.5, 44, 26.5, 44, 31, 17, closed=True)
    p.ticks((11.7, 17.5, 13.3, 43.5), (22.3, 17.5, 20.7, 43.5))
    p.puffs([(6.5, 12.5, 4.8), (11.5, 6.5, 5), (19.5, 4.5, 5.2), (26.4, 8, 4.8), (28.5, 13.5, 3.8), (17, 13, 7), (24, 13, 5)], keep=lambda x, y: y < 14 or not 5 < x < 29)
    p.arc(13.6, 13.4, 3.6, a=185, b=330)
    p.arc(21.6, 12.6, 3.6, a=200, b=345)
    p.puffs([(34.5, -1, 2.4), (38, 1, 2.4), (34.8, 2.8, 2.4)])


@drawing(turn=40)
def pizza(p):
    p.shape("3.2,10.8 0.6,7 3.5,3.5 11,1.4 20,0.6 29,1.4 36.5,3.5 39.4,7 36.8,10.8 28.5,8.6 20,7.8 11.5,8.6 z")
    p.line(3.6, 11.3, 19.5, 47, 36.4, 11.3, soft=3)
    p.arc(14, 17, 3.8)
    p.arc(26.5, 19, 3.8)
    p.arc(19, 30, 3.4)
    p.dot(20.3, 13)
    p.dot(31, 13.8)
    p.dot(20, 39)
    p.dot(13.6, 25)


@drawing()
def ice_cream(p):
    p.arc(14, 14, 12, 12.5, 180, 360)
    p.shape("2,14 2.6,18.6 7,19.4 10,16.6 13.5,20 17.8,19.4 20.5,16.6 25,18.8 26,14")
    p.line(5.3, 21, 14, 47, 22.7, 21)
    p.ticks((10, 21.4, 18.4, 33.4), (18, 21.4, 9.6, 33.4))
    p.arc(14, -1.5, 3)
    p.shape("14.5,-4.5 16,-8 19,-9.5")
    p.ticks((7.5, 11, 9, 8.5), (14, 8.5, 16.3, 8.5), (19.5, 12.5, 20.8, 10))


@drawing()
def lolly(p):
    p.shape("0.8,32! 0.8,11 3.6,4 11,0.8 18.4,4 21.2,11 21.2,32! z", soft=4)
    p.ticks((7.2, 10, 7.2, 24), (14.8, 10, 14.8, 24))
    p.shape("8,32.5 8,41 11,43.6 14,41 14,32.5")
    p.shape("25,29 23.4,33 25,35 26.6,33 z")


@drawing()
def takeaway(p):
    p.line(5, 5, 6.5, 0.8, 21.5, 0.8, 23, 5)
    p.rect(1, 5, 26, 5, 1.8)
    p.line(3.5, 10.3, 6.5, 41.5, 21.5, 41.5, 24.5, 10.3, soft=2.5)
    p.ticks((4.4, 18, 23.6, 18), (5.6, 31.5, 22.4, 31.5))
    p.heart(14, 24.6, 4.2)


@drawing(turn=16)
def mug(p):
    p.shape("1,13! 1.5,30 5,35.4 13.5,36.4 22,35.4 25.5,30 26,13! z")
    p.shape("26,17 31.5,15.6 35.4,19 34.2,25.5 29.5,28.6 25.6,28.8")
    p.shape("26,20.8 29.3,19.8 31,21.6 30.2,24.4 27.8,25.4 25.8,25.6")
    p.shape("9,9 7,6 10.5,3 8.5,0")
    p.shape("18,9 16,6 19.5,3 17.5,0")
    p.face(13.5, 22, 8)


@drawing(turn=18)
def teapot(p):
    p.shape("13,13! 7.5,19 7.8,29 14,36 30,36 36.2,29 36.5,19 31,13! z")
    p.shape("12,13! 15,8.8 22,7.2 29,8.8 32,13!")
    p.arc(22, 4.2, 2.8)
    p.shape("7.4,27.5 1.5,23 0.5,16 -3.5,12! 2.5,9.5! 6.2,12.5 7.6,18.4")
    p.shape("36.3,18 42,15 46.4,20 43.6,28 36,30")
    p.puffs([(22 + 4 * math.cos(math.radians(a)), 24.6 + 4 * math.sin(math.radians(a)), 3) for a in range(-90, 270, 72)] + [(22, 24.6, 1.6)])
    p.dot(22, 24.6, 0.7)


@drawing()
def doughnut(p):
    p.arc(18, 18, 17.6)
    p.arc(18, 18, 5.4)
    p.ripple(18, 18, 13.4, 1.2, 9)
    for i, a in enumerate((8, 62, 108, 165, 214, 262, 318)):
        x, y = 18 + 9.3 * math.cos(math.radians(a)), 18 + 9.3 * math.sin(math.radians(a))
        c, s = 1.3 * math.cos(math.radians(a * 2.3 + i * 40)), 1.3 * math.sin(math.radians(a * 2.3 + i * 40))
        p.line(x - c, y - s, x + c, y + s)


@drawing()
def cupcake(p):
    p.line(3.5, 24, 7.5, 42, 26.5, 42, 30.5, 24, closed=True)
    p.ticks((10.3, 25, 12.3, 41.5), (17, 25, 17, 41.5), (23.7, 25, 21.7, 41.5))
    p.shape("3,24 0.4,20 3,16 6.5,15.4! 5,11 8,8.4 11.6,8! 12,4 17,1.6 22,4 22.4,8! 26,8.4 29,11 27.5,15.4! 31,16 33.6,20 31,24")
    p.shape("6.5,15.4 14,17.6 21.5,15.8")
    p.shape("11.6,8 16.5,9.8 21,8.6")
    p.arc(17, -1.6, 3.2)
    p.shape("17.4,-4.8 19,-8 22.5,-9.4")


@drawing()
def cherries(p):
    p.arc(8, 30, 7.6)
    p.arc(26, 33, 7.6)
    p.shape("8.6,22.4 11,12.5 19.5,2")
    p.shape("25.4,25.4 24.4,13 19.5,2")
    p.horn(19.5, 2, 35.5, -1.5, 4.2, -4.2)
    p.line(24, 1, 30.5, -0.4)
    p.arc(8, 30, 4.2, a=180, b=260)
    p.arc(26, 33, 4.2, a=180, b=260)


@drawing()
def strawberry(p):
    p.shape("14,6.5 6,5 0.8,11 3.2,21.5 14,34 24.8,21.5 27.2,11 22,5 z")
    p.shape("4,5.4! 8.8,10.8! 11.6,8.4! 14,13! 16.4,8.4! 19.2,10.8! 24,5.4!")
    p.shape("14,6 14,1.6 17,-1.4")
    p.ticks((7, 15.5, 7.6, 17.3), (13.9, 17.4, 14.1, 19.4), (21, 15.5, 20.4, 17.3), (10, 22.5, 10.8, 24.3), (18, 22.5, 17.2, 24.3), (14, 27.5, 14, 29))


@drawing()
def avocado(p):
    p.shape("15,0.8 9,4.5 6.6,13.5 1.4,24 3.6,36.5 15,42.2 26.4,36.5 28.6,24 23.4,13.5 21,4.5 z")
    p.shape("15,5 11.6,8.2 10.4,16 6,25.5 7.8,34 15,37.8 22.2,34 24,25.5 19.6,16 18.4,8.2 z")
    p.arc(15, 27.4, 5.8)
    p.arc(15, 27.4, 2.8, a=180, b=270)


@drawing(turn=60)
def carrot(p):
    p.shape("10,12.5 4,12.4 1.8,18 5,33 10,50! 15,33 18.2,18 16,12.4 z")
    p.ticks((2.6, 21.5, 7.6, 22.6), (17, 26.5, 12.4, 27.4), (5.4, 34, 9.4, 34.8), (13.6, 39, 11, 39.4))
    p.horn(10, 12, 1.5, 1.5, -2.6, 2.6)
    p.horn(10, 12, 10, -4, -2.8, 2.8)
    p.horn(10, 12, 18.5, 1.5, -2.6, 2.6)


@drawing(turn=20)
def mushroom(p):
    p.shape("1,20 3,8.5 17,0.8 31,8.5 33,20 28,22.4 17,23.2 6,22.4 z")
    p.arc(11, 10.5, 3.1)
    p.arc(22.5, 8.6, 2.3)
    p.arc(25, 16.6, 2.4)
    p.arc(14.5, 18.2, 1.6)
    p.shape("11.4,23.2! 12.2,30 10,37.5 17,39.8 24,37.5 21.8,30 22.6,23.2!")
    p.ticks((15, 26.6, 15.2, 30), (19, 26.6, 18.8, 29))
    p.shape("4,39.6 5,36.4")
    p.shape("29.6,39.6 28.8,35.6")


@drawing(turn=14)
def cactus(p):
    p.shape("11.4,34 11.2,9.5 13,4 17,1.8 21,4 22.8,9.5 22.6,34")
    p.shape("11.3,26 6,25.2 2.6,21 2.6,14.6 4.8,12.6 7,14.6 7.4,19 11.3,20.4")
    p.shape("22.7,21.4 26.8,20 27.8,16 27.8,9.6 30,7.6 32.2,9.6 32.2,17 29.4,24 22.7,26.4")
    p.rect(6.4, 34, 21.2, 5, 1.4)
    p.line(8.6, 39.2, 10.6, 49.5, 23.4, 49.5, 25.4, 39.2)
    p.ticks((17, 8.5, 17, 11.5), (15, 16, 15, 19), (19, 20.5, 19, 23.5), (15.6, 27, 15.6, 30))
    p.horn(17, 1.4, 10.6, -4, -2.4, 2)
    p.horn(17, 1.4, 23.4, -4, -2, 2.4)


@drawing()
def apple(p):
    p.shape("15,7.5 8.5,4.6 1.6,10 2,20.5 8,30.4 12,31.4 15,30 18,31.4 22,30.4 28,20.5 28.4,10 21.5,4.6 z")
    p.shape("15,7.5 15.2,3 17.5,-1")
    p.horn(17, 3, 27, -1.5, 3, -3)
    p.shape("6,17 6,12.5 9,9.4")


@drawing(turn=45)
def watermelon(p):
    p.line(0.8, 3, 45, 3)
    p.arc(22.9, 3, 22.1, 21, 0, 180)
    p.arc(22.9, 3, 17.4, 16.4, 0, 180)
    p.ticks((13.5, 7.5, 14.2, 9.7), (22.9, 8, 22.9, 10.4), (32.3, 7.5, 31.6, 9.7), (18, 13, 18.6, 15), (27.8, 13, 27.2, 15))


@drawing()
def pineapple(p):
    inside = lambda x, y: ((x - 12) / 10.8) ** 2 + ((y - 32) / 14.4) ** 2 < 1
    p.arc(12, 32, 10.8, 14.4)
    for d in (-13, 0, 13):
        p.line(-6 + d, 14, 30 + d, 50, keep=lambda x, y: inside(x, y))
        p.line(30 - d, 14, -6 - d, 50, keep=lambda x, y: inside(x, y))
    p.horn(12, 17.6, 0.5, 8, 2.8, -1.2)
    p.horn(12, 17.6, 23.5, 8, 1.2, -2.8)
    p.horn(12, 17.6, 6.5, 1.5, 2.6, -2.2)
    p.horn(12, 17.6, 17.5, 1.5, 2.2, -2.6)


@drawing(turn=18)
def burger(p):
    p.shape("1.5,13.5! 3.5,6 11,1.5 20,0.8 29,1.5 36.5,6 38.5,13.5! z", soft=3)
    p.shape("0.8,17.5 5,20.6 10,17.6 15,20.6 20,17.6 25,20.6 30,17.6 35,20.6 39.2,17.5")
    p.rect(2, 22.4, 36, 5.2, 2)
    p.shape("2.6,30.6! 37.4,30.6! 35.5,36 30,37.4 10,37.4 4.5,36 z")
    p.ticks((11.5, 6.4, 13.3, 5.8), (19, 5.2, 21, 5.2), (27, 6, 28.8, 6.8), (15, 9.8, 17, 9.6), (24, 9.6, 26, 9.8))


@drawing()
def fries(p):
    p.shape("2,18! 6.5,41! 23.5,41! 28,18! 22,22.6 15,24 8,22.6 z")
    p.heart(15, 31.6, 4)
    p.line(4.5, 19, 2.6, 6.4, 7.2, 5.6, 9.2, 22, soft=0.9)
    p.line(9, 19, 8.6, 1.4, 13.2, 1.4, 13.4, 23, soft=0.9)
    p.line(13.4, 9, 13.8, 4.4, 18.2, 4.8, 17.4, 23, soft=0.9)
    p.line(18, 9, 19.4, 0.8, 23.8, 1.6, 21.4, 22, soft=0.9)
    p.line(23, 10, 27.2, 7, 25.6, 19.4, soft=0.9)


@drawing(turn=45)
def fried_egg(p):
    p.shape("9,3.5 20,0.8 28,5 37,6.5 40,16 34,23 28,31 17,29.5 7,30 1,21 3.5,12 z")
    p.arc(20, 16, 8)
    p.arc(20, 16, 4.6, a=180, b=260)


@drawing()
def cake(p):
    p.shape("2.5,20! 2.5,38! 37.5,38! 37.5,20!", soft=2.5)
    p.shape("2.5,20! 37.5,20! 37.5,24.5 33,28 28.6,25 24.3,28.6 20,25 15.7,28.6 11.4,25 7,28 2.5,24.5 z", soft=2.5)
    p.line(-2, 41.5, 42, 41.5)
    for x in (11, 20, 29):
        p.ticks((x, 20, x, 11.5))
        p.shape(f"{x},3! {x + 2.3},6.6 {x},8.8 {x - 2.3},6.6 z")
    p.ticks((8, 33, 32, 33))


@drawing(turn=45)
def croissant(p):
    p.shape("1,25! 3,13 11,4 22,1 33,4 41,13 43,25! 37.5,24 32.5,17.5 22,14 11.5,17.5 6.5,24 z")
    p.ticks((4.4, 11, 9.4, 19), (13, 3.4, 15.4, 15), (31, 3.4, 28.6, 15), (39.6, 11, 34.6, 19))


# Things that grow, and the sky


@drawing(turn=45)
def leaf(p):
    p.shape("12,0.8! 2.4,10.5 1.8,24 12,36.4! 22.2,24 21.6,10.5 z")
    p.shape("12,8 12.2,36 10,45")
    p.ticks((12, 17, 6.6, 12.8), (12, 17, 17.4, 12.8), (12.1, 24.4, 5.8, 19.6), (12.1, 24.4, 18.4, 19.6), (12.1, 31.4, 7.6, 27.8), (12.1, 31.4, 16.6, 27.8))


@drawing(turn=50)
def sprig(p):
    p.shape("5,48 11,34 14,18 13.5,8")
    p.horn(13.5, 8, 14.5, -3, -3, 3)
    p.horn(13.9, 15, 24, 7, -3, 3)
    p.horn(13.9, 16.5, 3, 9.5, -3, 3)
    p.horn(13, 25, 24.5, 18.5, -3.2, 3.2)
    p.horn(12.6, 27, 1, 20.5, -3.2, 3.2)
    p.horn(10.6, 35.5, 22.5, 31, -3.2, 3.2)
    p.horn(9.6, 37.5, -1.5, 32.5, -3.2, 3.2)


@drawing()
def daisy(p):
    for i in range(8):
        a = math.radians(i * 45 + 10)
        c, s = math.cos(a), math.sin(a)
        n = (-s * 3.3, c * 3.3)
        p.add(spline([(14 + 4.4 * c, 14 + 4.4 * s), (14 + 9.5 * c + n[0], 14 + 9.5 * s + n[1]), (14 + 13.6 * c, 14 + 13.6 * s), (14 + 9.5 * c - n[0], 14 + 9.5 * s - n[1]), (14 + 4.4 * c, 14 + 4.4 * s)], False))
    p.arc(14, 14, 4.4)
    p.shape("14.5,28 15.5,38 13,51")
    p.horn(15.2, 41, 26, 33.5, 3.2, -3.2)
    p.horn(14.6, 45.5, 3, 39, -3.2, 3.2)


@drawing()
def tulip(p):
    p.shape("2,4! 0.9,14 4,22 13,25.6 22,22 25.1,14 24,4! 18.5,9.6! 13,0.8! 7.5,9.6! z")
    p.shape("7.5,9.6 8,16 11,20.5")
    p.shape("18.5,9.6 18,16 15,20.5")
    p.shape("13,25.6 13.6,38 12.4,53")
    p.shape("12.8,50 4,43 1.4,30! 10,35 13.4,44")
    p.shape("12.8,52 21,45.5 24.5,34! 16,38.5 13.2,47")


@drawing(turn=60)
def blossom(p):
    p.puffs([(12 + 7 * math.cos(math.radians(a)), 12 + 7 * math.sin(math.radians(a)), 5.4) for a in range(-90, 270, 72)] + [(12, 12, 2.4)])
    p.arc(12, 12, 2.7)


@drawing(turn=12)
def tree(p):
    p.puffs([(9, 16, 8.4), (13, 8, 7), (23, 7.6, 7.2), (29, 15.5, 8.2), (24, 22.5, 7), (13.5, 23, 7), (19, 15, 6)])
    p.line(16, 29.4, 15.4, 44)
    p.line(21.6, 29, 22.2, 44)
    p.shape("10,44.4 18.5,44 28,44.6")
    p.shape("6,17 6.6,13 10,11.4")
    p.arc(19.4, 9.6, 1.9)
    p.arc(28, 16.6, 1.9)
    p.arc(15.4, 20.4, 1.9)


@drawing(turn=12)
def fir(p):
    p.line(15, 0.8, 6.6, 12, 10.6, 11.6, 3.6, 22, 8, 21.6, 0.8, 33.4, 29.2, 33.4, 22, 21.6, 26.4, 22, 19.4, 11.6, 23.4, 12, closed=True)
    p.line(12.4, 33.6, 12.4, 41, 17.6, 41, 17.6, 33.6)
    p.dot(15, 9)
    p.dot(12, 17.5)
    p.dot(18.6, 19)
    p.dot(9.6, 28.4)
    p.dot(15.6, 26.6)
    p.dot(21.8, 28.8)


@drawing(turn=14)
def palm(p):
    p.shape("17,48 18.6,36 22.4,24 27.6,14.4")
    p.shape("22.4,48.4 23.4,37 26.2,26.5 30.6,16.4")
    p.horn(29, 14, 7.5, 16.5, 10, 5)
    p.horn(29, 14, 13.5, 1.5, 6.5, 1.5)
    p.horn(29, 14, 37, -3, -4.8, -0.4)
    p.horn(29, 14, 51, 7.5, -8, -3.4)
    p.horn(29, 14, 48, 23, -8, -3.6)
    p.arc(25, 18.4, 2.3)
    p.arc(31, 19.4, 2.3)
    p.ticks((19.4, 40.5, 22.4, 40.8), (20.6, 32.6, 24, 33.2))
    p.shape("6,50 13,47.8 20,48.8 28,47.6 36,50")


@drawing(turn=10)
def mountains(p):
    p.line(0.8, 34, 18.5, 3, 28.4, 20, 34.6, 11.6, 52, 34, closed=True, soft=2.6)
    p.shape("12,14.6! 15.6,17.4! 18.8,13.8! 21.8,17.4! 25,14.4!")
    p.shape("30,17.6! 33,20! 35.4,17.4! 38.6,17!")
    p.arc(43, 4.5, 4.6)


@drawing(turn=60)
def sun(p):
    p.arc(22, 22, 10.6)
    p.face(22, 20.8, 7.4, 3.8)
    for i in range(12):
        c, s = math.cos(math.radians(i * 30)), math.sin(math.radians(i * 30))
        p.line(22 + 14.4 * c, 22 + 14.4 * s, 22 + (18 if i % 2 else 21) * c, 22 + (18 if i % 2 else 21) * s)


@drawing(turn=12)
def cloud(p):
    p.puffs([(9.5, 18, 8.6), (19, 10.5, 9.6), (31, 13.5, 8.6), (37, 20, 6.6)], keep=lambda x, y: y < 19 or not 9.5 < x < 37)
    p.line(9.5, 26.6, 37, 26.6)
    p.face(21.5, 16, 8, 2.8)


@drawing(turn=10)
def rain(p):
    p.puffs([(8.5, 16, 7.8), (17.5, 9.4, 8.6), (28.5, 12, 7.8), (33.5, 17.8, 6)], keep=lambda x, y: y < 16 or not 8.5 < x < 33.5)
    p.line(8.5, 23.8, 33.5, 23.8)
    p.ticks((10.5, 28, 8.5, 33), (19.5, 28, 17.5, 33), (28.5, 28, 26.5, 33), (15, 35.5, 13.2, 40), (24, 35.5, 22.2, 40))


@drawing()
def lightning(p):
    p.line(13, 0.8, 0.8, 19.5, 9, 19.5, 5.4, 35, 20, 13.6, 11.6, 13.6, 17.6, 0.8, closed=True)


@drawing()
def umbrella(p):
    p.shape("1,24! 3.6,11.6 12,3.4 23,1 34,3.4 42.4,11.6 45,24! 38,20.4 30.6,24! 23,20.4 15.4,24! 8,20.4 z")
    p.shape("23,1 17,9.6 15.4,24")
    p.shape("23,1 29,9.6 30.6,24")
    p.line(23, 1, 23, -3)
    p.shape("23,20.6 23,42 25,46.4 29,46.6 31.4,43.6 31,41.4")


@drawing(turn=10)
def rainbow(p):
    p.arc(28, 28, 25, a=198, b=342)
    p.arc(28, 28, 19.5, a=204, b=336)
    p.arc(28, 28, 14, a=206, b=334)
    for x in (2, 41):
        p.puffs([(x, 28.6, 4.8), (x + 6, 25.8, 5.6), (x + 12, 28.8, 4.6)], keep=lambda px, py: py < 28 or not x < px < x + 12)
        p.line(x, 33.4, x + 12, 33.4)


@drawing()
def moon(p):
    p.shape("23,1.4! 10,4.4 1.8,16 4.6,30 17,37.4 30,33.6! 20.5,30.6 14.6,20.6 16.6,9 z")
    p.arc(8.6, 18.6, 2.2, a=20, b=160)
    p.arc(11.4, 25.8, 2.6, a=40, b=150)
    p.star(29, 14, 5.6, 0.48, soft=1.2)


@drawing()
def planet(p):
    behind = lambda x, y: (x - 27) ** 2 + (y - 17) ** 2 > 13.4**2
    p.turned(-18, 27, 17)
    p.arc(27, 17, 12.4, keep=lambda x, y: y < 17 or ((x - 27) / 26) ** 2 + ((y - 17) / 8) ** 2 > 1 or ((x - 27) / 19) ** 2 + ((y - 17) / 3.6) ** 2 < 1)
    p.arc(27, 17, 26, 8, 0, 180)
    p.arc(27, 17, 19, 3.6, 0, 180)
    p.arc(27, 17, 26, 8, 180, 360, keep=behind)
    p.arc(27, 17, 19, 3.6, 180, 360, keep=behind)
    p.turned()
    p.arc(22.4, 11.4, 2)
    p.arc(30.4, 9.4, 1.4)


@drawing(turn=45)
def rocket(p):
    p.shape("15,0.8! 7.4,10.5 5.6,25 8.4,38! 21.6,38! 24.4,25 22.6,10.5 z")
    p.arc(15, 18, 4.8)
    p.arc(15, 18, 2, a=180, b=270)
    p.shape("8.6,9 15,10.8 21.4,9")
    p.ticks((7.8, 32.6, 22.2, 32.6))
    p.shape("5.8,26.5 0.8,33.4 1.6,43.5! 8.2,37.6")
    p.shape("24.2,26.5 29.2,33.4 28.4,43.5! 21.8,37.6")
    p.shape("10.4,41 10.6,46.5 15,54.5! 19.4,46.5 19.6,41")
    p.line(15, 42, 15, 47)


@drawing(turn=22)
def ufo(p):
    p.arc(25, 14.6, 11, 13, 184, 356)
    p.shape("0.8,20 8,15.4 25,13.6 42,15.4 49.2,20 42,25 25,27.4 8,25 z")
    p.face(25, 8.2, 6.6, 2.2)
    p.arc(11.5, 20.2, 1.5)
    p.arc(25, 21.4, 1.5)
    p.arc(38.5, 20.2, 1.5)
    p.line(25, 1.4, 25, -2.4)
    p.dot(25, -4, 1)
    p.ticks((16.5, 31, 12.5, 39), (25, 32.5, 25, 38), (33.5, 31, 37.5, 39))


@drawing(turn=60)
def star(p):
    p.star(18, 19, 18, 0.52, soft=5)
    p.face(18, 18.4, 7, 3)


@drawing(turn=25)
def shooting_star(p):
    p.star(37, 12, 11, 0.48, soft=2.6)
    p.shape("24,12.5 12,14.5 1,20")
    p.shape("27.5,18.6 16,22 6,28.5")
    p.shape("33,24.6 25,29 18,35")


@drawing()
def balloon(p):
    p.shape("13,0.8 4,4.4 0.9,14 4.8,24.4 13,31 21.2,24.4 25.1,14 22,4.4 z")
    p.line(13, 31, 10, 35.4, 16, 35.4, closed=True, soft=0.8)
    p.shape("13,35.6 16.4,41 10.4,47.5 14,55")
    p.shape("5.6,13.4 6.8,8.6 10.4,5.6")


@drawing(turn=16)
def hot_air_balloon(p):
    p.shape("20,0.8 6.4,5.6 0.9,18 5.6,30 15,41! 25,41! 34.4,30 39.1,18 33.6,5.6 z")
    p.shape("20,0.8 12.4,8.6 11,22 17,41")
    p.shape("20,0.8 27.6,8.6 29,22 23,41")
    p.ticks((15.4, 41, 15.9, 47.5), (24.6, 41, 24.1, 47.5))
    p.rect(14.6, 47.6, 10.8, 8.4, 1.8)
    p.line(14.8, 51, 25.2, 51)


@drawing()
def kite(p):
    p.line(18, 0.8, 35, 15.6, 22, 39, 1, 17.4, closed=True)
    p.line(18, 0.8, 22, 39)
    p.line(1, 17.4, 35, 15.6)
    p.shape("22,39 28.4,45 21.4,51 27,58.5")
    p.line(25.6, 41, 32, 40.4, 30.6, 46.8, closed=True, soft=0.8)
    p.line(24.4, 48.6, 18.6, 45.4, 18, 51.6, closed=True, soft=0.8)


# Out and about


@drawing(turn=14)
def bicycle(p):
    for x in (11, 45.5):
        p.arc(x, 25, 10)
        p.arc(x, 25, 1.2)
    p.line(11, 25, 20.8, 11.4, 39.4, 11, 26, 25.4, 11, 25, soft=0.6)
    p.line(26, 25.4, 19.4, 7.4)
    p.line(45.5, 25, 37.6, 3.4)
    p.shape("37.6,3.4 41,1.6 45.4,2.6 45.6,5.4")
    p.shape("15.4,7.2 19.4,6.6 24.4,7.2")
    p.arc(26, 25.4, 2.8)
    p.line(27.6, 27.8, 29.8, 31.4, 32.4, 31.4, soft=0.6)


@drawing(turn=12)
def scooter(p):
    p.shape("5.4,12.8 6,9.6 14,9 23.4,9.4 23.8,12.8 14,13.4 z")
    p.shape("3,30.4! 3,21.6 7,13.6 14,13.6 22.6,13.6 26,20 27.6,29.6! 35,29.6! 40.6,9.6!")
    p.shape("3,30.4! 4.6,30.6")
    p.shape("19.8,33.6! 38.2,33.6! 40.4,29 45,10!", soft=2)
    p.shape("40.6,9.6 42.8,7.6 45,10")
    p.arc(12, 34, 7)
    p.arc(12, 34, 1.4)
    p.arc(46.4, 34, 7)
    p.arc(46.4, 34, 1.4)
    p.shape("38.4,28.8 42.6,24.4 50,24.6 54,29.4")
    p.arc(47.8, 13.6, 3)
    p.shape("42.8,7.6 40.4,3.6 36.4,4")
    p.line(41, 4, 43.4, -1.4)
    p.arc(44, -3.8, 2.3)
    p.shape("9.4,20.6 14.4,18.6 19.6,20.8")


@drawing(turn=12)
def bus(p):
    wheels = lambda x, y: (x - 13) ** 2 + (y - 30) ** 2 > 36 and (x - 40.5) ** 2 + (y - 30) ** 2 > 36
    p.shape("6,2.6 46.6,2.6 51,7 53,17 53,26 50,30! 4,30! 0.9,26 0.9,8 z", soft=3, keep=wheels)
    for x in (13, 40.5):
        p.arc(x, 30, 5.2)
        p.dot(x, 30, 0.8)
    p.rect(5.4, 7.4, 10, 8.6, 1.8)
    p.rect(19, 7.4, 10, 8.6, 1.8)
    p.line(33, 16, 33, 7.4, 46, 7.4, 48.6, 16, closed=True)
    p.line(1.2, 20.6, 52.8, 20.6)
    p.shape("7,-0.6 27,-3.6 46,-0.6 27,1.6 z")
    p.dot(49, 25, 0.8)


@drawing(turn=16)
def boat(p):
    p.shape("2,37! 46,37! 40.6,45.4 34,47.6 14,47.6 7.4,45.4 z")
    p.line(23, 37, 23, 1.6)
    p.shape("26.4,5! 35.4,17 40.4,32.4! 26.4,32.4! z")
    p.shape("19.6,9! 12.6,20 6.6,32.4! 19.6,32.4! z")
    p.shape("23,1.6! 31,3.6! 23,6.4!", soft=0.6)
    p.shape("0,52.6 5,50.4 10,53 15.4,50.4 20.6,53 26,50.4 31.4,53 36.6,50.4 42,53 47,51")
    p.ticks((10, 42, 15, 42))


@drawing(turn=20)
def anchor(p):
    p.arc(17, 4.6, 4)
    p.line(17, 8.8, 17, 41)
    p.line(9, 15, 25, 15)
    p.shape("1.6,27 5.6,36.6 17,41.4 28.4,36.6 32.4,27")
    p.line(-2, 31.4, 1.6, 26, 6.6, 30)
    p.line(27.4, 30, 32.4, 26, 36, 31.4)


@drawing(turn=20)
def fish(p):
    p.shape("1,15 8,7 19,3.8 29.6,8.4 35.4,14.4 29.6,21 19,25.4 8,22.6 z")
    p.shape("34.6,13.4! 44,5.6 41.6,14.4 44,23.6 34.6,15.6!")
    p.dot(8.6, 12.8, 0.9)
    p.shape("14.6,8 17.4,14.6 14.6,21.4")
    p.arc(20.4, 11.4, 3, a=-75, b=75)
    p.arc(20.4, 17.6, 3, a=-75, b=75)
    p.arc(26, 14.4, 3, a=-75, b=75)
    p.shape("14.6,4.2 19.6,-0.8 26.4,0.4 27,6.6")
    p.arc(-3, 8.6, 1.6)
    p.arc(-5.6, 2.4, 2.4)


@drawing(turn=16)
def whale(p):
    p.shape("1.4,26 3.6,16.4 13,11 25,12.8 35,20.4 41.6,20.6 44.8,14.6 40.6,10 38.6,4.4! 45.6,5.4 48.6,9.6! 51.6,4.4 57.6,3.4! 56.6,9.6 51.6,14.6 49.8,25.6 40.6,36.4 24,39.6 8,37 z")
    p.shape("1.6,27.6 9,31 18,29.8")
    p.dot(12, 23.4, 0.9)
    p.shape("23.4,28 26,35 32.4,33")
    p.shape("14,7.4 13.4,2 9.4,-0.6 5.6,2.4")
    p.shape("14,7.4 14.6,2 18.6,-0.6 22.4,2.4")
    p.ticks((9.6, 34.8, 13, 35.4), (17, 35.8, 21, 36))


@drawing(turn=30)
def crab(p):
    p.shape("10,17 14,10.4 23,8.6 32,10.4 36,17 32,24.4 23,26.6 14,24.4 z")
    for m in (lambda x: x, lambda x: 46 - x):
        p.line(m(18.6), 9, m(17.6), 4.6)
        p.arc(m(17.2), 2.6, 2)
        p.add(spline([(m(10.8), 14), (m(6.4), 12), (m(5), 7.6)], False))
        p.add(bend([spline([(m(5), 7.6), (m(-0.4), 3.4), (m(1.8), -3)], False), spline([(m(1.8), -3), (m(4.6), 1.4)], False), spline([(m(4.6), 1.4), (m(8.4), -2)], False), spline([(m(8.4), -2), (m(9.6), 4), (m(5), 7.6)], False)], True, 1), True)
        p.add(spline([(m(10.6), 20.6), (m(5.4), 21), (m(2.6), 25)], False))
        p.add(spline([(m(12.8), 23.6), (m(8.4), 25.6), (m(7.2), 30)], False))
    p.arc(23, 16.4, 4.4, a=20, b=160)


@drawing()
def shell(p):
    tips = [(16 + 25 * math.cos(math.radians(a)), 28 + 25 * math.sin(math.radians(a))) for a in np.linspace(-152, -28, 6)]
    for a, b in zip(tips, tips[1:]):
        out = ((a[0] + b[0]) / 2 - 16, (a[1] + b[1]) / 2 - 28)
        p.add(spline([a, (16 + out[0] * 1.13, 28 + out[1] * 1.13), b], False))
    p.shape(f"{tips[0][0]:.2f},{tips[0][1]:.2f} 3,25 11.6,29.6! 9.4,33.4! 22.6,33.4! 20.4,29.6! 29,25 {tips[-1][0]:.2f},{tips[-1][1]:.2f}")
    for x, y in tips[1:-1]:
        p.line(16 + (x - 16) * 0.2, 28 + (y - 28) * 0.2, x, y)


@drawing(turn=60)
def starfish(p):
    xy = []
    for i in range(10):
        a, d = math.radians(-90 + i * 36), 9 if i % 2 else 18
        xy.append((17 + d * math.cos(a), 18 + d * math.sin(a)))
    p.add(spline(xy, True))
    p.face(17, 17, 5.6, 2.2)


@drawing(turn=45)
def lifebelt(p):
    p.arc(18, 18, 17)
    p.arc(18, 18, 8)
    for a in (45, 135, 225, 315):
        for b in (a - 13, a + 13):
            c, s = math.cos(math.radians(b)), math.sin(math.radians(b))
            d, e = math.cos(math.radians(a + (b - a) * 1.7)), math.sin(math.radians(a + (b - a) * 1.7))
            p.line(18 + 8 * d, 18 + 8 * e, 18 + 17 * c, 18 + 17 * s)


@drawing(turn=12)
def lighthouse(p):
    p.line(10, 19, 6.4, 50, 23.6, 50, 20, 19, closed=True)
    p.rect(7.6, 15, 14.8, 4, 1.2)
    p.line(10.4, 15, 10.4, 7, 19.6, 7, 19.6, 15)
    p.shape("8.4,7! 15,0.8! 21.6,7! z")
    p.dot(15, 11, 1)
    p.ticks((9.2, 26.6, 20.8, 26.6), (8.2, 34.6, 21.8, 34.6), (5, 9, -1, 6.6), (5, 12.8, -1, 14.6), (25, 9, 31, 6.6), (25, 12.8, 31, 14.6))
    p.shape("12.4,50 12.4,43.4 15,41.4 17.6,43.4 17.6,50")
    p.shape("-1,54 4,50.6 10,53.4 16,50.8 22,53.6 27,50.8 31,53.4", keep=lambda x, y: x < 5 or x > 25 or y > 51.4)


@drawing(turn=12)
def tent(p):
    p.line(24, 3, 1, 33, 47, 33, closed=True, soft=2)
    p.line(24, 3, 20.6, -1.4)
    p.line(24, 3, 27.4, -1.4)
    p.shape("24,11 20.4,22 15,33")
    p.shape("24,11 27.6,22 33,33")
    p.shape("24,11 24.4,22 24,33")
    p.shape("-1,36.4 8,35.6 16,36.6")
    p.shape("32,36.6 40,35.6 49,36.4")


@drawing(turn=60)
def compass(p):
    p.arc(16, 21, 15.2)
    p.arc(16, 2.8, 2.6)
    p.turned(35, 16, 21)
    p.line(16, 10.4, 19.2, 21, 16, 31.6, 12.8, 21, closed=True, soft=0.8)
    p.line(12.8, 21, 19.2, 21)
    p.turned()
    p.ticks((16, 8.6, 16, 9.8), (16, 32.2, 16, 33.4), (3.6, 21, 4.8, 21), (27.2, 21, 28.4, 21))


@drawing(turn=16)
def globe(p):
    p.arc(17, 17, 13)
    p.turned(-20, 17, 17)
    p.arc(17, 17, 5.4, 13)
    p.shape("5,12 17,14 29,12")
    p.shape("5,22 17,20 29,22")
    p.arc(17, 17, 17.4, a=-84, b=84)
    p.turned()
    p.line(17.4, 34.6, 17.4, 41)
    p.shape("9,43.6 10.6,41 24.4,41 26,43.6 z")


@drawing(turn=22)
def map_pin(p):
    p.shape("13,33! 3.4,20.6 1,12 5,3.8 13,0.8 21,3.8 25,12 22.6,20.6 z")
    p.arc(13, 12.4, 4.6)
    p.shape("6,32 0,34.6 4,38.4 13,39.6 22,38.4 26,34.6 20,32")


@drawing(turn=12)
def windmill(p):

    def clear(x, y):
        for a in (24, 114, 204, 294):
            c, s = math.cos(math.radians(a)), math.sin(math.radians(a))
            u, v = (x - 21) * c + (y - 17.4) * s, (y - 17.4) * c - (x - 21) * s
            if -1.6 < u < 6.6 and -22.4 < v < -6.4:
                return False
        return True

    p.line(13.6, 21, 9.6, 50, 32.4, 50, 28.4, 21, keep=clear)
    p.shape("13,21! 15,14.4 21,12 27,14.4 29,21! z", keep=clear)
    for a in (0, 90, 180, 270):
        p.turned(24 + a, 21, 17.4)
        p.line(21, 15.4, 21, -3.6)
        p.line(21, 9.6, 26, 9.6, 26, -3.6, 21, -3.6, soft=0.8)
        p.line(21, 3, 26, 3)
    p.turned()
    p.arc(21, 17.4, 1.6)
    p.shape("18,50 18,42 21,39.6 24,42 24,50")


# Animals


@drawing(turn=12)
def cat(p):
    p.shape("6.6,13 6,2! 12.4,6 20.6,6 27,2! 26.4,13 23.4,20.4 16.5,22.8 9.6,20.4 z")
    p.dot(12.4, 13.4, 0.8)
    p.dot(20.6, 13.4, 0.8)
    p.shape("13,17.4 15,18.6 16.5,16.8 18,18.6 20,17.4")
    p.ticks((-0.4, 11.6, 4, 12.8), (-0.4, 17, 4, 16.4), (33.4, 11.6, 29, 12.8), (33.4, 17, 29, 16.4))
    p.shape("9.4,21.4 5.6,32 5.6,44.6! 27.4,44.6! 27.4,32 23.6,21.4", soft=3)
    p.ticks((13, 44.4, 13, 37.4), (20, 44.4, 20, 37.4))
    p.shape("27.4,42 35,42.4 38.4,36 34.4,30 37,25.4")


@drawing(turn=16)
def dog(p):
    p.shape("10,6.4 19,3.6 28,6.4 31,16 29,27.6 19,33.4 9,27.6 7,16 z")
    p.shape("10,6.4 3.4,5.8 0.8,14.4 2.4,23.4 6.6,22.6 8,14.4")
    p.shape("28,6.4 34.6,5.8 37.2,14.4 35.6,23.4 31.4,22.6 30,14.4")
    p.dot(14, 15.4, 0.9)
    p.dot(24, 15.4, 0.9)
    p.shape("15.8,20! 22.2,20! 19,23.6 z")
    p.shape("12.8,25.4 16,27.4 19,24 22,27.4 25.2,25.4")
    p.shape("16.6,27.6 17,31 19,32 21,31 21.4,27.6")


@drawing(turn=16)
def tern(p):
    p.shape("58,25.4! 51,21.4 46,17.6 40.6,19.2 35.6,21.2")
    p.shape("24.6,23.8 15,26 0.8,21! 9.6,28.4! 1.6,35.6! 17,31.6 30,33.6 41.6,30.6 49.4,26.6 58,25.4!")
    p.shape("35.6,21.2 33,10 26.4,0 14,-9! 18.6,2.6 21.4,13.4 24.6,23.8")
    p.shape("41,18.8 43.4,8 54.6,-4.4! 51,7.4 47.6,17.4")
    p.shape("40.6,19.2 45.6,23.2 51,21.4")
    p.dot(46.4, 20.4, 0.7)
    p.shape("20.4,-1.4 26,7.6 29.4,19")


@drawing(turn=14)
def chick(p):
    p.shape("15,8 21.4,3 27.4,6 28.6,13 33.4,20 31,30 21,35 9,33.4 0.8,22.6! 8,21.4 13.6,17 z")
    p.shape("28.4,9 34.4,11 28.8,13.6")
    p.dot(23.4, 10, 0.9)
    p.shape("10.6,24 17,29.6 24,26 25,19.4 17,19.6 z")
    p.line(17.4, 35, 16.8, 40.4, 13.2, 41.4, soft=0.8)
    p.line(24, 34.4, 24, 40, 20.6, 41.4, soft=0.8)
    p.ticks((22.6, 2.6, 21.6, -1.4), (25, 3.6, 26.4, 0))


@drawing(turn=10)
def snail(p):
    t = np.linspace(0, 2.35 * 2 * math.pi, 220)
    r = 13.6 - 11.6 * (t / t[-1]) ** 0.85
    p.add(np.stack([27 + r * np.cos(t + 2.2), 15 + r * np.sin(t + 2.2)], 1))
    p.shape("19,26 13,25 10.4,18 8,13.6 3.8,13.4 1.4,17.4 2.6,25 7,31.6 14,33.4 47,33.4! 42.4,28.6 36,25.2")
    p.shape("4.4,13.4 3.4,9 0.8,6")
    p.shape("7.6,13.6 8.4,9 11.4,6.4")
    p.dot(0.4, 4.8, 0.8)
    p.dot(12.4, 5.2, 0.8)
    p.dot(5, 18.4)
    p.shape("4.4,23 7,23.8 8.6,22")


@drawing(turn=24)
def bee(p):
    p.shape("6,20 9,13.6 18,11.6 27,14.4 31.4,21 27,27.4 18,29.6 9,26.6 z")
    p.shape("14.4,12.4 16.6,20.6 14.4,28.8")
    p.shape("20.6,12.2 23,20.8 20.6,29.2")
    p.shape("17,11.6! 9,6 10,-1.6 17.4,0.6 19,8 17,11.6! z")
    p.shape("20,11.8! 21.4,3 28,-0.6 31.4,5.4 26.4,10.6 z")
    p.dot(9.8, 18.6, 0.8)
    p.shape("9.4,14 6.4,11.4 5.6,8")
    p.line(31.4, 21, 35, 21.2)
    p.ticks((38.6, 19.6, 41, 17.6), (42.6, 14, 42.8, 11), (40.6, 8, 38, 7.4))


@drawing(turn=60)
def ladybird(p):
    p.arc(15, 21, 13.4, 13.6)
    p.arc(15, 9.6, 7.4, 6.6, 195, 345)
    p.shape("15,7.6 15,21 15,34.4")
    p.arc(8.8, 17, 2.1)
    p.arc(21.2, 17, 2.1)
    p.arc(9, 26, 2.1)
    p.arc(21, 26, 2.1)
    p.shape("12,3.6 10.6,0.4 7.6,-0.6")
    p.shape("18,3.6 19.4,0.4 22.4,-0.6")
    p.ticks((2.6, 15, -0.8, 12.6), (1.4, 22, -2.2, 22.4), (27.4, 15, 30.8, 12.6), (28.6, 22, 32.2, 22.4))


@drawing(turn=45)
def paw(p):
    p.shape("14,14.4 8,17.4 4.4,23 7.4,27.6 14,26 20.6,27.6 23.6,23 20,17.4 z")
    p.arc(4, 13, 3, 4, turn=-22)
    p.arc(10.2, 6.2, 3.1, 4.3, turn=-8)
    p.arc(17.8, 6.2, 3.1, 4.3, turn=8)
    p.arc(24, 13, 3, 4, turn=22)


@drawing()
def butterfly(p):
    for m in (1, -1):
        w = lambda *xy: [(19 + m * x, y) for x, y in xy]
        p.add(spline(w((0, 15), (7, 4.4), (15.6, 0.8), (18.4, 7), (13.6, 15.4), (3, 17.8)), False))
        p.add(spline(w((3, 17.8), (11, 17.6), (14.4, 24), (9.6, 30), (3.6, 26.4), (0, 20.6)), False))
        p.add(spline(w((0, 11), (1.4, 5), (4.4, 0.6)), False))
        p.arc(19 + m * 12, 8.2, 2.2)
        p.arc(19 + m * 8.4, 23.4, 1.6)
    p.line(19, 11, 19, 27.6)


@drawing(turn=14)
def penguin(p):
    p.shape("15,0.8 8,3.6 5.4,11.6 2.6,24 6,37 15,40.4 24,37 27.4,24 24.6,11.6 22,3.6 z")
    p.shape("15,9.6! 11.4,7.6 8.6,11 9,16 6.8,25 9.4,34 15,36.4 20.6,34 23.2,25 21,16 21.4,11 18.6,7.6 z")
    p.dot(12, 12.6, 0.7)
    p.dot(18, 12.6, 0.7)
    p.line(12.8, 15.6, 17.2, 15.6, 15, 18.6, closed=True, soft=0.6)
    p.shape("3.4,20 -0.8,26.4 0.4,30")
    p.shape("26.6,20 30.8,26.4 29.6,30")
    p.shape("7,41.6 10,39.6 13.4,41.8 z")
    p.shape("16.6,41.8 20,39.6 23,41.6 z")


@drawing(turn=14)
def hedgehog(p):
    p.shape("9.4,16! 9,10.6! 12.6,12! 13.4,6! 17.2,8.8! 20,2.8! 22.8,7.4! 28,3! 28.8,8.6! 34.8,7! 33.6,12.4! 39.4,13.6! 36.4,17.6! 41,21.6! 36.6,23.4! 38,28.6!", soft=0.9)
    p.shape("9.4,16 5.6,20.6 0.8,23.6 3,27.6 8,29 38,29! 38,28.6")
    p.dot(8.8, 21.4, 0.8)
    p.dot(1.4, 23.4, 1.1)
    p.shape("9.4,16 14,18.6 14.6,24 12,29")
    p.ticks((12, 31.8, 14.4, 31.8), (30, 31.8, 32.4, 31.8), (21, 14, 22.4, 17), (28, 13.6, 28.8, 16.8), (24.4, 20.6, 25.6, 23.6), (32, 20, 32.8, 23))


# Toys, clothes and things about the house


@drawing()
def game_pad(p):
    p.shape("11,4 22,5.6 33,4 40.4,10.6 43.2,24 37.4,28 30.6,20.4 22,19.4 13.4,20.4 6.6,28 0.8,24 3.6,10.6 z")
    p.ticks((12.4, 9, 12.4, 15), (9.4, 12, 15.4, 12))
    p.dot(31.6, 9.4, 0.8)
    p.dot(34.4, 12.2, 0.8)
    p.dot(31.6, 15, 0.8)
    p.dot(28.8, 12.2, 0.8)
    p.line(20.4, 11.6, 23.6, 11.6)


@drawing(flip=False)
def clapper(p):
    p.rect(1, 17, 40, 24, 2.6)
    p.line(1.4, 24, 40.6, 24)
    for x in (9, 18.4, 27.8, 37.2):
        p.line(x, 17.4, x - 4, 23.6)
    p.turned(-15, 2, 16)
    p.rect(1, 8.6, 40, 6.6, 1.6)
    for x in (9, 18.4, 27.8, 37.2):
        p.line(x - 4, 9, x, 14.8)
    p.turned()
    p.line(17.4, 28.6, 17.4, 36.4, 25, 32.5, closed=True)


@drawing(turn=14)
def television(p):
    p.rect(0, 11, 44, 29, 5)
    p.rect(4.6, 15.4, 26.4, 20.2, 4)
    p.arc(37.4, 19.6, 2)
    p.arc(37.4, 26.6, 2)
    p.ticks((35.4, 32.4, 39.4, 32.4), (35.4, 35.4, 39.4, 35.4), (9, 40.4, 7, 44), (35, 40.4, 37, 44))
    p.line(12.6, 1, 22, 10.8, 32, 0)
    p.dot(11.8, 0, 0.8)
    p.dot(32.8, -1, 0.8)
    p.shape("9,25.6 12.4,21 15.6,28 19.4,22.6 22.6,28 26.4,24")


@drawing(turn=20)
def robot(p):
    p.rect(5.6, 6.6, 24.8, 17, 4)
    p.arc(13, 14, 2.6)
    p.arc(23, 14, 2.6)
    p.ticks((14, 19.8, 22, 19.8), (18, 6.4, 18, 2.6), (15, 23.8, 15, 27), (21, 23.8, 21, 27))
    p.arc(18, 0.6, 1.8)
    p.line(5.4, 12, 2.4, 12, 2.4, 18, 5.4, 18, soft=1)
    p.line(30.6, 12, 33.6, 12, 33.6, 18, 30.6, 18, soft=1)
    p.rect(8, 27, 20, 14.6, 3)
    p.heart(18, 34, 3.8)
    p.shape("8,30.4 2.6,32 0.8,37.4")
    p.shape("28,30.4 33.4,28.4 35.6,23.6")
    p.line(13, 41.8, 13, 46, 9.6, 46, soft=0.8)
    p.line(23, 41.8, 23, 46, 26.4, 46, soft=0.8)


@drawing(turn=20)
def ghost(p):
    p.shape("15,0.8 5.4,5 1.4,16 1.6,37! 6.2,33.4! 10.6,37.4! 15,33.4! 19.4,37.4! 23.8,33.4! 28.4,37! 28.6,16 24.6,5 z", soft=2.2)
    p.arc(10.6, 14.4, 1.2, 2)
    p.arc(19.4, 14.4, 1.2, 2)
    p.shape("11.6,21 15,24.4 18.4,21")


@drawing()
def gift(p):
    p.rect(2, 18, 34, 22, 2.4)
    p.rect(0, 10.6, 38, 7.4, 2)
    p.ticks((15.8, 11, 15.8, 39.6), (22.2, 11, 22.2, 39.6))
    p.shape("19,10.4! 10.6,9.6 6,4.8 9.6,0.8 16,3.6 z")
    p.shape("19,10.4! 27.4,9.6 32,4.8 28.4,0.8 22,3.6 z")


@drawing()
def party_hat(p):
    p.shape("16,5! 2,37.6! 9,41 23,41 30,37.6! z", soft=1)
    p.ripple(16, 2, 3.6, 0.8, 7)
    p.shape("10.6,18 15.4,20.6 22,19.4")
    p.shape("6.2,28.4 15,32 26.4,29.6")
    p.dot(15.6, 26, 0.9)
    p.dot(11, 36.4, 0.9)
    p.dot(21, 36.8, 0.9)
    p.dot(15.8, 14, 0.9)


@drawing(turn=30)
def popper(p):
    p.line(0.8, 40, 11.6, 15.6, 25, 29, closed=True)
    p.shape("11.6,15.6 15.4,16.6 22.4,23 25,29")
    p.ticks((8.4, 23.4, 17, 32), (4.8, 31.2, 9.8, 36.2))
    p.shape("20.4,15 19.4,9.6 23.6,7 22,1.6")
    p.shape("26.6,20.6 32,21.4 34,17 39.6,18.4")
    p.star(31.4, 7.4, 4.6, 0.46, soft=0.8)
    p.arc(13.4, 7.6, 1.7)
    p.arc(36.6, 26, 1.7)
    p.ticks((27, 14, 28.6, 12.4), (31.6, 28.4, 33.4, 30), (14.6, 1, 15.6, 3))


@drawing()
def crown(p):
    p.line(3, 27, 0.8, 8, 10.4, 15.4, 18, 2.6, 25.6, 15.4, 35.2, 8, 33, 27, closed=True)
    p.line(2.6, 22, 33.4, 22)
    p.arc(0.8, 5.4, 1.7)
    p.arc(18, 0, 1.8)
    p.arc(35.2, 5.4, 1.7)
    p.line(18, 12.6, 20.4, 15.4, 18, 18.2, 15.6, 15.4, closed=True, soft=0.6)


@drawing(turn=60)
def key(p):
    p.arc(9, 9.4, 8.4)
    p.heart(8.6, 9.8, 3.6)
    p.line(17, 7.4, 43, 7.4, 44.6, 9.4, 43, 11.4, 39.6, 11.4, 39.6, 17, 35.6, 17, 35.6, 14, 32.8, 14, 32.8, 17, 28.8, 17, 28.8, 11.4, 17, 11.4, soft=0.8)


@drawing()
def padlock(p):
    p.rect(0.8, 17, 28.4, 22, 4)
    p.shape("5.8,17 5.8,9.6 8.6,3.4 15,0.8 21.4,3.4 24.2,9.6 24.2,17")
    p.shape("10.2,17 10.2,10 12,6.4 15,5.2 18,6.4 19.8,10 19.8,17")
    p.arc(15, 25.6, 2.6)
    p.line(15, 28.4, 15, 33)


@drawing(turn=60)
def magnifier(p):
    p.arc(15, 15, 14.2)
    p.arc(15, 15, 9.6, a=185, b=250)
    p.turned(45, 15, 15)
    p.rect(31.4, 11.8, 18.4, 6.4, 2.6)
    p.line(29.4, 15, 31.2, 15)
    p.turned()


@drawing(turn=70)
def pencil(p):
    p.line(0.8, 5.6, 10, 1, 41.6, 1, 41.6, 10.4, 10, 10.4, closed=True, soft=0.8)
    p.shape("10,1 11.4,3.4! 10,5.6 11.4,8! 10,10.4", soft=0.6)
    p.line(11.6, 5.7, 41.4, 5.7)
    p.line(3.6, 4.2, 3.6, 7.1)
    p.shape("41.6,1! 45.4,1! 45.4,10.4! 41.6,10.4!", soft=0.8)
    p.shape("45.4,1 49.6,1.6 51,5.7 49.6,9.8 45.4,10.4")


@drawing()
def book(p):
    p.shape("24,7! 17,2.6 9,1.4 1,3.4! 1,30! 9,28 17,29.2 24,33.4! 31,29.2 39,28 47,30! 47,3.4! 39,1.4 31,2.6 z")
    p.line(24, 7, 24, 33.4)
    p.shape("6,9.4 12,8.8 18.6,12")
    p.shape("6,15.4 12,14.8 18.6,18")
    p.shape("6,21.4 12,20.8 18.6,24")
    p.heart(35.4, 15.4, 5.6)


@drawing(turn=20)
def desk_lamp(p):
    p.shape("4,45.6 6,42 20,42 22,45.6 z")
    p.line(13, 42, 5, 25.6, 18.6, 9.6)
    p.arc(5, 25.6, 2)
    p.turned(40, 20, 8)
    p.shape("15.6,6! 17,2 23,2 24.4,6! 30,17! 10,17! z")
    p.arc(20, 17.4, 3.6, a=0, b=180)
    p.turned()
    p.ticks((18.6, 27, 19.6, 32), (26.6, 25, 30.6, 29.4), (31, 18.6, 36.4, 20.4))


@drawing(turn=22)
def light_bulb(p):
    p.arc(15, 15, 13, a=128, b=412)
    p.shape("7,25.2 9.4,28.4 9.6,31.4! 20.4,31.4! 20.6,28.4 23,25.2")
    p.ticks((10, 35, 20, 35))
    p.shape("11.4,38.4 15,40.6 18.6,38.4")
    p.shape("12.4,31 11.4,21 9.8,17 12.4,15.8 15,19 17.6,15.8 20.2,17 18.6,21 17.6,31")
    p.ticks((-2.4, 4.6, -6, 2.4), (-3.4, 15, -7.4, 15), (32.4, 4.6, 36, 2.4), (33.4, 15, 37.4, 15), (15, -2.4, 15, -6.2))


@drawing(turn=60)
def plug(p):
    p.shape("9,14! 9.4,22.6 13,28.6 19,31 25,28.6 28.6,22.6 29,14! z")
    p.line(12.4, 13.8, 12.4, 5, 15.8, 5, 15.8, 13.8, soft=0.9)
    p.line(22.2, 13.8, 22.2, 5, 25.6, 5, 25.6, 13.8, soft=0.9)
    p.shape("19,31 19,39 25,43 31.4,38 27,32.6 24.6,38.6 31,46 40,43.4")
    p.line(20.6, 17.4, 17, 21.8, 21, 21.8, 17.6, 26, soft=0.5)


@drawing()
def watch(p):
    p.arc(14, 25, 12)
    p.shape("7.4,14.8! 8.8,0.8! 19.2,0.8! 20.6,14.8!")
    p.shape("7.4,35.2! 8.8,49.2! 19.2,49.2! 20.6,35.2!")
    p.line(14, 18.6, 14, 25, 18.6, 27.8, soft=0.4)
    p.line(26.4, 25, 28.8, 25)
    p.ticks((14, 4.8, 14, 5.6), (14, 9.4, 14, 10.2), (12, 44.6, 16, 44.6), (12, 40, 16, 40))


@drawing()
def glasses(p):
    p.shape("1,5 10,1.4 19.6,4 20.6,11 15.4,18 6.4,17.6 1.6,12 z")
    p.shape("49,5 40,1.4 30.4,4 29.4,11 34.6,18 43.6,17.6 48.4,12 z")
    p.shape("20.4,7 25,4.6 29.6,7")
    p.shape("1,5 -3.4,2.4 -5.4,-1.6")
    p.shape("49,5 53.4,2.4 55.4,-1.6")
    p.ticks((6.4, 9.6, 9.6, 6), (35.4, 9.6, 38.6, 6))


@drawing()
def sneaker(p):
    p.shape("2.4,23! 3,10 4.6,3! 12.6,5 17.6,2! 22.6,8 28.4,14 38,17.4 46.6,19.4 48.6,23! z")
    p.shape("1.4,23.2! 0.8,28 3,30.2 46,30.2 50,27.8 48.8,23.2!")
    p.ticks((20.4, 10.6, 24.8, 7.4), (24, 14, 28.2, 10.8), (28, 16.8, 31.8, 13.6))
    p.star(13, 14.4, 4.6, 0.48, soft=0.9)
    p.shape("39.4,17.8 38,20.4 38.6,23")


@drawing()
def sock(p):
    p.shape("8,0.8! 22.4,0.8! 21.8,18 24.4,25 33,31 33.4,38.6 26.4,41.4 15,36.6 6.8,28.4 z", soft=2)
    p.line(7.8, 7, 22.2, 7)
    p.shape("6.8,27.4 12,24.6 16.6,30.6 15,36.6")
    p.shape("28.4,28 26,33 27.6,41")
    p.ticks((9.6, 12.4, 20, 12.4), (9.2, 17.4, 19.8, 17.4))


@drawing()
def t_shirt(p):
    p.shape("12.6,1! 16.4,4.6 25.6,4.6 29.4,1! 40.6,7.6! 36.6,17! 31.4,15! 31.6,37.4! 10.4,37.4! 10.6,15! 5.4,17! 1.4,7.6! z")
    p.shape("12.6,1 15.6,8 26.4,8 29.4,1")
    p.shape("15.4,22 18.2,18.6 21,22 23.8,18.6 26.6,22")
    p.shape("15.4,28 18.2,24.6 21,28 23.8,24.6 26.6,28")


@drawing(turn=28)
def mitten(p):
    p.shape("7,26! 4.6,16 5.4,5.6 12,0.8 18.8,4 21,13.6! 26.4,9.4 30,13 27.4,20 22,26! z")
    p.rect(5.4, 26, 18, 8.4, 2.4)
    p.ticks((11.4, 27, 11.4, 33.4), (17.4, 27, 17.4, 33.4))
    p.heart(12.8, 14.4, 4.4)


@drawing(turn=45)
def guitar(p):
    p.shape("13,28 6.4,29.6 4.6,35.4 6,40.4 1.2,47.4 3,56.6 13,60.8 23,56.6 24.8,47.4 20,40.4 21.4,35.4 19.6,29.6 z")
    p.arc(13, 42.4, 3.8)
    p.line(8.6, 52.6, 17.4, 52.6)
    p.line(10.6, 28, 10.6, 9.4)
    p.line(15.4, 28, 15.4, 9.4)
    p.line(9.6, 9.2, 8.8, 0.8, 17.2, 0.8, 16.4, 9.2, closed=True)
    p.ticks((5.6, 2.8, 7.4, 2.8), (5.8, 6.6, 7.8, 6.6), (18.6, 2.8, 20.4, 2.8), (18.2, 6.6, 20.2, 6.6), (11, 15, 15, 15), (11, 21.4, 15, 21.4))


@drawing(turn=16)
def drum(p):
    p.arc(20, 14, 17.4, 5.8)
    p.arc(20, 31, 17.4, 5.8, 0, 180)
    p.line(2.6, 14, 2.6, 31)
    p.line(37.4, 14, 37.4, 31)
    p.line(3, 16, 8.6, 34.6, 14.4, 19.4, 20, 36.4, 25.6, 19.4, 31.4, 34.6, 37, 16, soft=0.9)
    p.line(6, -4.4, 19.4, 12)
    p.line(36, -3, 22.4, 11.4)
    p.arc(4.8, -5.9, 1.9)
    p.arc(37.3, -4.4, 1.9)


@drawing(turn=60)
def basketball(p):
    p.arc(16, 16, 15.2)
    p.shape("16,0.8 17.6,16 16,31.2")
    p.shape("0.8,16 16,14.4 31.2,16")
    p.shape("5.6,5 11,15.6 5.6,27")
    p.shape("26.4,5 21,15.6 26.4,27")


@drawing(turn=60)
def football(p):
    p.arc(16, 16, 15.2)
    ring = [(math.cos(math.radians(a)), math.sin(math.radians(a))) for a in range(-90, 270, 72)]
    p.line(*[16 + 5.6 * v for c in ring for v in c], closed=True, soft=0.6)
    for c, s in ring:
        p.line(16 + 5.6 * c, 16 + 5.6 * s, 16 + 10.6 * c, 16 + 10.6 * s)
    for a in range(-90, 270, 72):
        at = lambda d, r: (16 + r * math.cos(math.radians(a + d)), 16 + r * math.sin(math.radians(a + d)))
        p.line(*at(-19, 15), *at(0, 10.6), *at(19, 15), soft=0.6)


@drawing(turn=45)
def racket(p):
    inside = lambda x, y: ((x - 13) / 11.6) ** 2 + ((y - 16) / 14.8) ** 2 < 1
    p.arc(13, 16, 12, 15.2)
    for x in (7, 13, 19):
        p.line(x, 0, x, 32, keep=inside)
    for y in (6.4, 12.8, 19.2, 25.6):
        p.line(0, y, 26, y, keep=inside)
    p.shape("7,29.6 9.4,34 10.8,38")
    p.shape("19,29.6 16.6,34 15.2,38")
    p.rect(10.4, 38, 5.2, 15.6, 1.8)
    p.arc(27, 40, 4.6)
    p.arc(31.4, 36.6, 4.6, a=110, b=172)


@drawing(turn=28)
def skateboard(p):
    p.shape("1,3.4 3,1.4 8.6,5.8 15,7.2 39,7.2 45.4,5.8 51,1.4 53,3.4 47,9.6 39,11.4 15,11.4 7,9.6 z")
    for x in (14.4, 39.6):
        p.arc(x, 16.6, 3.8)
        p.dot(x, 16.6)
    p.ticks((22, 14.6, 32, 14.6))


@drawing(turn=60)
def dice(p):
    p.line(17, 1, 32, 9, 32, 25.6, 17, 33.8, 2, 25.6, 2, 9, closed=True, soft=2)
    p.line(2.4, 9.4, 17, 17.2, 31.6, 9.4)
    p.line(17, 17.2, 17, 33.4)
    p.arc(17, 9, 1.8, 1.1)
    p.dot(6.4, 15.4, 0.8)
    p.dot(12.6, 26.8, 0.8)
    p.dot(20.6, 27.4, 0.8)
    p.dot(24.4, 21.4, 0.8)
    p.dot(28.2, 15.4, 0.8)


@drawing(turn=60)
def puzzle(p):
    p.shape("2,9.4! 12,9.4! 10.6,5.4 12.6,1.8 17,0.8 21.4,1.8 23.4,5.4 22,9.4! 32,9.4! 32,19! 28,17.6 24.8,19.8 24.4,23.6 24.8,27.4 28,29.6 32,28.2! 32,38! 2,38! z", soft=1)


@drawing(turn=16)
def alarm_clock(p):
    p.arc(18, 23, 14)
    p.shape("4.4,13.4! 2.4,7 7.4,2.8 13.6,6.6! z")
    p.shape("31.6,13.4! 33.6,7 28.6,2.8 22.4,6.6! z")
    p.line(18, 8.8, 18, 4.6)
    p.line(14.6, 3.6, 21.4, 3.6)
    p.line(18, 15, 18, 23, 23.4, 25.6, soft=0.4)
    p.ticks((8.6, 33.6, 5.4, 38.4), (27.4, 33.6, 30.6, 38.4), (8, 23, 9, 23), (27, 23, 28, 23), (18, 32, 18, 33))


@drawing()
def calendar(p):
    p.rect(0, 4, 36, 33, 3.6)
    p.line(0.4, 13.4, 35.6, 13.4)
    p.ticks((10, 0.8, 10, 7.4), (26, 0.8, 26, 7.4))
    p.heart(24.6, 28.4, 4.4)
    for x, y in ((8, 20), (16, 20), (24, 20), (8, 26), (14.6, 26), (8, 32), (14.6, 32)):
        p.dot(x, y, 0.6)


@drawing(turn=45)
def palette(p):
    p.shape("21,1 7,5.4 0.9,17.6 6.4,29.6 18,33 22.4,28.6 20.6,23.6 25.4,20.4 35,22 41,15.4 36.4,5.8 z")
    p.arc(10.6, 13, 2.6)
    p.arc(19.4, 8, 2.6)
    p.arc(29.6, 9.4, 2.6)
    p.arc(10.4, 22.8, 2.6)


@drawing()
def trophy(p):
    p.shape("8,1! 30,1! 29,14 25,21.4 19,24 13,21.4 9,14 z")
    p.shape("8.2,4 2,3.6 1.4,10 5,15.4 10,16.6")
    p.shape("29.8,4 36,3.6 36.6,10 33,15.4 28,16.6")
    p.shape("16.4,23.6 16.6,30 13,33.4! 25,33.4! 21.4,30 21.6,23.6")
    p.rect(10, 33.4, 18, 5.4, 1.4)
    p.star(19, 10.4, 5.4, 0.48, soft=0.9)


@drawing()
def diamond(p):
    p.line(8.4, 2, 28, 2, 35.6, 11, 18.2, 31, 0.8, 11, closed=True, soft=1)
    p.line(1, 11, 35.4, 11)
    p.line(8.4, 2, 12.6, 11, 18.2, 2, 23.8, 11, 28, 2, soft=0.4)
    p.line(12.6, 11, 18.2, 31, 23.8, 11, soft=0.4)


@drawing(turn=45)
def scissors(p):
    p.arc(7, 34, 6)
    p.arc(27, 34, 6)
    p.line(10.6, 29.2, 26.6, 0.8)
    p.line(23.4, 29.2, 7.4, 0.8)
    p.shape("26.6,0.8 25.4,11 18.8,23.4")
    p.shape("7.4,0.8 8.6,11 15.2,23.4")
    p.dot(17, 20, 0.8)


@drawing(turn=60)
def feather(p):
    p.shape("6,50 9,38 13,22 21,3")
    p.shape("9.6,37 2.6,31 3.4,22! 5.4,23 5,13 11,5 22,0.8! 24.4,11 21.4,21! 19.8,20.4 17,30 9.6,37", soft=0.8)
    p.ticks((11.4, 28.4, 6.8, 25.6), (13.4, 20.8, 8.6, 17.4), (12.2, 25.6, 17.4, 24.4), (14.8, 17.4, 20.2, 15.4), (16.4, 13.6, 13, 9.6))


@drawing(turn=16)
def snowman(p):
    p.arc(16, 13, 7.4)
    p.arc(16, 31, 12, keep=lambda x, y: (x - 16) ** 2 + (y - 13) ** 2 > 60)
    p.line(7.6, 6.8, 24.4, 6.8)
    p.line(10.6, 6.6, 11, -1, 21, -1, 21.4, 6.6, soft=1)
    p.dot(13.4, 11.4, 0.6)
    p.dot(18.6, 11.4, 0.6)
    p.line(16, 14, 21.4, 15.4, soft=0.4)
    p.dot(16, 26.4, 0.7)
    p.dot(16, 31.4, 0.7)
    p.dot(16, 36.4, 0.7)
    p.line(5, 26.6, -2.4, 20.4)
    p.line(0.6, 22.8, -2.8, 24)
    p.line(27, 26.6, 34.4, 20.4)
    p.line(31.4, 22.8, 34.8, 24)


@drawing(turn=60)
def snowflake(p):
    for i in range(6):
        p.turned(i * 60, 16, 16)
        p.line(16, 16, 16, 0.8)
        p.line(12, 2.8, 16, 7, 20, 2.8, soft=0.4)
    p.turned()


@drawing(turn=60)
def smile(p):
    p.arc(15, 15, 14.2)
    p.ticks((10.4, 9.4, 10.4, 12.4), (19.6, 9.4, 19.6, 12.4))
    p.shape("7.6,17! 10.4,22.4 15,24 19.6,22.4 22.4,17! z", soft=1)


@drawing(turn=40)
def cool_smile(p):
    p.arc(16, 16, 15)
    p.shape("5.6,11.6! 14.4,11.6! 14,16.2 10.2,18 6.6,16.2 z", soft=1)
    p.shape("17.6,11.6! 26.4,11.6! 25.4,16.2 21.8,18 18,16.2 z", soft=1)
    p.shape("14.4,12.4 16,11.8 17.6,12.4")
    p.shape("11,22.6 16,25.4 21.6,21.6")


@drawing(turn=40)
def heart(p):
    p.heart(16, 16, 15.6)
    p.shape("5,13.4 5.6,8.4 9.4,6.4")


@drawing(turn=40)
def hearts(p):
    p.heart(12, 13, 11.4)
    p.shape("22,21.6! 24.8,18.4 29.4,18.6 31.4,22.6 29,28 21.6,34! 14.4,28.6 13.4,25.6")
    p.shape("4.4,10.4 4.8,7 7.4,5.6")


# What goes into the gaps, from the larger to the smaller

FILLERS = {
    "sparkle": lambda p: p.star(0, 0, 6.4, 0.3, 4, soft=1.6),
    "little_heart": lambda p: p.heart(0, 0, 4.4),
    "little_star": lambda p: p.star(0, 0, 5.2, 0.48, soft=0.9),
    "crescent": lambda p: p.shape("1.6,-5! -3.4,-3 -4.6,2 -1,5.4 4.6,4! 0.4,2 -0.6,-2 z", soft=0.8),
    "drop": lambda p: p.shape("0,-5.4! 3.2,0.6 0,4 -3.2,0.6 z", soft=0.6),
    "squiggle": lambda p: p.shape("-8,1.4 -5,-1.8 -1.7,1.8 1.7,-1.8 5,1.8 8,-1.4"),
    "wave": lambda p: p.shape("-5,1 -2,-1.8 1.6,1.8 5,-1"),
    "swirl": lambda p: p.shape("5,3 0,5 -4.6,1.6 -3,-3.6 2,-4 3.6,0 0.6,1.6"),
    "triangle": lambda p: p.line(0, -4.2, 4.4, 3.4, -4.4, 3.4, closed=True),
    "ring": lambda p: p.arc(0, 0, 2.7),
    "little_ring": lambda p: p.arc(0, 0, 1.9),
    "plus": lambda p: p.ticks((-3.2, 0, 3.2, 0), (0, -3.2, 0, 3.2)),
    "bow": lambda p: p.arc(0, 2, 4.4, a=205, b=335),
    "dash": lambda p: p.line(-2.6, 0, 2.6, 0),
    "point": lambda p: p.dot(0, 0, 0.75),
}

# ---- laying them out ----------------------------------------------------------------------------


def draw(name):
    """The strokes of a drawing, centred on the origin."""
    pen = Pen()
    (FILLERS[name] if name in FILLERS else DRAWINGS[name][0])(pen)
    every = np.vstack(pen.strokes)
    return [s - (every.min(0) + every.max(0)) / 2 for s in pen.strokes]


def pose(strokes, degrees, flip, wobble):
    """Turns a drawing and lets it waver a little, so that no line is quite straight and no two copies are equal."""
    a = math.radians(degrees)
    turn = np.array([[math.cos(a), math.sin(a)], [-math.sin(a), math.cos(a)]])
    waves = [(wobble.uniform(0, 6.3), 6.28 / wobble.uniform(16, 36), wobble.uniform(0, 6.3), wobble.uniform(0, 6.3)) for _ in range(3)]
    out = []
    for s in strokes:
        s = s * (-1, 1) if flip else s
        move = np.zeros_like(s)
        for direction, pace, x, y in waves:
            along = (s[:, 0] * math.cos(direction) + s[:, 1] * math.sin(direction)) * pace
            move += np.stack([np.sin(along + x), np.sin(along + y)], 1) * 0.26
        out.append((s + move) @ turn)
    return out


def ink(strokes, size, origin, scale, width=LINE):
    """Strokes as an anti-aliased picture, 0 to 255."""
    fine = 3
    canvas = np.zeros((round(size[1] * scale) * fine, round(size[0] * scale) * fine), np.uint8)
    for s in strokes:
        points = np.round((s + origin) * scale * fine * 16 - 8).astype(np.int32)
        cv2.polylines(canvas, [points.reshape(-1, 1, 2)], False, 255, max(1, round(width * scale * fine)), cv2.LINE_AA, 4)
    return cv2.resize(canvas, None, fx=1 / fine, fy=1 / fine, interpolation=cv2.INTER_AREA)


def silhouette(strokes):
    """The filled outline of a drawing as a mask, and where its corner is."""
    every = np.vstack(strokes)
    low = np.floor(every.min(0)).astype(int) - 3
    w, h = np.ceil(every.max(0)).astype(int) + 3 - low
    lines = (ink(strokes, (w, h), -low, 1) > 40).astype(np.uint8)
    outlines, _ = cv2.findContours(lines, cv2.RETR_EXTERNAL, cv2.CHAIN_APPROX_NONE)
    return cv2.drawContours(lines, outlines, -1, 1, cv2.FILLED), low


def grown(mask, by, wrap=False):
    """`mask` with `by` pixels added all around; with `wrap` across the tile's edges too."""
    disc = cv2.getStructuringElement(cv2.MORPH_ELLIPSE, (2 * by + 1, 2 * by + 1))
    if not wrap:
        return cv2.dilate(mask, disc)
    return cv2.dilate(cv2.copyMakeBorder(mask, by, by, by, by, cv2.BORDER_WRAP), disc)[by:-by, by:-by]


def room(taken):
    """How far each pixel is from the nearest one that is taken."""
    edge = TILE // 4
    return cv2.distanceTransform(cv2.copyMakeBorder(1 - taken, edge, edge, edge, edge, cv2.BORDER_WRAP), cv2.DIST_L2, 5)[edge:-edge, edge:-edge]


def far(spots, spot):
    """How far the nearest of `spots` is, measured around the edges of the tile."""
    gaps = [[min(abs(a - b) % TILE, TILE - abs(a - b) % TILE) for a, b in zip(s, spot)] for s in spots]
    return min((math.hypot(*g) for g in gaps), default=TILE)


class Field:
    """The tile while it fills up."""

    def __init__(self):
        self.taken = np.zeros((TILE, TILE), np.uint8)
        self.placed = []  # (name, strokes, centre)

    def put(self, name, strokes, centre):
        self.taken[self.cover(silhouette(strokes), centre)] = 1
        self.placed.append((name, strokes, centre))

    def cover(self, outline, centre):
        """The pixels under a silhouette whose origin is at `centre`; what leaves the tile comes in opposite."""
        (picture, low), (ys, xs) = outline, np.nonzero(outline[0])
        return (ys + low[1] + centre[1]) % TILE, (xs + low[0] + centre[0]) % TILE

    def of(self, name):
        return [c for n, _, c in self.placed if n == name]

    def snuggest(self, poses, name, apart):
        """The pose and place where the drawing touches most neighbours without coming closer than AIR.

        One correlation per pose tests every place at once: what lies within AIR of the drawing forbids
        the place, what lies just beyond it counts as a neighbour.
        """
        spectrum = cv2.dft(self.taken.astype(np.float32))
        best = (0, None, None)
        for strokes in poses:
            picture, low = silhouette(strokes)
            picture = cv2.copyMakeBorder(picture, 8, 8, 8, 8, cv2.BORDER_CONSTANT)
            near, wide = grown(picture, AIR), grown(picture, AIR + 4)
            weights = np.zeros((TILE, TILE), np.float32)
            weights[: near.shape[0], : near.shape[1]] = (wide - near).astype(np.float32) - 4000.0 * near
            product = cv2.mulSpectrums(spectrum, cv2.dft(weights), 0, conjB=True)
            score = cv2.idft(product, flags=cv2.DFT_REAL_OUTPUT | cv2.DFT_SCALE) / float((wide - near).sum())
            for x, y in self.of(name):
                cx, cy = x + low[0] - 8, y + low[1] - 8
                dx, dy = (np.abs((np.arange(TILE) - c + TILE / 2) % TILE - TILE / 2) for c in (cx, cy))
                score[(dx[None, :] ** 2 + dy[:, None] ** 2) < apart**2] = -1
            y, x = np.unravel_index(int(score.argmax()), score.shape)
            if score[y, x] > best[0]:
                best = (float(score[y, x]), strokes, ((int(x) + 8 - low[0]) % TILE, (int(y) + 8 - low[1]) % TILE))
        return best


def lay_out(dice):
    field = Field()
    shapes = {name: draw(name) for name in [*DRAWINGS, *FILLERS]}
    area = {name: int(silhouette(shapes[name])[0].sum()) for name in DRAWINGS}
    names = sorted(DRAWINGS, key=area.get, reverse=True)

    def poses(name, count):
        _, turn, flip = DRAWINGS[name]
        return [pose(shapes[name], dice.uniform(-turn, turn), flip and dice.random() < 0.5, dice) for _ in range(count)]

    # The largest first and far from each other, so that they do not gather in one corner.
    large, rest = names[:24], names[24:]
    for name in large:
        spots = [(dice.randrange(TILE), dice.randrange(TILE)) for _ in range(400)]
        centre = max(spots, key=lambda s: far([c for _, _, c in field.placed], s))
        field.put(name, poses(name, 1)[0], centre)
    # Then everything else, each where it fits best; twice over, and the small ones a third time.
    for queue, apart in ((rest, 0), (names, 250), (names[len(names) // 3 :], 200), (names[len(names) // 2 :], 170)):
        queue = list(queue)
        while queue:
            score, strokes, centre = 0, None, None
            for name in queue[:2]:
                found = field.snuggest(poses(name, 6), name, apart)
                if found[0] > score:
                    (score, strokes, centre), chosen = found, name
            if strokes is None:
                queue = queue[2:]
                continue
            field.put(chosen, strokes, centre)
            queue.remove(chosen)
    fill(field, shapes, dice)
    return field


def fill(field, shapes, dice):
    """Small things into the gaps, always into the widest one that is left and as large as it takes."""
    nudges = ((0, 0), (2, 0), (-2, 0), (0, 2), (0, -2))

    def fitting(name, x, y, free):
        tilt = 40 if name == "little_heart" else 180
        for _ in range(8):
            strokes = pose(shapes[name], dice.uniform(-tilt, tilt), False, dice)
            outline = silhouette(strokes)
            for dx, dy in nudges:
                if free[field.cover(outline, (x + dx, y + dy))].all():
                    return strokes, (x + dx, y + dy)

    while True:
        free = 1 - grown(field.taken, 3, wrap=True)
        depth = room(1 - free)
        y, x = map(int, np.unravel_index(int(depth.argmax()), depth.shape))
        if depth[y, x] < 2.2:
            return
        for name in FILLERS:
            apart = 24 if name in ("point", "dash") else 90
            found = far(field.of(name), (x, y)) >= apart and fitting(name, x, y, free)
            if found:
                field.put(name, *found)
                break
        else:
            field.put("point", shapes["point"], (x, y))


# ---- the file -----------------------------------------------------------------------------------


def curves(p, tolerance=0.14):
    """Cubic curves that stay within `tolerance` of a run of points, as (control, control, end)."""
    step = np.gradient(p, axis=0)
    heading = step / np.maximum(np.linalg.norm(step, axis=1), 1e-9)[:, None]

    def go(a, b):
        q, d = p[a : b + 1], p[b] - p[a]
        t = np.r_[0, np.cumsum(np.linalg.norm(np.diff(q, axis=0), axis=1))]
        t = (t / max(t[-1], 1e-9))[:, None]
        b0, b1, b2, b3 = (1 - t) ** 3, 3 * t * (1 - t) ** 2, 3 * t**2 * (1 - t), t**3
        left, right = b1 * heading[a], -b2 * heading[b]
        gap = q - q[0] * (b0 + b1) - q[-1] * (b2 + b3)
        m = np.array([[(left * left).sum(), (left * right).sum()], [(left * right).sum(), (right * right).sum()]])
        third = float(np.linalg.norm(d)) / 3
        one, two = third, third
        if abs(np.linalg.det(m)) > 1e-9:
            one, two = np.linalg.solve(m, [(left * gap).sum(), (right * gap).sum()])
            one, two = (one, two) if one > 0 and two > 0 else (third, third)
        c1, c2 = q[0] + heading[a] * one, q[-1] - heading[b] * two
        off = np.linalg.norm(b0 * q[0] + b1 * c1 + b2 * c2 + b3 * q[-1] - q, axis=1)
        if b - a < 3 or off.max() < tolerance:
            return [(c1, c2, q[-1])]
        middle = min(max(a + int(off.argmax()), a + 1), b - 1)
        return go(a, middle) + go(middle, b)

    return go(0, len(p) - 1)


def numbers(values):
    """Values with one decimal, as short as SVG allows: "3-.5 12.4"."""
    out = ""
    for v in values:
        text = re.sub(r"^(-?)0\.", r"\1.", f"{v:.1f}".removesuffix(".0")).replace("-0", "0")
        out += text if not out or text.startswith("-") else " " + text
    return out


def path(strokes, centre):
    """Path data with one decimal, each point relative to the one before as it was written."""
    out = ""
    for s in strokes:
        at = np.round(s[0] + centre, 1)
        out += "M" + numbers(at)
        for piece in curves(s + centre):
            written = np.round(np.asarray(piece) - at, 1)
            out += "c" + numbers(written.ravel())
            at = np.round(at + written[-1], 1)
    return out


def svg(field):
    lines = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {TILE} {TILE}"><g fill="none" stroke="#000" stroke-width="{LINE}" stroke-linecap="round" stroke-linejoin="round">']
    for _, strokes, centre in field.placed:
        every = np.vstack(strokes) + centre
        low, high = every.min(0) - LINE, every.max(0) + LINE
        # What leaves the tile on one side comes in again on the other.
        for dx in (-TILE, 0, TILE):
            for dy in (-TILE, 0, TILE):
                if (high + (dx, dy) > 0).all() and (low + (dx, dy) < TILE).all():
                    lines.append(f'<path d="{path(strokes, np.asarray(centre) + (dx, dy))}"/>')
    return "\n".join([*lines, "</g></svg>", ""])


def main():
    command, *rest = sys.argv[1:] or ["build"]
    if command == "sheet":
        return sheet(rest[0], rest[1:])
    field = lay_out(random.Random(SEED))
    target = Path(rest[0]) if rest else Path(__file__).parent.parent / "assets/wallpaper/doodles.svg"
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(svg(field), encoding="ascii", newline="\n")
    names = [n for n, _, _ in field.placed]
    kinds = {n for n in names if n in DRAWINGS}
    print(f"{sum(n in kinds for n in names)} drawings of {len(kinds)} kinds and {sum(n in FILLERS for n in names)} small things")
    print(f"widest gap {2 * room(field.taken).max():.1f} px, {target.stat().st_size / 1000:.0f} kB")


def sheet(path, names):
    names = names or list(DRAWINGS)
    cell, columns, zoom = 64, 10, 3
    rows = math.ceil(len(names) / columns)
    page = np.full((rows * cell * zoom, columns * cell * zoom), 255, np.uint8)
    for i, name in enumerate(names):
        y, x = divmod(i, columns)
        picture = ink(pose(draw(name), 0, False, random.Random(i)), (cell, cell), (cell / 2, cell / 2), zoom)
        page[y * cell * zoom : (y + 1) * cell * zoom, x * cell * zoom : (x + 1) * cell * zoom] -= picture
        cv2.putText(page, name, (x * cell * zoom + 4, (y + 1) * cell * zoom - 5), cv2.FONT_HERSHEY_SIMPLEX, 0.42, 130, 1, cv2.LINE_AA)
    cv2.imwrite(path, page)


if __name__ == "__main__":
    main()
