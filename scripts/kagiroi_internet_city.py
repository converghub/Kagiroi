#!/usr/bin/env python3
"""Bake Dawn's desktop Internet district. No network or external art is needed.

The GPU shapes and the software mesh use one right-handed coordinate system.
The four terminals on each island correspond to consecutive sky_pages rows.
Luminous arches use the directed edges of that snapshot. The other circuits
carry ambient animation, never measured network traffic.
"""

import argparse
import math
import hashlib
import zipfile
from math import cos, sin, pi, tau
from pathlib import Path
import random
from struct import pack, unpack_from, iter_unpack
import zlib

ROOT = Path(__file__).resolve().parents[1] / "libraryOS"
ASSETS = ROOT / "displayos/assets/spatial"
# Ground, colour, and the projected sign on each station.
PORTS = [
    ((-18, -4, 32), (255, 164, 64), "RUST"),
    ((17, -3, 32), (255, 70, 88), "MEDIA"),
    ((36, 1, 6), (91, 223, 255), "WIKI"),
    ((32, 6, -22), (175, 120, 255), "GITHUB"),
    ((15, 9, -45), (80, 155, 255), "NASA"),
    ((-15, 9, -45), (255, 132, 188), "MUSEUM"),
    ((-32, 6, -22), (63, 253, 168), "MDN"),
    ((-36, 1, 6), (58, 206, 250), "EARTH"),
]
CORE = (0, 12, -6)
OPEN = (0, 29, 83, 0, 0.287, 0, 0.421, 86)
TEAL, ICE, GOLD = (19, 208, 252), (179, 246, 255), (255, 171, 66)
INK, STEEL = (11, 24, 51), (43, 82, 113)
# Added to the kind of a software primitive that lies on the one before it. The
# painter sorts whole primitives by depth, so a board would cover the far end of
# its own letters. With this bit a primitive takes the depth of the one before
# it, and the order in the file decides.
ON_LAST = 4


def shift(p, x=0, y=0, z=0):
    return p[0] + x, p[1] + y, p[2] + z


def scaled(p, k):
    return tuple(round(v * k) for v in p)


def circle(p, r, a, slope=0):
    return shift(p, r * cos(a), r * sin(a) * sin(slope), r * sin(a) * cos(slope))


def shade(rgb, gain):
    return tuple(min(255, int(v * gain)) for v in rgb)


# Public-domain Natural Earth 1:110m land v4.0.0. Pack four pixels per
# five degrees. The checked-in mask permits a completely offline bake.
# https://naturalearth.s3.amazonaws.com/110m_physical/ne_110m_land.zip
LAND = ASSETS / "earth.mask"
WIDTH, HEIGHT = 288, 144


def land_mask(archive):
    if hashlib.sha256(archive.read_bytes()).hexdigest() != (
        "1926c621afd6ac67c3f36639bb1236134a48d82226dc675d3e3df53d02d2a3de"
    ):
        raise ValueError("Unexpected Natural Earth 110m land archive")
    with zipfile.ZipFile(archive) as src:
        shp = src.read("ne_110m_land.shp")
    pixels = bytearray(WIDTH * HEIGHT // 8)
    at = 100
    while at < len(shp):
        size = unpack_from(">I", shp, at + 4)[0] * 2
        body = shp[at + 8 : at + 8 + size]
        at += 8 + size
        assert unpack_from("<I", body)[0] == 5
        n, count = unpack_from("<II", body, 36)
        splits = [*unpack_from(f"<{n}I", body, 44), count]
        pts = list(iter_unpack("<2d", body[44 + n * 4 :]))
        rows = [[] for _ in range(HEIGHT)]
        for a, b in zip(splits, splits[1:]):
            for (x, y), (u, v) in zip(pts[a : b - 1], pts[a + 1 : b]):
                if y > v:
                    x, y, u, v = u, v, x, y
                for j in range(
                    math.ceil((y + 90) * HEIGHT / 180 - 0.5),
                    math.ceil((v + 90) * HEIGHT / 180 - 0.5),
                ):
                    lat = (j + 0.5) * 180 / HEIGHT - 90
                    lon = x + (u - x) * (lat - y) / (v - y)
                    rows[j].append(math.ceil((lon + 180) * WIDTH / 360 - 0.5))
        for j, crossings in enumerate(rows):
            crossings.sort()
            assert len(crossings) % 2 == 0
            for left, right in zip(crossings[::2], crossings[1::2]):
                for x in range(left, right):
                    bit = j * WIDTH + x
                    pixels[bit // 8] |= 1 << (bit % 8)
    return pixels


class Scene:
    def __init__(self, land):
        self.land = land
        self.rng = random.Random(99217)
        self.vertices, self.indices, self.boxes = bytearray(), [], bytearray()
        self.edges, self.dots, self.packets = bytearray(), bytearray(), bytearray()
        self.points, self.prim = {}, bytearray()

    def primitive(self, a, b, c, kind, width, color, alpha=255, on_last=False):
        def index(p):
            return self.points.setdefault(scaled(p, 128), len(self.points))

        self.prim += pack(
            "<3H2B4B",
            index(a),
            index(b),
            index(c),
            kind | (ON_LAST if on_last else 0),
            min(255, round(width * 256)),
            *color,
            alpha,
        )

    def line(self, a, b, color, width=0.036, alpha=214, cpu=False, on_last=False):
        self.edges += pack(
            "<6h4BHH",
            *scaled(a, 128),
            *scaled(b, 128),
            *color,
            alpha,
            round(width * 4096),
            0,
        )
        if cpu:
            self.primitive(a, b, a, 1, width * 2, color, alpha, on_last)

    def dot(self, a, color, size=0.4, alpha=210, cpu=False):
        self.dots += pack("<3hH4B", *scaled(a, 128), round(size * 660), *color, alpha)
        if cpu:
            self.primitive(a, a, a, 2, size * 0.48, color, alpha)

    def circle(
        self,
        p,
        r,
        color,
        width=0.038,
        alpha=224,
        slope=0,
        n=96,
        start=0,
        sweep=tau,
        cpu=False,
    ):
        prev = circle(p, r, start, slope)
        for j in range(1, n + 1):
            here = circle(p, r, start + j * sweep / n, slope)
            self.line(prev, here, color, width, alpha, cpu)
            prev = here

    def box(self, p, dims, color, angle=0, material=0, cpu=False, board=False):
        rot = (0, sin(angle / 2), 0, cos(angle / 2))
        self.boxes += pack(
            "<3h3H4B4h16x",
            *scaled(p, 128),
            *scaled(dims, 512),
            *color,
            material,
            *scaled(rot, 32767),
        )
        if cpu:
            u, v, w = [d / 2 for d in dims]
            corners = [
                shift(
                    p,
                    x * cos(angle) + z * sin(angle),
                    y,
                    z * cos(angle) - x * sin(angle),
                )
                for y in (-v, v)
                for x, z in [(-u, w), (u, w), (u, -w), (-u, -w)]
            ]
            faces = [
                ((0, 1, 5, 4), 1),
                ((1, 2, 6, 5), 0.6),
                ((2, 3, 7, 6), 0.79),
                ((3, 0, 4, 7), 0.65),
                ((4, 5, 6, 7), 1.35),
            ]
            if board:
                # The front comes last, and what is drawn on it follows. The two
                # large faces start with a triangle whose middle is over the
                # middle of the board, so that from every side the nearer one of
                # them is painted over the other.
                front = faces.pop(0)
                for face, gain in [*faces, front]:
                    a, b, c, d = [corners[i] for i in face]
                    top = tuple((x + y) / 2 for x, y in zip(c, d))
                    for k, tri in enumerate([(a, b, top), (b, c, top), (a, top, d)]):
                        self.primitive(*tri, 0, 0, shade(color, gain), on_last=k > 0)
                return
            for face, gain in faces:
                a, b, c, d = [corners[i] for i in face]
                for tri in [(a, b, c), (a, c, d)]:
                    self.primitive(*tri, 0, 0, shade(color, gain))

    def lathe(self, p, profile, n=48, cpu=False, glass=False):
        # Each row controls the colour of the band up to the next row.
        for j, ((r, y, c), (radius, height, _)) in enumerate(zip(profile, profile[1:])):
            base = len(self.vertices) // 24
            slope = math.atan2(r - radius, height - y)
            last = None
            for i in range(n + 1):
                theta = tau * i / n
                normal = (cos(theta) * cos(slope), sin(slope), sin(theta) * cos(slope))
                rgb = shade(c, 0.79 + 0.21 * sin(theta * 2 + 0.85))
                pair = (
                    circle(shift(p, y=y), r, theta),
                    circle(shift(p, y=height), radius, theta),
                )
                for k, point in enumerate(pair):
                    self.vertices += pack(
                        "<8h8B",
                        *scaled(point, 128),
                        8 if glass else 0,
                        round(i / n * 16384),
                        round((j + k) / (len(profile) - 1) * 16384),
                        0,
                        0,
                        *rgb,
                        255,
                        *(round((v + 1) * 127.5) for v in normal),
                        255,
                    )
                if last is not None:
                    idx = base + i * 2
                    if r:
                        self.indices.extend((idx - 2, idx - 1, idx))
                        if cpu:
                            self.primitive(*last, pair[0], 0, 0, rgb)
                    if radius:
                        self.indices.extend((idx - 1, idx + 1, idx))
                        if cpu:
                            self.primitive(last[1], pair[1], pair[0], 0, 0, rgb)
                last = pair

    def route(self, a, b, bend, color, period, count=3, cpu=False, glow=True):
        prev = a
        if glow:
            for n in range(1, 41):
                t = n / 40
                pos = tuple(
                    x + (y - x) * t + h * sin(pi * t) for x, y, h in zip(a, b, bend)
                )
                self.line(prev, pos, color, 0.033, 166, cpu)
                if n % 5 == 0:
                    self.dot(pos, color, 0.28, 144)
                prev = pos
        for j in range(count):
            self.packets += pack(
                "<16f",
                *scaled(a, 128),
                period * j / count,
                *scaled(b, 128),
                period,
                *scaled(bend, 128),
                period * 0.97,
                float(color == GOLD),
                0,
                0,
                0,
            )

    def globe(self, p, r):
        profile = [
            (r * cos(i * pi / 36), r * sin(i * pi / 36), (12, 66, 129))
            for i in range(-18, 19)
        ]
        self.lathe(p, profile, 80, glass=True)
        # The inside of the grid is ocean. Diminish pixel size toward the poles.
        rng = random.Random(91)
        for j in range(HEIGHT):
            lat = pi * ((j + 0.5) / HEIGHT - 0.5)
            for i in range(WIDTH):
                bit = j * WIDTH + i
                if not (self.land[bit // 8] & (1 << (bit % 8))):
                    continue
                lon = tau * ((i + 0.5) / WIDTH - 0.5) - math.radians(116)
                radial = (r + 0.115) * cos(lat)
                here = shift(
                    p, radial * sin(lon), (r + 0.115) * sin(lat), radial * cos(lon)
                )
                tint = (55, 240, 234) if rng.random() < 0.84 else (149, 248, 255)
                self.dot(
                    here,
                    tint,
                    0.097 + 0.083 * cos(lat),
                    rng.randrange(154, 237),
                    j % 3 == 0 and i % 3 == 0,
                )
        for k in range(-6, 7):
            a = k * pi / 14
            self.circle(
                shift(p, y=r * sin(a)),
                r * cos(a) + 0.04,
                TEAL,
                0.023,
                159,
                n=64,
                cpu=True,
            )
        for k in range(12):
            a = k * pi / 12
            for i in range(64):

                def meridian(j):
                    theta = j * tau / 64
                    return shift(
                        p,
                        r * cos(theta) * cos(a),
                        r * sin(theta),
                        r * cos(theta) * sin(a),
                    )

                self.line(meridian(i), meridian(i + 1), TEAL, 0.023, 135, cpu=True)
        # Inclined, incomplete orbital rails. Every fifth bearing has a hub.
        for k, slope in enumerate([0.32, -0.68, 1.34]):
            radius = r + 2.2 + k * 1.7
            for i in range(5):
                a = i * tau / 5 + k
                color = GOLD if k == 0 else TEAL
                self.circle(p, radius, color, 0.062, 210, slope, 36, a, 1.13, cpu=True)
                self.circle(p, radius + 0.22, color, 0.027, 170, slope, 36, a, 1.18)
                self.dot(circle(p, radius, a, slope), color, 0.98, 235, True)
                for j in range(15):
                    t = a + 0.076 * j
                    self.line(
                        circle(p, radius + 0.32, t, slope),
                        circle(p, radius + (0.82 if j % 5 == 0 else 0.52), t, slope),
                        color,
                    )
        for j in range(1300):
            self.dot(
                circle(
                    p,
                    r + self.rng.uniform(0.1, 0.35),
                    self.rng.uniform(0, tau),
                    self.rng.uniform(0, tau),
                ),
                ICE,
                self.rng.uniform(0.08, 0.31),
                193,
                j % 6 == 0,
            )

    def city(self):
        self.globe(CORE, 9.8)
        for j in range(12):
            p = (0, -9 + j * 0.77, -6)
            self.circle(
                p,
                8.3 - 3 * sin(pi * j / 12),
                TEAL if j % 4 else GOLD,
                0.05,
                200,
                cpu=j % 3 == 0,
            )
        for j in range(96):
            a = j * tau / 96
            self.line(
                circle((0, -24, -6), 3.7, a),
                circle((0, 1.9, -6), 3.7, a),
                TEAL,
                0.027,
                64,
            )
        for i, port in enumerate(PORTS):
            self.station(i, *port)
            p, tint, _ = port
            hub = shift(CORE, y=-10)
            for lane in (-1, 0, 1):
                self.route(
                    shift(p, x=lane * 0.34, y=-1.6),
                    shift(hub, x=lane * 0.34),
                    (0, -7, 0),
                    GOLD if lane == 0 else TEAL,
                    4 + i * 0.15,
                    cpu=lane == 0,
                )
            for lane in (-1, 1):
                q = PORTS[(i + 1) % len(PORTS)][0]
                self.route(
                    shift(p, z=lane * 0.5),
                    shift(q, z=lane * 0.5),
                    (0, -2, 0),
                    tint if lane == 1 else TEAL,
                    3.6,
                    cpu=lane == 1,
                )

        rows = (ROOT / "common/src/sky_pages.tsv").read_text().splitlines()
        assert len(rows) == len(PORTS) * 4
        for i, row in enumerate(rows):
            mask = int(row.split("\t")[3], 16)
            assert 0 <= mask < 1 << len(rows) and not mask & (1 << i)
            for j in range(len(rows)):
                if mask & (1 << j):
                    near = i // 4 == j // 4
                    self.route(
                        terminal(i),
                        terminal(j),
                        (0, (0.38 if near else 8) + 0.18 * (i % 4 + j % 4), 0),
                        GOLD if i % 4 == 0 else TEAL,
                        1.9 if near else 5.5,
                        1,
                        cpu=not near and i % 4 == 0,
                        glow=i % 4 == 0 or (near and i < j),
                    )
        self.skyline()

    def station(self, i, p, tint, name):
        # Stepped ceramic decks, exposed fibres, reflected light on the bevels.
        self.lathe(
            p,
            [
                (0, -8, INK),
                (2.5, -7, STEEL),
                (4, -4, INK),
                (7.7, -3, tint),
                (7.9, -2.8, INK),
                (8.4, -1.3, STEEL),
                (8.4, -0.6, INK),
                (7.9, 0, (20, 43, 68)),
                (0, 0, INK),
            ],
            32,
            True,
        )
        for radius, y in [
            (8.52, -1.3),
            (7.95, -2.75),
            (7.8, 0.05),
            (6.85, 0.06),
            (4.8, 0.07),
            (2.3, -7.1),
        ]:
            self.circle(
                shift(p, y=y), radius, tint, 0.063, 230, n=64, cpu=radius in (7.8, 7.95)
            )
        for j in range(80):
            a = j * tau / 80
            self.line(
                circle(shift(p, y=0.08), 7.5, a),
                circle(shift(p, y=0.08), 6.9 if j % 4 else 5.1, a),
                tint,
                0.035,
            )
            self.dot(circle(shift(p, y=-1.95), 8.36, a), tint, 0.35 if j % 4 else 0.72)
            if j % 2:
                h = self.rng.uniform(1, 5)
                b = circle(shift(p, y=-3.2), 5.65, a)
                self.box(shift(b, y=-h * 0.5), (0.47, h, 0.65), shade(tint, 0.4), -a, 1)
                self.line(b, shift(b, y=-h * 1.6), tint, 0.026, 142)
        for j in range(34):
            a = tau * (j / 34) * 0.60 + pi * 0.91
            r = 6.35 if j % 2 else 5.4
            base = circle(p, r, a)
            h = self.rng.uniform(1, 6) + (3 if j % 7 == 0 else 0)
            self.tower(base, 0.9, h, tint, j % 3 == 0)
        for j in range(4):
            t = terminal(4 * i + j)
            self.box(
                shift(t, y=-0.74),
                (1.13, 1.48, 0.83),
                shade(tint, 0.48),
                material=1,
                cpu=True,
            )
            self.box(t, (1.21, 0.1, 0.91), tint)
            self.dot(shift(t, y=0.12), tint, 0.58, 245, True)
        self.landmark(i, p, tint)
        self.sign(shift(p, y=3.74, z=4.15), name, tint)

    def tower(self, p, w, h, tint, cpu=False):
        color = shade(tint, self.rng.uniform(0.16, 0.48))
        self.box(
            shift(p, y=h / 2),
            (w, h, w),
            color,
            material=self.rng.choice((1, 12)),
            cpu=cpu,
        )
        self.box(shift(p, y=h), (w * 1.03, 0.08, w * 1.03), tint)
        self.box(shift(p, y=h * 1.04), (w * 0.62, h * 0.08, w * 0.62), INK)
        if h > 5:
            a = shift(p, y=h * 1.1)
            b = shift(a, y=h * 0.16)
            self.line(a, b, tint, 0.044, 210, cpu)
            self.dot(b, GOLD if h > 12 else tint, 0.44, 224, cpu)
            for k in (-1, 1):
                q = shift(p, x=k * w * 0.505, z=w * 0.505)
                self.line(q, shift(q, y=h), tint, 0.034, 147, cpu)

    def landmark(self, i, p, tint):
        if i == 0:
            for level in range(4):
                base = shift(p, y=level * 2.3 + 0.2)
                r = 4.55 - level * 0.55
                self.box(
                    shift(base, y=0.84),
                    (r, 1.72, r),
                    (143, 54, 32),
                    material=1,
                    cpu=True,
                )
                self.lathe(
                    base,
                    [
                        (r, 1.65, INK),
                        (r * 0.85, 1.72, STEEL),
                        (r * 0.43, 2.53, INK),
                        (0, 2.53, INK),
                    ],
                    8,
                    True,
                )
                self.circle(shift(base, y=1.67), r, tint, 0.102, n=8, cpu=True)
            self.line(shift(p, y=9), shift(p, y=13), GOLD, 0.09, 255, True)
            self.dot(shift(p, y=13), GOLD, 1, 250, True)
        elif i in (1, 3, 6):
            center = shift(p, y=6.2)
            if i == 1:
                paths = [[(-0.94, -1.44), (1.7, 0), (-0.94, 1.44), (-0.94, -1.44)]]
            else:
                paths = [
                    [(-1.35, -1), (-2.4, 0), (-1.35, 1)],
                    [(-0.55, -1.43), (0.55, 1.43)],
                    [(1.35, -1), (2.4, 0), (1.35, 1)],
                ]
            strokes = [
                (shift(center, *a, 0.27), shift(center, *b, 0.27))
                for path in paths
                for a, b in zip(path, path[1:])
            ]
            for j in range(3):
                self.box(
                    shift(center, x=j * 0.56, y=j * 0.41, z=-j * 0.54),
                    (7.8, 5.4, 0.4),
                    (23, 36, 60) if j == 0 else shade(tint, 0.51),
                    cpu=True,
                    board=True,
                )
                if j == 0:
                    for a, b in strokes:
                        self.primitive(a, b, a, 1, 0.308, tint, on_last=True)
            for side in (-1, 1):
                self.tower(shift(p, x=side * 3.42), 0.68, 9.75, tint, True)
            for a, b in strokes:
                self.line(a, b, tint, 0.154, 255)
        elif i in (4, 7):
            center = shift(p, y=7)
            self.tower(p, 1.3, 5, tint, True)
            for j in range(7):
                self.circle(
                    center, 3.5, tint, 0.057, 230, pi * j / 7, 48, cpu=j % 2 == 0
                )
            self.circle(center, 4.42, GOLD, 0.1, 255, 0.55, cpu=True)
            self.dot(center, ICE, 2.4, 244, True)
        else:
            for k in range(12):
                self.tower(circle(p, 3, k * pi / 6), 0.68, 6, tint, True)
            self.lathe(
                p,
                [
                    (4, 6, tint),
                    (4, 6.4, STEEL),
                    (2.5, 8, INK),
                    (0.5, 9, tint),
                    (0, 9, INK),
                ],
                20,
                True,
            )
            for j in range(3):
                self.circle(
                    shift(p, y=6.3 + j * 0.83), 4 - j * 0.94, tint, 0.078, cpu=True
                )

    def sign(self, p, name, color):
        # Nine-point stroke alphabet for the luminous, in-world marquees.
        paths = {
            "A": "63158 35",
            "B": "602586 35",
            "D": "6015876",
            "E": "2068 34",
            "G": "206854",
            "H": "06 28 35",
            "I": "02 17 68",
            "K": "06 238",
            "M": "60428",
            "N": "6082",
            "O": "02860",
            "R": "60253 48",
            "S": "203586",
            "T": "02 17",
            "U": "0682",
            "V": "072",
            "W": "06482",
        }
        w = 0.92 * len(name)
        self.box(p, (w + 0.55, 1.89, 0.22), INK, cpu=True, board=True)
        for i, letter in enumerate(name):

            def point(v):
                return shift(
                    p,
                    0.92 * i - w / 2 + 0.15 + int(v) % 3 * 0.306,
                    0.545 - int(v) // 3 * 0.545,
                    0.133,
                )

            for stroke in paths[letter].split():
                for a, b in zip(stroke, stroke[1:]):
                    self.line(point(a), point(b), ICE, 0.044, 255, True, True)
        self.line(
            shift(p, -w / 2, -0.79, 0.133),
            shift(p, w / 2, -0.79, 0.133),
            color,
            0.055,
            255,
            True,
            True,
        )

    def skyline(self):
        for i in range(940):
            a = self.rng.random() * tau
            d = self.rng.uniform(63, 146)
            # Keep a clear approach from the opening eye and the return loop.
            if sin(a) > 0.8 and abs(d * cos(a)) < 26:
                d = 112 + (d - 63) * 0.5
            w = self.rng.uniform(1, 4.1)
            h = self.rng.uniform(5, 31) + (self.rng.random() ** 6) * 23
            self.tower(
                circle((0, -29, 0), d, a),
                w,
                h,
                self.rng.choice((TEAL, TEAL, (105, 129, 255), GOLD)),
                i % 14 == 0,
            )
        for j in range(100):
            a = tau * j / 100
            p = circle((0, -17, 0), self.rng.uniform(8, 25), a)
            q = circle((0, -17, 0), self.rng.uniform(45, 88), a)
            self.line(p, q, TEAL, 0.051, 114, True)
            self.dot(q, GOLD, 0.64, 210)
            self.route(p, q, (0, 0.1, 0), TEAL, 7, 2, glow=False)
        for i in range(3600):
            p = circle(
                (0, self.rng.uniform(-19, 60), 0),
                self.rng.uniform(21, 127),
                self.rng.random() * tau,
            )
            self.dot(
                p,
                self.rng.choice((TEAL, GOLD, ICE)),
                self.rng.uniform(0.065, 0.36),
                160,
                i % 8 == 0,
            )

    def output(self):
        def block(data):
            assert len(data) <= 3_200_000
            packed = zlib.compress(data, 9)
            return pack("<2I", len(data), len(packed)) + packed

        counts = (
            len(self.vertices) // 24,
            len(self.indices),
            len(self.boxes) // 40,
            len(self.edges) // 20,
            len(self.dots) // 12,
            len(self.packets) // 64,
        )
        stream = self.vertices + self.boxes + self.edges + self.dots + self.packets
        deltas = bytearray()
        previous = 0
        for index in self.indices:
            deltas += pack("<I", (index - previous) & 0xFFFFFFFF)
            previous = index
        print("KGI1", counts, len(stream), len(deltas))
        assert len(stream) + len(deltas) <= 5_135_496
        yield (
            "internet.kgi",
            pack("<4s6I", b"KGI1", *counts) + block(stream) + block(deltas),
        )
        print("KGS1", len(self.points), len(self.prim) // 12)
        assert len(self.points) <= 60000 and len(self.prim) <= 22000 * 12
        header = pack(
            "<4s3I8f",
            b"KGS1",
            len(self.points),
            len(self.prim) // 12,
            len(PORTS),
            *OPEN,
        )
        sites = b"".join(pack("<3f", *shift(p, y=5)) for p, _, _ in PORTS)
        yield (
            "internet.kg3",
            header + sites + b"".join(pack("<3h", *p) for p in self.points) + self.prim,
        )
        yield "internet-tour.f32le", tour()


def terminal(page):
    return shift(PORTS[page // 4][0], (page % 4 - 1.5) * 2.1, 1.6, 5.65)


def tour():
    # Continuous cubic orbit. Look direction winds clockwise once around the hub.
    # Keep the eye clear of the globe even between keys and unwrap yaw before interpolation.
    controls = [
        (*OPEN[:6], 0),
        (-7, 15, 60, -0.27, 0.38, -0.086, -0.45),
        (-9, 6, 43, -0.27, 0.12, 0.045, 0.36),
        (-3, 3, 26, 0.38, -0.12, 0.095, 0.54),
        (13, 8, 16, -0.41, -0.13, -0.15, -0.74),
        (21, 16, 1, -1.23, 0.22, -0.08, -0.29),
        (16, 19, -20, -2.15, 0.31, -0.06, -0.27),
        (0, 15, -30, -3.14, 0.22, -0.09, -0.55),
        (-17, 9, -19, -4.11, -0.08, -0.105, -0.63),
        (-21, 6, -2, -4.94, -0.21, -0.12, -0.66),
        (-14, 11, 11, -5.44, 0.05, -0.05, -0.21),
        (-4, 18, 23, -6.02, 0.27, 0.082, 0.47),
        (6, 28, 41, -6.59, 0.41, 0.092, 0.52),
        (9, 33, 69, -6.49, 0.35, 0.05, 0.31),
    ]

    def control(i):
        laps, k = divmod(i, len(controls))
        x, y, z, yaw, pitch, roll, bank = controls[k]
        return x, y, z, yaw - laps * tau, pitch, roll, bank

    result = bytearray()
    for tick in range(841):
        i, rem = divmod(tick, 60)
        t = rem / 60

        def catmull(a, b, c, d):
            return b + 0.5 * t * (
                c - a + t * (2 * a - 5 * b + 4 * c - d + t * (3 * b - a - 3 * c + d))
            )

        x, y, z, yaw, pitch, roll, bank = map(
            catmull, control(i - 1), control(i), control(i + 1), control(i + 2)
        )
        assert math.dist((x, y, z), CORE) > 17
        assert all(
            math.dist((x, z), (p[0], p[2])) > 8.45 or y - p[1] > 14 for p, _, _ in PORTS
        )
        # Keep a sensible pivot for manual controls when a low pass is paused.
        result += pack(
            "<9f",
            x,
            y,
            z,
            yaw,
            pitch,
            roll,
            OPEN[6],
            max(14, math.dist((x, y, z), (0, 5, 0))),
            bank,
        )
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    parser.add_argument(
        "--land-archive",
        type=Path,
        help="Rebuild earth.mask from Natural Earth 110m land v4.0.0",
    )
    args = parser.parse_args()
    data = land_mask(args.land_archive) if args.land_archive else LAND.read_bytes()
    if len(data) != WIDTH * HEIGHT // 8:
        raise ValueError("invalid earth mask size")
    if args.land_archive:
        if args.check:
            if data != LAND.read_bytes():
                raise SystemExit("stale earth mask")
        else:
            LAND.write_bytes(data)
    scene = Scene(data)
    scene.city()
    for name, data in scene.output():
        path = ASSETS / name
        if args.check:
            if data != path.read_bytes():
                raise SystemExit(f"stale asset: {path}")
        else:
            path.write_bytes(data)


if __name__ == "__main__":
    main()
