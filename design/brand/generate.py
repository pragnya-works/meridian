"""Builds every Meridian logo file from one geometric definition.

The mark is Seam: a disc split along a meridian, its accent half raised ahead of
the other. Curves are computed, corners use Apple's continuous-corner curve, and
the wordmark is Geist SemiBold shaped with HarfBuzz and outlined. Each file
ships flat, closed fill paths with no masks or strokes.

    python3 -m venv .venv && .venv/bin/pip install skia-pathops fonttools uharfbuzz
    .venv/bin/python design/brand/generate.py

Then rasterize the PNGs from the new SVGs: `crates/meridian-ui/assets/app-icon.png`
at 1024 px with a transparent background, and the web touch icon and social card
with `npm run build && npm run og` in `web/`. The desktop app paints the mark
itself in `widgets::paint_logomark` and the site inlines it in
`web/src/components/brand.tsx`; both use the proportions below.
"""

from math import cos, pi, sin, tan
from pathlib import Path as FsPath

import uharfbuzz as hb
from fontTools.pens.basePen import BasePen
from fontTools.ttLib import TTFont
from pathops import Path

ROOT = FsPath(__file__).resolve().parent
REPO = ROOT.parents[1]
FONT = REPO / "crates/meridian-ui/assets/fonts/Geist-SemiBold.ttf"

# Colors come from crates/meridian-ui/src/theme.rs and web/styles.css.
INK = "#18191c"  # web --ink, theme SURFACE family
PAPER = "#ededef"  # theme TEXT_STRONG / PRIMARY
ACCENT_DARK = "#8d93f5"  # theme ACCENT, for dark surfaces
ACCENT_LIGHT = "#5b60e6"  # web --accent, for light surfaces
TILE_TOP, TILE_BOTTOM = "#2a2b30", "#131416"


def num(v):
    s = f"{v:.2f}".rstrip("0").rstrip(".")
    return "0" if s in ("-0", "") else s


# ---------- Path construction ----------


def ellipse_arc(a0, a1, A, B, C):
    """Cubics for P(a) = C + cos(a)·A + sin(a)·B. Exact up to Bezier circle error."""
    n = max(1, int(abs(a1 - a0) / (pi / 2) - 1e-9) + 1)
    step = (a1 - a0) / n
    k = 4 / 3 * tan(step / 4)

    def at(a):
        return (C[0] + cos(a) * A[0] + sin(a) * B[0], C[1] + cos(a) * A[1] + sin(a) * B[1])

    def tangent(a):
        return (-sin(a) * A[0] + cos(a) * B[0], -sin(a) * A[1] + cos(a) * B[1])

    segs = []
    for i in range(n):
        s, e = a0 + i * step, a0 + (i + 1) * step
        p0, p3, t0, t3 = at(s), at(e), tangent(s), tangent(e)
        segs.append(((p0[0] + k * t0[0], p0[1] + k * t0[1]), (p3[0] - k * t3[0], p3[1] - k * t3[1]), p3))
    return at(a0), segs


def build(start, segs, close=True):
    p = Path()
    p.moveTo(*start)
    for c1, c2, e in segs:
        p.cubicTo(*c1, *c2, *e)
    if close:
        p.close()
    return p


def circle(cx, cy, r):
    return build(*ellipse_arc(0, 2 * pi, (r, 0), (0, r), (cx, cy)))


def half_disc(cx, cy, r, side):
    a0, a1 = (pi / 2, 3 * pi / 2) if side < 0 else (-pi / 2, pi / 2)
    return build(*ellipse_arc(a0, a1, (r, 0), (0, r), (cx, cy)))


def transformed(p, scale, dx, dy):
    q = Path()
    q.addPath(p)
    return q.transform(scale, 0, 0, scale, dx, dy)


def to_d(p):
    out = []
    for verb, pts in p.segments:
        if verb == "moveTo":
            out.append(f"M{num(pts[0][0])} {num(pts[0][1])}")
        elif verb == "lineTo":
            out.append(f"L{num(pts[0][0])} {num(pts[0][1])}")
        elif verb == "curveTo":
            out.append("C" + " ".join(f"{num(x)} {num(y)}" for x, y in pts))
        elif verb == "qCurveTo":
            *offs, end = pts
            for i, c in enumerate(offs):
                e = end if i == len(offs) - 1 else ((c[0] + offs[i + 1][0]) / 2, (c[1] + offs[i + 1][1]) / 2)
                out.append(f"Q{num(c[0])} {num(c[1])} {num(e[0])} {num(e[1])}")
        elif verb == "closePath":
            out.append("Z")
    return "".join(out)


def squircle(x, y, w, h, r):
    """Apple's continuous-corner rounded rectangle."""
    a, b, c, d, e, g, q, s = (1.52866483, 1.08849323, 0.86840689, 0.63149399,
                              0.07491139, 0.37282392, 0.16905899, 0.02582913)
    X, Y = x + w, y + h
    p = Path()
    p.moveTo(x + a * r, y)
    p.lineTo(X - a * r, y)
    p.cubicTo(X - b * r, y, X - c * r, y + s * r, X - d * r, y + e * r)
    p.cubicTo(X - g * r, y + q * r, X - q * r, y + g * r, X - e * r, y + d * r)
    p.cubicTo(X - s * r, y + c * r, X, y + b * r, X, y + a * r)
    p.lineTo(X, Y - a * r)
    p.cubicTo(X, Y - b * r, X - s * r, Y - c * r, X - e * r, Y - d * r)
    p.cubicTo(X - q * r, Y - g * r, X - g * r, Y - q * r, X - d * r, Y - e * r)
    p.cubicTo(X - c * r, Y - s * r, X - b * r, Y, X - a * r, Y)
    p.lineTo(x + a * r, Y)
    p.cubicTo(x + b * r, Y, x + c * r, Y - s * r, x + d * r, Y - e * r)
    p.cubicTo(x + g * r, Y - q * r, x + q * r, Y - g * r, x + e * r, Y - d * r)
    p.cubicTo(x + s * r, Y - c * r, x, Y - b * r, x, Y - a * r)
    p.lineTo(x, y + a * r)
    p.cubicTo(x, y + b * r, x + s * r, y + c * r, x + e * r, y + d * r)
    p.cubicTo(x + q * r, y + g * r, x + g * r, y + q * r, x + d * r, y + e * r)
    p.cubicTo(x + c * r, y + s * r, x + b * r, y, x + a * r, y)
    p.close()
    return p


# ---------- Mark ----------
# Offset and gap are fractions of the half-disc radius. At 32 px and below the
# mark is redrawn with a wider seam and a larger step so both survive the grid.
LARGE = (0.22, 0.095)
SMALL = (0.26, 0.17)


def seam(small=False):
    """A 100 x 100 mark: two half-discs split along a meridian, the accent half raised."""
    offset, gap = SMALL if small else LARGE
    r = 100 / (2 + offset)
    o, g = r * offset, r * gap
    return {
        "primary": half_disc(50 - g / 2, 50 + o / 2, r, -1),
        "accent": half_disc(50 + g / 2, 50 - o / 2, r, 1),
    }


# ---------- Wordmark ----------


class _Pen(BasePen):
    def __init__(self, glyphset, path, scale, dx, dy):
        super().__init__(glyphset)
        self.p, self.s, self.dx, self.dy = path, scale, dx, dy

    def _t(self, pt):
        return (self.dx + pt[0] * self.s, self.dy - pt[1] * self.s)

    def _moveTo(self, pt):
        self.p.moveTo(*self._t(pt))

    def _lineTo(self, pt):
        self.p.lineTo(*self._t(pt))

    def _curveToOne(self, a, b, c):
        self.p.cubicTo(*self._t(a), *self._t(b), *self._t(c))

    def _qCurveToOne(self, a, b):
        self.p.quadTo(*self._t(a), *self._t(b))

    def _closePath(self):
        self.p.close()


def wordmark(text="Meridian", size=100.0, tracking=-0.018):
    """Outlined, kerned wordmark. Returns (path, advance, cap height), baseline at y=0."""
    font = TTFont(FONT)
    blob = hb.Blob.from_file_path(str(FONT))
    hbfont = hb.Font(hb.Face(blob))
    buf = hb.Buffer()
    buf.add_str(text)
    buf.guess_segment_properties()
    hb.shape(hbfont, buf, {"kern": True, "liga": True})
    upem = font["head"].unitsPerEm
    scale = size / upem
    glyphs = font.getGlyphSet()
    order = font.getGlyphOrder()
    path = Path()
    x = 0.0
    for info, pos in zip(buf.glyph_infos, buf.glyph_positions):
        g = Path()
        glyphs[order[info.codepoint]].draw(_Pen(glyphs, g, scale, x + pos.x_offset * scale, 0))
        path.addPath(g)
        x += pos.x_advance * scale + tracking * size
    x -= tracking * size
    path.simplify()
    return path, x, font["OS/2"].sCapHeight * scale


# ---------- Files ----------


def svg(view, body, w=None, h=None, title=None):
    vx, vy, vw, vh = view
    size = f' width="{num(w)}" height="{num(h)}"' if w else ""
    t = f"<title>{title}</title>" if title else ""
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{num(vx)} {num(vy)} {num(vw)} {num(vh)}"'
            f'{size} role="img">{t}\n{body}\n</svg>\n')


def mark_body(parts, primary, accent, scale=1.0, dx=0.0, dy=0.0):
    out = []
    for key, color in (("primary", primary), ("accent", accent)):
        p = transformed(parts[key], scale, dx, dy) if (scale, dx, dy) != (1.0, 0.0, 0.0) else parts[key]
        out.append(f'  <path fill="{color}" d="{to_d(p)}"/>')
    return "\n".join(out)


def app_icon(parts):
    """macOS icon on Apple's grid: 824 px continuous-corner tile on a 1024 canvas."""
    tile = to_d(squircle(100, 100, 824, 824, 185.4))
    glyph = 472  # 57% of the tile, the weight of Apple's first-party glyph icons
    off = 512 - glyph / 2
    body = f"""  <defs>
    <linearGradient id="tile" x1="0" y1="100" x2="0" y2="924" gradientUnits="userSpaceOnUse">
      <stop stop-color="{TILE_TOP}"/>
      <stop offset="1" stop-color="{TILE_BOTTOM}"/>
    </linearGradient>
    <linearGradient id="rim" x1="0" y1="100" x2="0" y2="924" gradientUnits="userSpaceOnUse">
      <stop stop-color="#fff" stop-opacity=".14"/>
      <stop offset=".22" stop-color="#fff" stop-opacity="0"/>
      <stop offset="1" stop-color="#fff" stop-opacity=".03"/>
    </linearGradient>
    <filter id="shadow" x="0" y="0" width="1024" height="1024" filterUnits="userSpaceOnUse">
      <feDropShadow dy="12" stdDeviation="14" flood-color="#000" flood-opacity=".3"/>
    </filter>
    <clipPath id="clip"><path d="{tile}"/></clipPath>
  </defs>
  <path filter="url(#shadow)" fill="url(#tile)" d="{tile}"/>
  <path clip-path="url(#clip)" fill="none" stroke="url(#rim)" stroke-width="4" d="{tile}"/>
{mark_body(parts, PAPER, ACCENT_DARK, glyph / 100, off, off)}"""
    return svg((0, 0, 1024, 1024), body, 1024, 1024, "Meridian")


def touch_icon(parts):
    """Full-bleed square for iOS and link unfurlers, which round the corners themselves."""
    glyph = 1024 * 472 / 824
    off = 512 - glyph / 2
    body = f"""  <defs>
    <linearGradient id="tile" x2="0" y2="1">
      <stop stop-color="{TILE_TOP}"/>
      <stop offset="1" stop-color="{TILE_BOTTOM}"/>
    </linearGradient>
  </defs>
  <rect width="1024" height="1024" fill="url(#tile)"/>
{mark_body(parts, PAPER, ACCENT_DARK, glyph / 100, off, off)}"""
    return svg((0, 0, 1024, 1024), body, 1024, 1024, "Meridian")


def favicon_mark():
    """The small mark hinted to a 32 px grid: flat edges and extremes on whole pixels."""
    r = 13.25  # 30 px tall with the small mark's 0.26 step
    return {"primary": half_disc(15, 31 - r, r, -1), "accent": half_disc(17, 1 + r, r, 1)}


def favicon():
    """The small mark, inked for the browser's light or dark tab strip."""
    mark = favicon_mark()
    body = f"""  <style>
    .p {{ fill: {INK}; }} .a {{ fill: {ACCENT_LIGHT}; }}
    @media (prefers-color-scheme: dark) {{ .p {{ fill: {PAPER}; }} .a {{ fill: {ACCENT_DARK}; }} }}
  </style>
  <path class="p" d="{to_d(mark["primary"])}"/>
  <path class="a" d="{to_d(mark["accent"])}"/>"""
    return svg((0, 0, 32, 32), body, 32, 32, "Meridian")


def lockup(parts, primary, accent):
    """Mark and wordmark. The mark is 1.42 cap heights tall, centered on the caps."""
    word, advance, cap = wordmark(size=100)
    mark = cap * 1.42
    gap = mark * 0.36
    top = -cap / 2 - mark / 2
    width = mark + gap + advance
    body = (mark_body(parts, primary, accent, mark / 100, 0, top)
            + f'\n  <path fill="{primary}" d="{to_d(transformed(word, 1.0, mark + gap, 0))}"/>')
    return svg((0, top, width, mark), body, width, mark, "Meridian")


def main():
    large, small = seam(), seam(small=True)
    box = (0, 0, 100, 100)
    files = {
        REPO / "crates/meridian-ui/assets/app-icon.svg": app_icon(large),
        REPO / "web/assets/meridian-mark.svg": favicon(),
        REPO / "web/assets/meridian-touch-icon.svg": touch_icon(large),
        ROOT / "mark-on-light.svg": svg(box, mark_body(large, INK, ACCENT_LIGHT), 100, 100, "Meridian"),
        ROOT / "mark-on-dark.svg": svg(box, mark_body(large, PAPER, ACCENT_DARK), 100, 100, "Meridian"),
        ROOT / "mark-mono.svg": svg(box, mark_body(large, "currentColor", "currentColor"), 100, 100, "Meridian"),
        ROOT / "mark-small-on-light.svg": svg(box, mark_body(small, INK, ACCENT_LIGHT), 100, 100, "Meridian"),
        ROOT / "mark-small-on-dark.svg": svg(box, mark_body(small, PAPER, ACCENT_DARK), 100, 100, "Meridian"),
        ROOT / "lockup-on-light.svg": lockup(large, INK, ACCENT_LIGHT),
        ROOT / "lockup-on-dark.svg": lockup(large, PAPER, ACCENT_DARK),
    }
    for path, text in files.items():
        path.write_text(text)
        print(path.relative_to(REPO))


if __name__ == "__main__":
    main()
