"""Zeichnet die Smilies: `smilies.ttf` für den Chat und `smilies.png` für das Schreibfeld.

Aufruf in diesem Ordner: python smilies.py
Die Reihenfolge muss zu `src/smilies.rs` passen, Neues nur hinten anfügen.
Jedes Gesicht liegt auf einer Fläche von 64 mal 64 und besteht aus einfarbigen Lagen.
"""

import math, re, struct, zlib

DARK, RED, BLUE, WHITE = "3b2010", "e5645f", "6db3f2", "ffffff"
DOUGH, EDGE = "dfa75f", "a86b32"


def points(d, steps=8):
    """Linien eines SVG-Pfads mit den Befehlen M, L, H, V, Q, C, A (nur Kreise) und Z."""
    out, line, x, y, cmd = [], [], 0, 0, ""
    parts = re.findall(r"[a-zA-Z]|-?\d*\.?\d+", d)
    i = 0

    def take(n):
        nonlocal i
        i += n
        return [float(v) for v in parts[i - n : i]]

    while i < len(parts):
        if parts[i].isalpha():
            cmd = parts[i]
            i += 1
        rel, c = cmd.islower(), cmd.upper()
        ox, oy = (x, y) if rel else (0, 0)
        if c == "Z":
            out.append((line, True))
            line = []
            continue
        if c == "M":
            if line:
                out.append((line, False))
            a = take(2)
            x, y = ox + a[0], oy + a[1]
            line = [(x, y)]
            cmd = "l" if rel else "L"
        elif c == "L":
            a = take(2)
            x, y = ox + a[0], oy + a[1]
            line.append((x, y))
        elif c in "HV":
            a = take(1)[0]
            x, y = (ox + a, y) if c == "H" else (x, oy + a)
            line.append((x, y))
        elif c in "QC":
            a = take(4 if c == "Q" else 6)
            p = [(x, y)] + [(ox + a[k], oy + a[k + 1]) for k in range(0, len(a), 2)]
            for s in range(1, steps + 1):
                t, q = s / steps, p
                while len(q) > 1:
                    q = [
                        (u[0] + (v[0] - u[0]) * t, u[1] + (v[1] - u[1]) * t)
                        for u, v in zip(q, q[1:])
                    ]
                line.append(q[0])
            x, y = p[-1]
        elif c == "A":
            r, _, _, large, sweep, ex, ey = take(7)
            ex, ey = ox + ex, oy + ey
            mx, my, dx, dy = (x + ex) / 2, (y + ey) / 2, ex - x, ey - y
            n = math.hypot(dx, dy)
            h = math.sqrt(max(0, r * r - n * n / 4)) * (1 if large != sweep else -1)
            cx, cy = mx - dy / n * h, my + dx / n * h
            a0, a1 = math.atan2(y - cy, x - cx), math.atan2(ey - cy, ex - cx)
            if sweep and a1 < a0:
                a1 += 2 * math.pi
            if not sweep and a1 > a0:
                a1 -= 2 * math.pi
            for s in range(1, 41):
                t = a0 + (a1 - a0) * s / 40
                line.append((cx + r * math.cos(t), cy + r * math.sin(t)))
            x, y = ex, ey
    if line:
        out.append((line, False))
    return out


def area(p):
    return sum(a[0] * b[1] - b[0] * a[1] for a, b in zip(p, p[1:] + p[:1]))


def ring(x, y, rx, ry=None, n=28):
    ry = ry or rx
    turn = [2 * math.pi * k / n for k in range(n)]
    return [(x + rx * math.cos(t), y + ry * math.sin(t)) for t in turn]


def fill(d, color=DARK):
    return color, [p for p, _ in points(d)]


def dot(x, y, rx, color=DARK, ry=None):
    return color, [ring(x, y, rx, ry)]


def stroke(d, color=DARK, width=3.4):
    """Jedes Teilstück ein Rechteck, an jeder Ecke ein Kreis."""
    r, out = width / 2, []
    for line, closed in points(d, 6):
        line = line + line[:1] if closed else line
        for (ax, ay), (bx, by) in zip(line, line[1:]):
            n = math.hypot(bx - ax, by - ay)
            if n:
                nx, ny = (ay - by) / n * r, (bx - ax) / n * r
                out.append([(ax + nx, ay + ny), (bx + nx, by + ny), (bx - nx, by - ny), (ax - nx, ay - ny)])
        out += [ring(x, y, r, n=10) for x, y in line]
    return color, out


# Angebissen, oben rechts.
SMALL_BITE = "M38 4.6A28 28 0 1 0 59.4 26q-5 2 -7 -2.5q-6 1 -7 -5q-7 0 -6 -7q-3 -3 -1.4 -6.9z"
BIG_BITE = "M30 4.1A28 28 0 1 0 59.8 34q-6 3 -9 -2q-7 2 -9 -5q-8 0 -8 -8q-7 -2 -4 -8q-2 -3 .2 -6.9z"


def cookie(dough=DOUGH, edge=EDGE, shape=SMALL_BITE):
    return [stroke(shape, edge, 5.4), fill(shape, dough)]


def heart(x, y, s):
    d = "M0 9C-14 -1 -8 -10 0 -4C8 -10 14 -1 0 9z"
    line = points(d, 12)[0][0]
    return RED, [[(x + a * s, y + b * s) for a, b in line]]


def drop(x, y):
    line = points("M0 -8q8 10 0 14q-8 -4 0 -14z")[0][0]
    return BLUE, [[(x + a, y + b) for a, b in line]]


EYES = [dot(23, 31, 3.6, ry=4.6), dot(41, 31, 3.6, ry=4.6)]
SMILE = stroke("M21 41q11 11 22 0")
ARCS = stroke("M18 32q5 -7 10 0M36 32q5 -7 10 0")
SHUT = stroke("M18 30q5 5 10 0M36 30q5 5 10 0")
GRIN = [fill("M19 38h26q-1 14 -13 14t-13 -14z".replace("t-13 -14", "q-12 0 -13 -14")), fill("M25 48q7 -5 14 0q-3 4 -7 4q-4 0 -7 -4z", RED)]
SNOT = "a9b765", "6d7c37"
NOSE = "eab974"


def star(x, y, r, color="f3d04e"):
    turn = [math.pi * k / 5 - math.pi / 2 for k in range(10)]
    size = [r, r * 0.48] * 5
    return color, [[(x + s * math.cos(t), y + s * math.sin(t)) for s, t in zip(size, turn)]]


def spiral(x, y, r):
    turn = [(k / 30, 5 * math.pi * k / 30) for k in range(31)]
    line = [f"{x + r * s * math.cos(t):.2f} {y + r * s * math.sin(t):.2f}" for s, t in turn]
    return stroke("M" + "L".join(line), width=2.2)


def eye(x, y, r, look_x=0, look_y=0, pupil=3):
    """Ein weißes Auge mit Rand, die Pupille um `look` verschoben."""
    return [dot(x, y, r + 1.8), dot(x, y, r, WHITE), dot(x + look_x, y + look_y, pupil)]


LEFT, RIGHT = 17, 47


def balls(color=WHITE):
    """Nur zwei große Augäpfel, ohne Keks."""
    return [dot(x, 32, 15.5, ry=21.5) for x in (LEFT, RIGHT)] + [dot(x, 32, 13.5, color, 19.5) for x in (LEFT, RIGHT)]


def pupils(left, right=None, r=6.5):
    """Pupillen mit Glanzpunkt, `left` und `right` sind die Verschiebung aus der Mitte."""
    out = []
    for x, (dx, dy) in ((LEFT, left), (RIGHT, right or left)):
        out += [dot(x + dx, 32 + dy, r), dot(x + dx - r * 0.35, 32 + dy - r * 0.4, r * 0.3, WHITE)]
    return out


def lid(x, outer, inner, below=False):
    """Ein Lid in Keksfarbe bis zu einer Linie, `outer` und `inner` sind deren Höhen am Auge."""
    a, b = (outer, inner) if x == LEFT else (inner, outer)
    cut = lambda px: a + (b - a) * (px - x + 15.5) / 31
    shape = []
    for px, py in ring(x, 32, 15.5, 21.5, 80):
        shape.append((px, max(py, cut(px)) if below else min(py, cut(px))))
    line = f"M{x - 14} {cut(x - 14):.2f}L{x + 14} {cut(x + 14):.2f}"
    return [(DOUGH, [shape]), stroke(line, EDGE, 3)]


FACES = {
    "happy": cookie() + EYES + [SMILE],
    "laugh": cookie() + [ARCS] + GRIN,
    "tears": cookie() + [ARCS] + GRIN + [drop(11, 38), drop(53, 38)],
    "wink": cookie() + [EYES[0], stroke("M36 32q5 -5 10 0"), SMILE],
    "tongue": cookie() + EYES + [stroke("M20 40q12 9 24 0"), fill("M30 44h11v5q0 6 -5.5 6q-5.5 0 -5.5 -6z", RED)],
    "love": cookie() + [heart(22, 30, 0.75), heart(42, 30, 0.75), SMILE],
    "kiss": cookie() + [SHUT, stroke("M30 40q6 1.5 1 4.5q6 1.5 -1 5"), heart(48, 43, 0.65)],
    "cool": cookie()
    + [
        fill("M11 26h42v4q-2 9 -10 9q-8 0 -9 -7h-4q-1 7 -9 7q-8 0 -10 -9z"),
        stroke("M18 30l4 4M39 30l4 4", "7f8ea3", 2.4),
        stroke("M23 46q9 6 18 0"),
    ],
    "sad": cookie() + EYES + [stroke("M22 48q10 -10 20 0")],
    "cry": cookie() + [SHUT, stroke("M23 49q9 -8 18 0"), fill("M20 34h5v13q-2.5 4 -5 0zM39 34h5v13q-2.5 4 -5 0z", BLUE)],
    "angry": cookie("dc7f55", "9c4527")
    + [stroke("M17 24l11 5M47 24l-11 5"), dot(23, 34, 3.4), dot(41, 34, 3.4), stroke("M23 48q9 -9 18 0")],
    "wow": cookie() + [dot(23, 28, 4, ry=5), dot(41, 28, 4, ry=5), dot(32, 46, 5.6, ry=7)],
    "think": cookie()
    + EYES
    + [
        stroke("M18 23q5 -4 10 -1M37 22q5 -3 9 1", width=2.8),
        stroke("M27 42q6 -3 12 0", width=3),
        stroke("M20 61q-3 -9 4 -11l8 -4q4 0 2 4l-3 3h8q4 2 0 5l-7 4z", EDGE, 3),
        fill("M20 61q-3 -9 4 -11l8 -4q4 0 2 4l-3 3h8q4 2 0 5l-7 4z", "f3cf98"),
    ],
    "meh": cookie() + EYES + [stroke("M22 45h20")],
    "sleepy": cookie() + [SHUT, dot(31, 46, 4, ry=3.6), stroke("M45 4h9l-9 9h9M57 15h5l-5 6h5", "8fb8ff", 2.8)],
    "sick": cookie(*SNOT) + [stroke("M18 27l9 3l-9 3M46 27l-9 3l9 3"), stroke("M20 46q3 -5 6 0q3 5 6 0q3 -5 6 0q3 5 6 0")],
    "party": cookie()
    + [ARCS]
    + GRIN
    + [
        fill("M9 20L20 -1L34 14q-13 0 -25 6z", "2f6fdb"),
        stroke("M15 9l12 0", "f3d04e", 2.6),
        dot(20, 1.5, 3.6, "f3d04e"),
        dot(56, 8, 2.4, RED),
        dot(47, 3, 2.2, "3ecf8e"),
        dot(62, 18, 2.2, "f3d04e"),
    ],
    "shy": cookie() + EYES + [dot(14.5, 40, 4.8, "ec8d79", 3.2), dot(49.5, 40, 4.8, "ec8d79", 3.2), stroke("M27 44q5 5 10 0")],
    "bitten": cookie(shape=BIG_BITE) + [dot(17, 34, 3.4, ry=4.4), dot(32, 36, 3.4, ry=4.4), dot(26, 49, 4.4, ry=5), dot(50, 10, 2.4, DOUGH), dot(58, 20, 1.8, DOUGH)],
    "milk": cookie()
    + [
        ARCS,
        stroke("M17 42q8 8 17 2"),
        stroke("M40 38h20l-2.6 23h-14.8z", "8fa3bb", 3.4),
        fill("M40 38h20l-2.6 23h-14.8z", "dce8f5"),
        fill("M40.8 44h18.4l-1.9 17h-14.6z", WHITE),
    ],
    "stars": cookie() + [star(21, 30, 11.5, "9a5f14"), star(43, 30, 11.5, "9a5f14"), star(21, 30, 8.6), star(43, 30, 8.6)] + [fill("M21 42h22q-1 12 -11 12q-10 0 -11 -12z"), fill("M26 50q6 -4 12 0q-3 4 -6 4q-3 0 -6 -4z", RED)],
    "dizzy": cookie() + [spiral(21, 30, 8), spiral(43, 30, 8), stroke("M21 48q3 -5 6 0q3 5 6 0q3 -5 6 0q2 3 4 1")],
    "eyeroll": cookie() + eye(21.5, 29, 7, 1.5, -3.8) + eye(42.5, 29, 7, 1.5, -3.8) + [stroke("M24 48q8 -4 16 -1")],
    "googly": cookie() + eye(20, 29, 9.5, -3.5, 4, 3.8) + eye(44, 31, 6, 2.2, -2, 2.6) + [stroke("M22 46q9 9 20 1")],
    "puppy": cookie()
    + [dot(x, 32, 7.4, ry=8.4) for x in (21, 43)]
    + [dot(x, 28.5, 2.9, WHITE) for x in (18.6, 40.6)]
    + [dot(x, 36, 1.6, WHITE) for x in (24, 46)]
    + [stroke("M12 22q4 -1 7 -4.5M39 20q3 2.5 7 2", width=2.8), stroke("M27 50q5 -5 10 0")],
    "suspicious": cookie()
    + eye(21.5, 32, 6.6, 3, 1.5, 2.8)
    + eye(42.5, 32, 6.6, 3, 1.5, 2.8)
    + [fill("M12 22h40v9.5h-40z", DOUGH), stroke("M14 31.5h15M35 31.5h15"), stroke("M25 48h13")],
    "dead": cookie() + [stroke("M17 26l9 9M26 26l-9 9M38 26l9 9M47 26l-9 9"), stroke("M22 45h20"), fill("M32 45h8v5q0 5 -4 5q-4 0 -4 -5z", RED)],
    "clown": cookie() + [dot(21, 28, 3.4, ry=4.4), dot(43, 28, 3.4, ry=4.4), dot(32, 37, 7.6, "a93a35"), dot(32, 37, 6.2, RED), dot(29.8, 34.6, 1.8, "ffc9c4"), stroke("M18 44q14 14 28 0")],
    "pig": cookie() + [dot(20, 28, 3.4, ry=4.4), dot(44, 28, 3.4, ry=4.4), dot(32, 39, 11.4, "b9606e", 8.6), dot(32, 39, 9.8, "f2a3ad", 7), dot(28.4, 39, 1.9, "7d3340", 3), dot(35.6, 39, 1.9, "7d3340", 3), stroke("M26 52q6 4 12 0")],
    "liar": cookie()
    + [dot(20, 27, 3.4, ry=4.4), dot(38, 27, 3.4, ry=4.4), stroke("M29 38.5L59 37", EDGE, 10), stroke("M29 38.5L59 37", NOSE, 6.4), stroke("M19 49q8 6 17 1")],
    "snotty": cookie()
    + [dot(20, 29, 3.4, ry=4.4), dot(44, 29, 3.4, ry=4.4)]
    + [stroke("M22 53q10 -6 20 0"), stroke("M28.5 42v5M35.5 42v11", "5f8f2e", 6), stroke("M28.5 42v5M35.5 42v11", "a6d65a", 3.6)]
    + [fill("M32 29q3 0 4 6q5 1 5 5q0 4 -5 3q-4 2 -8 0q-5 1 -5 -3q0 -4 5 -5q1 -6 4 -6z", EDGE), fill("M32 31q2 0 2.6 5.5q4.6 .5 4.6 3.5q0 2.4 -3.6 1.4q-3.6 1.8 -7.2 0q-3.6 1 -3.6 -1.4q0 -3 4.6 -3.5q.6 -5.5 2.6 -5.5z", NOSE)],
    "disguise": cookie()
    + eye(20.5, 32, 6.8, 1, 1)
    + eye(43.5, 32, 6.8, -1, 1)
    + [
        stroke("M12 21q7 -5 14 -1M36 21q6 -2.5 11 1", width=4),
        stroke("M28 31q4 -3 8 0"),
        fill("M32 45q-5 -2 -10 2q-4 3 -8 1q3 7 10 7q6 0 8 -4q2 4 8 4q7 0 10 -7q-4 2 -8 -1q-5 -4 -10 -2z"),
        fill("M32 29q4 0 5 8q5 2 4 6q-2 5 -9 5q-7 0 -9 -5q-1 -4 4 -6q1 -8 5 -8z", EDGE),
        fill("M32 31q2.6 0 3.4 7.4q4.4 1.4 3.6 4.4q-1.6 3.4 -7 3.4q-5.4 0 -7 -3.4q-.8 -3 3.6 -4.4q.8 -7.4 3.4 -7.4z", NOSE),
    ],
    # Ab hier nur Augen.
    "look": balls() + pupils((-6, 3)),
    "stare": balls() + pupils((0, 0), r=3),
    "crosseyed": balls() + pupils((7, 4), (-7, 4)),
    "glare": balls("ffe9e0") + pupils((3, 5), (-3, 5), 5.5) + lid(LEFT, 15, 33) + lid(RIGHT, 15, 33),
    "tired": balls() + pupils((0, 9), r=6) + lid(LEFT, 34, 32) + lid(RIGHT, 34, 32) + [stroke("M8 58q9 6 18 0M38 58q9 6 18 0", "8f86a8", 2.6)],
    "teary": balls()
    + [dot(x, 33, 11, "4a86c9", 14) for x in (LEFT, RIGHT)]
    + [dot(x, 33, 8, ry=11) for x in (LEFT, RIGHT)]
    + [dot(x - 3, 27, 3.8, WHITE) for x in (LEFT, RIGHT)]
    + [dot(x + 3.5, 39, 2, WHITE) for x in (LEFT, RIGHT)]
    + [fill("M4.5 42q12.5 7 25 0q-3 9.5 -12.5 9.5q-9.5 0 -12.5 -9.5zM34.5 42q12.5 7 25 0q-3 9.5 -12.5 9.5q-9.5 0 -12.5 -9.5z", BLUE), drop(8, 56), drop(56, 56)],
    "bloodshot": balls("fff1ee")
    + [stroke("M5 26l5 2l2 -3M6 40l5 -2l1 4M29 24l-5 3l-1 -4M29 40l-5 -3M35 26l5 2l2 -4M36 41l5 -3M59 24l-5 3l-1 -3M58 40l-5 -2l-1 4M17 15l1 5l-3 3M47 15l-1 5l3 3M16 50l2 -5M47 50l-1 -5", RED, 1.7)]
    + pupils((0, 0), r=5),
    "cateyes": balls("c9e265") + [dot(x, 32, 3.6, ry=16) for x in (LEFT, RIGHT)] + [dot(x - 5, 23, 2.6, WHITE) for x in (LEFT, RIGHT)],
}


def ttf():
    """Farbschrift nach COLR Version 0: jede Lage ein Umriss und eine Farbe."""
    size, bottom, em = 1.36, -0.31, 1000
    scale = size * em / 64
    colors = sorted({color for face in FACES.values() for color, _ in face})
    glyphs, base, layers = [[], *([] for _ in FACES)], [], []
    for number, face in enumerate(FACES.values(), 1):
        base.append((number, len(layers), len(face)))
        for color, shapes in face:
            layers.append((len(glyphs), colors.index(color)))
            glyph = []
            for p in shapes:
                # Alle gleich herum, damit sich überlappende Teile ergänzen.
                p = [(round(x * scale + 40), round((64 - y) * scale + bottom * em)) for x, y in p]
                p = [a for a, b in zip(p, p[1:] + p[:1]) if a != b]
                if len(p) > 2:
                    glyph.append(p[::-1] if area(p) > 0 else p)
            glyphs.append(glyph)
        # Ohne Farbe wenigstens der Umriss.
        glyphs[number] = glyphs[layers[base[-1][1]][0]]

    glyf, loca = b"", [0]
    for glyph in glyphs:
        if glyph:
            xs, ys = [x for p in glyph for x, _ in p], [y for p in glyph for _, y in p]
            data = struct.pack(">5h", len(glyph), min(xs), min(ys), max(xs), max(ys))
            end = -1
            for p in glyph:
                end += len(p)
                data += struct.pack(">H", end)
            flags, dx, dy, lx, ly = b"", b"", b"", 0, 0
            for x, y in zip(xs, ys):
                flag, out = 1, []
                for delta, short, same in ((x - lx, 2, 16), (y - ly, 4, 32)):
                    if delta == 0:
                        flag |= same
                        out.append(b"")
                    elif abs(delta) < 256:
                        flag |= short | (same if delta > 0 else 0)
                        out.append(bytes([abs(delta)]))
                    else:
                        out.append(struct.pack(">h", delta))
                flags, dx, dy, lx, ly = flags + bytes([flag]), dx + out[0], dy + out[1], x, y
            data += struct.pack(">H", 0) + flags + dx + dy
            glyf += data + b"\0" * (-len(data) % 4)
        loca.append(len(glyf))

    n, advance = len(glyphs), round(size * em) + 80
    most = max(sum(map(len, g)) for g in glyphs), max(map(len, glyphs))
    names = {1: "Crumble Smilies", 2: "Regular", 4: "Crumble Smilies", 6: "CrumbleSmilies"}
    texts, records = b"", b""
    for key, text in names.items():
        text = text.encode("utf-16-be")
        records += struct.pack(">6H", 3, 1, 0x409, key, len(text), len(texts))
        texts += text
    first = 0xF0000
    cmap = struct.pack(">2H", 0, 1) + struct.pack(">2HI", 3, 10, 12)
    cmap += struct.pack(">2H3I", 12, 0, 28, 0, 1) + struct.pack(">3I", first, first + len(FACES) - 1, 1)
    up, down = 1079, 251
    head = struct.pack(">4I2H2q4h2H3h", 0x10000, 0x10000, 0, 0x5F0F3CF5, 3, em, 0, 0, -400, -400, 1600, 1200, 0, 8, 2, 1, 0)
    os2 = struct.pack(">H h 2H 12h 10s 4I 4s 3H 3h 2H 2I 2h 3H", 4, advance, 400, 5, *[0] * 12, bytes(10), 0, 0, 0, 0, b"CMFC", 0x40 | 0x80, 0xFFFF, 0xFFFF, up, -down, 0, up, down, 0, 0, 500, 700, 0, 32, 1)
    # Ohne Eintyp-Feld wäre die Tabelle zu kurz.
    colr = struct.pack(">2H2IH", 0, len(base), 14, 14 + 6 * len(base), len(layers))
    colr += b"".join(struct.pack(">3H", *b) for b in base) + b"".join(struct.pack(">2H", *l) for l in layers)
    cpal = struct.pack(">4HIH", 0, len(colors), 1, len(colors), 14, 0)
    for color in colors:
        r, g, b = bytes.fromhex(color)
        cpal += bytes([b, g, r, 255])
    tables = {
        b"COLR": colr,
        b"CPAL": cpal,
        b"OS/2": os2,
        b"cmap": cmap,
        b"glyf": glyf,
        b"head": head,
        b"hhea": struct.pack(">I3hH11hH", 0x10000, up, -down, 0, advance, *[0] * 11, n),
        # Der linke Rand muss stimmen, sonst rückt jede Lage für sich nach links.
        b"hmtx": b"".join(struct.pack(">Hh", advance, min((x for p in g for x, _ in p), default=0)) for g in glyphs),
        b"loca": struct.pack(f">{n + 1}I", *loca),
        b"maxp": struct.pack(">I14H", 0x10000, n, *most, 0, 0, 2, *[0] * 8),
        b"name": struct.pack(">3H", 0, len(names), 6 + len(records)) + records + texts,
        b"post": struct.pack(">I5Ih", 0x30000, *[0] * 5, 0)[:4] + bytes(28),
    }
    k = int(math.log2(len(tables)))
    out, body = struct.pack(">I4H", 0x10000, len(tables), 16 << k, k, 16 * len(tables) - (16 << k)), b""
    start = 12 + 16 * len(tables)
    for tag, data in sorted(tables.items()):
        padded = data + b"\0" * (-len(data) % 4)
        total = sum(struct.unpack(f">{len(padded) // 4}I", padded)) & 0xFFFFFFFF
        out += tag + struct.pack(">3I", total, start + len(body), len(data))
        body += padded
    return out + body


def png(size=48, fine=4):
    """Alle nebeneinander, mit durchsichtigem Grund."""
    big, w = size * fine, size * len(FACES)
    rows = [bytearray(w * 4) for _ in range(size)]
    # Ein Rand, weil Hut und Schlaf-Zeichen überstehen.
    scale = big / 67
    for number, face in enumerate(FACES.values()):
        pixels = [[None] * big for _ in range(big)]
        for color, shapes in face:
            rgb = tuple(bytes.fromhex(color))
            for p in shapes:
                p = [((x + 1.5) * scale, (y + 2.5) * scale) for x, y in p]
                for row in range(max(0, int(min(y for _, y in p))), min(big, int(max(y for _, y in p)) + 1)):
                    at, cuts = row + 0.5, []
                    for (ax, ay), (bx, by) in zip(p, p[1:] + p[:1]):
                        if (ay <= at) != (by <= at):
                            cuts.append(ax + (at - ay) * (bx - ax) / (by - ay))
                    cuts.sort()
                    for a, b in zip(cuts[::2], cuts[1::2]):
                        for x in range(max(0, math.ceil(a - 0.5)), min(big, math.ceil(b - 0.5))):
                            pixels[row][x] = rgb
        for y in range(size):
            for x in range(size):
                block = [pixels[y * fine + j][x * fine + i] for j in range(fine) for i in range(fine)]
                seen = [c for c in block if c]
                if seen:
                    mean = [sum(c[k] for c in seen) // len(seen) for k in range(3)]
                    at = (number * size + x) * 4
                    rows[y][at : at + 4] = bytes(mean + [255 * len(seen) // len(block)])

    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))

    raw = b"".join(b"\0" + bytes(r) for r in rows)
    head = struct.pack(">2I5B", w, size, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")


open("smilies.ttf", "wb").write(ttf())
open("smilies.png", "wb").write(png())
