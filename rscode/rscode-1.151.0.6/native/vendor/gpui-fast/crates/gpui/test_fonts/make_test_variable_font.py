#!/usr/bin/env python3
"""Generate GpuiTestVariable.ttf: a variable font with Regular and Bold
named instances, and GpuiTestWeightAxis.ttf: a variable font with a weight
axis and no named instances.

Each glyph is a stem that is 100 units wide at weight 400 and 250 units wide
at weight 700. Tests use this to verify that asking for bold draws the Bold
instance instead of the default one.

Besides `wght`, the font has a `MONO` axis whose only value is named "Mono".
DirectWrite puts that name in the weight-stretch-style family name
("GpuiTestVariable Mono"), so tests also cover selecting the font by its
typographic family name ("GpuiTestVariable").

GpuiTestWeightAxis's weight axis runs from 100 to 900, with stems 40 units
wide at 100, 100 at 400 and 250 at 900. Tests use it to verify that a variable
font is drawn at the requested weight, also when it is a fallback font.

Run from this directory: `python3 make_test_variable_font.py`.
"""

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib.tables.TupleVariation import TupleVariation

UPEM = 1000
OUT = "GpuiTestVariable.ttf"
FAMILY = "GpuiTestVariable"
AXIS_OUT = "GpuiTestWeightAxis.ttf"
AXIS_FAMILY = "GpuiTestWeightAxis"
THIN_STEM = 40
ADVANCE = 600
STEM_LEFT = 100
REGULAR_STEM = 100
BOLD_STEM = 250
# GPUI skips primary fonts without an "m", which it measures layout with.
CHARS = "bdhilmnot"


def stem():
    pen = TTGlyphPen(None)
    right = STEM_LEFT + REGULAR_STEM
    pen.moveTo((STEM_LEFT, 0))
    pen.lineTo((STEM_LEFT, 700))
    pen.lineTo((right, 700))
    pen.lineTo((right, 0))
    pen.closePath()
    return pen.glyph()


def static_builder(family):
    glyph_order = [".notdef", "space", *CHARS]
    builder = FontBuilder(UPEM, isTTF=True)
    builder.setupGlyphOrder(glyph_order)
    builder.setupCharacterMap({ord(" "): "space", **{ord(c): c for c in CHARS}})
    builder.setupGlyf(
        {
            ".notdef": TTGlyphPen(None).glyph(),
            "space": TTGlyphPen(None).glyph(),
            **{c: stem() for c in CHARS},
        }
    )
    builder.setupHorizontalMetrics({name: (ADVANCE, 0) for name in glyph_order})
    builder.setupHorizontalHeader(ascent=800, descent=-200)
    builder.setupNameTable(
        {
            "familyName": family,
            "styleName": "Regular",
            "uniqueFontIdentifier": f"{family}-Regular",
            "fullName": f"{family} Regular",
            "psName": f"{family}-Regular",
            "version": "Version 1.0",
        }
    )
    builder.setupOS2(
        sTypoAscender=800,
        sTypoDescender=-200,
        usWinAscent=800,
        usWinDescent=200,
        usWeightClass=400,
    )
    builder.setupPost()
    return builder


def stem_deltas(stem_delta):
    # The right edge (the last two points) moves out by the stem difference.
    # The four phantom points that follow the outline don't move.
    return [(0, 0), (0, 0)] + [(stem_delta, 0)] * 2 + [(0, 0)] * 4


def build_variable():
    builder = static_builder(FAMILY)
    builder.setupFvar(
        axes=[
            ("wght", 400, 400, 700, "Weight"),
            ("MONO", 1, 1, 1, "Monospace"),
        ],
        instances=[
            {"location": {"wght": 400, "MONO": 1}, "stylename": "Regular"},
            {"location": {"wght": 700, "MONO": 1}, "stylename": "Bold"},
        ],
    )
    builder.setupGvar(
        {
            c: [TupleVariation({"wght": (0, 1, 1)}, stem_deltas(BOLD_STEM - REGULAR_STEM))]
            for c in CHARS
        }
    )
    builder.setupStat(
        [
            {
                "tag": "wght",
                "name": "Weight",
                "values": [
                    {"value": 400, "name": "Regular", "flags": 0x2},
                    {"value": 700, "name": "Bold"},
                ],
            },
            {
                "tag": "MONO",
                "name": "Monospace",
                "values": [{"value": 1, "name": "Mono"}],
            },
        ]
    )
    builder.save(OUT)


def build_weight_axis():
    builder = static_builder(AXIS_FAMILY)
    builder.setupFvar(axes=[("wght", 100, 400, 900, "Weight")], instances=[])
    builder.setupGvar(
        {
            c: [
                TupleVariation({"wght": (-1, -1, 0)}, stem_deltas(THIN_STEM - REGULAR_STEM)),
                TupleVariation({"wght": (0, 1, 1)}, stem_deltas(BOLD_STEM - REGULAR_STEM)),
            ]
            for c in CHARS
        }
    )
    builder.save(AXIS_OUT)


def main():
    build_variable()
    build_weight_axis()


if __name__ == "__main__":
    main()
