#!/usr/bin/env python3
"""Generate GpuiTestFallback-Regular.ttf and GpuiTestFallback-Bold.ttf: one
family whose faces cover different characters.

Both faces have glyphs for "m" and "y". Only Bold has a glyph for "x". Tests
use this to verify that a fallback family is used for characters that only
some of its faces cover. "y" has a different glyph ID in each face, so tests
can tell which face drew it.

Run from this directory: `python3 make_test_fallback_fonts.py`.
"""

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

UPEM = 1000
FAMILY = "GpuiTestFallback"
ADVANCE = 600


def box():
    pen = TTGlyphPen(None)
    pen.moveTo((100, 0))
    pen.lineTo((100, 700))
    pen.lineTo((500, 700))
    pen.lineTo((500, 0))
    pen.closePath()
    return pen.glyph()


def build(style, weight, chars):
    glyph_order = [".notdef", "space", *chars]
    builder = FontBuilder(UPEM, isTTF=True)
    builder.setupGlyphOrder(glyph_order)
    builder.setupCharacterMap({ord(" "): "space", **{ord(c): c for c in chars}})
    builder.setupGlyf(
        {
            ".notdef": TTGlyphPen(None).glyph(),
            "space": TTGlyphPen(None).glyph(),
            **{c: box() for c in chars},
        }
    )
    builder.setupHorizontalMetrics({name: (ADVANCE, 0) for name in glyph_order})
    builder.setupHorizontalHeader(ascent=800, descent=-200)
    builder.setupNameTable(
        {
            "familyName": FAMILY,
            "styleName": style,
            "uniqueFontIdentifier": f"{FAMILY}-{style}",
            "fullName": f"{FAMILY} {style}",
            "psName": f"{FAMILY}-{style}",
            "version": "Version 1.0",
        }
    )
    bold = weight >= 700
    builder.setupOS2(
        sTypoAscender=800,
        sTypoDescender=-200,
        usWinAscent=800,
        usWinDescent=200,
        usWeightClass=weight,
        fsSelection=0x20 if bold else 0x40,
    )
    builder.setupHead(unitsPerEm=UPEM, macStyle=0x1 if bold else 0)
    builder.setupPost()
    builder.save(f"{FAMILY}-{style}.ttf")


def main():
    build("Regular", 400, "my")
    build("Bold", 700, "mxy")


if __name__ == "__main__":
    main()
