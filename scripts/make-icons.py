#!/usr/bin/env python3
"""Writes the app icons into res/: the 128x128 color icon and the 16x16 symbolic one.

The color icon follows the grid of the other cosmic-ext app icons (rounded tile, glow, orbit
ring with a moon, white, pale blue and navy glyph colors) with its own tile color.

    scripts/make-icons.py [output folder]
"""
import math
import pathlib
import sys

APP_ID = "io.github.prestonbrown.cosmic-ext-deepspace"
WHITE, PALE, INK = "#f4f7fd", "#c3cee6", "#16213f"
TOP, BOTTOM, ACCENT = "#7a4cd6", "#2e1466", "#ffab8f"
MOON_LEFT = (26.5, 99.2)


def icon(top, bottom, accent, moon, glyph):
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="128" height="128" viewBox="0 0 128 128">
  <defs>
    <linearGradient id="tile" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="{top}"/><stop offset="1" stop-color="{bottom}"/></linearGradient>
    <radialGradient id="glow" cx="64" cy="56" r="56" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="{accent}" stop-opacity=".3"/><stop offset="1" stop-color="{accent}" stop-opacity="0"/></radialGradient>
    <clipPath id="clip"><rect x="6" y="6" width="116" height="116" rx="28"/></clipPath>
  </defs>
  <rect x="6" y="6" width="116" height="116" rx="28" fill="url(#tile)"/>
  <g clip-path="url(#clip)">
    <rect x="6" y="6" width="116" height="116" fill="url(#glow)"/>
    <ellipse cx="64" cy="64" rx="66" ry="25" transform="rotate(-24 64 64)" fill="none" stroke="{WHITE}" stroke-opacity=".3" stroke-width="2.5"/>
  </g>
  <circle cx="{moon[0]}" cy="{moon[1]}" r="5.5" fill="{accent}"/>
{glyph.strip(chr(10))}
</svg>
"""


def fmt(v):
    return f"{v:.2f}".rstrip("0").rstrip(".")


def point(cx, cy, r, deg):
    """The point at radius r and angle deg, clockwise from 12 o'clock."""
    a = math.radians(deg)
    return cx + r * math.sin(a), cy - r * math.cos(a)


def sector(cx, cy, r0, r1, a0, a1, trim=0.0):
    """Path data for the ring sector between radii r0..r1 and angles a0..a1 (degrees, clockwise).

    trim cuts each straight edge back by that distance, square to the edge, so neighbors
    trimmed alike leave an even gap of 2 * trim between them.
    """
    t0 = math.degrees(math.asin(trim / r0)) if trim else 0.0
    t1 = math.degrees(math.asin(trim / r1)) if trim else 0.0
    large = 1 if a1 - a0 - 2 * t1 > 180 else 0
    x0, y0 = point(cx, cy, r1, a0 + t1)
    x1, y1 = point(cx, cy, r1, a1 - t1)
    x2, y2 = point(cx, cy, r0, a1 - t0)
    x3, y3 = point(cx, cy, r0, a0 + t0)
    return (
        f"M{fmt(x0)} {fmt(y0)}A{fmt(r1)} {fmt(r1)} 0 {large} 1 {fmt(x1)} {fmt(y1)}"
        f"L{fmt(x2)} {fmt(y2)}A{fmt(r0)} {fmt(r0)} 0 {large} 0 {fmt(x3)} {fmt(y3)}Z"
    )


# One sunburst, shared by both icons: (ring, start, end, shade), angles clockwise from 12.
# Ring 0 is the inner ring, ring 1 the outer one; the outer ring only covers part of the
# inner ring, as a real folder tree does. The accent wedge spans both rings and reaches past them: the one big thing on the disk.
SEGMENTS = (
    (0, 110, 250, "white"),
    (0, 250, 390, "pale"),
    (1, 110, 205, "pale"),
    (1, 250, 335, "white"),
)
ACCENT_WEDGE = (30, 110)


def glyph(a):
    """A sunburst chart: a center disc, an inner ring and a partial outer ring, one wedge in the accent."""
    cx, cy = 64, 64
    radii = ((12, 24), (24, 36))
    shade = {"white": WHITE, "pale": PALE}
    parts = [
        f'<path d="{sector(cx, cy, *radii[ring], s, e)}" fill="{shade[c]}"/>' for ring, s, e, c in SEGMENTS
    ]
    wedge = sector(cx, cy, 12, 42, *ACCENT_WEDGE)
    return f"""
  <g transform="translate(-2 2)" stroke="{INK}" stroke-width="4" stroke-linejoin="round">
    {(chr(10) + '    ').join(parts)}
    <path d="{wedge}" fill="{a}"/>
    <circle cx="{cx}" cy="{cy}" r="12" fill="{WHITE}"/>
    <circle cx="{cx}" cy="{cy}" r="4.5" fill="{INK}" stroke="none"/>
  </g>
"""


def symbolic():
    """The same sunburst as a 16x16 silhouette: two ring bands and the long wedge.

    At 16 px the ring segments would blur together, so each ring is one band, and the outer
    one stops short as a partial ring does.
    """
    cx = cy = 8
    half_gap = 0.5
    wedge_start, wedge_end = ACCENT_WEDGE
    inner = sector(cx, cy, 3.25, 4.75, wedge_end, wedge_start + 360, half_gap)
    outer = sector(cx, cy, 5.75, 7, wedge_end, 250, half_gap)
    wedge = sector(cx, cy, 3.25, 7.9, wedge_start, wedge_end, half_gap)
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16">
  <circle cx="{cx}" cy="{cy}" r="1.25"/>
  <path d="{inner}"/>
  <path d="{outer}"/>
  <path d="{wedge}"/>
</svg>
"""


out = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else pathlib.Path(__file__).parent.parent / "res")
out.mkdir(parents=True, exist_ok=True)
(out / f"{APP_ID}.svg").write_text(icon(TOP, BOTTOM, ACCENT, MOON_LEFT, glyph(ACCENT)))
(out / f"{APP_ID}-symbolic.svg").write_text(symbolic())
