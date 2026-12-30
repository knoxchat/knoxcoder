#!/usr/bin/env python3
"""Generate GpuiTestWithoutM.ttf: a font with a glyph for "x" but none for "m".

Script and emoji fonts often have no Latin glyphs. Tests use this font to verify
that such a font still works as a fallback font. Its 1024 units per em tell its
glyphs apart from those of the other test fonts, which have 1000.

Run from this directory: `python3 make_test_without_m_font.py`. Needs fontTools.
"""

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

UPEM = 1024
FAMILY = "GpuiTestWithoutM"
ADVANCE = 600


def box():
    pen = TTGlyphPen(None)
    pen.moveTo((100, 0))
    pen.lineTo((100, 700))
    pen.lineTo((500, 700))
    pen.lineTo((500, 0))
    pen.closePath()
    return pen.glyph()


def main():
    glyph_order = [".notdef", "space", "x"]
    builder = FontBuilder(UPEM, isTTF=True)
    builder.setupGlyphOrder(glyph_order)
    builder.setupCharacterMap({ord(" "): "space", ord("x"): "x"})
    builder.setupGlyf(
        {".notdef": TTGlyphPen(None).glyph(), "space": TTGlyphPen(None).glyph(), "x": box()}
    )
    builder.setupHorizontalMetrics({name: (ADVANCE, 0) for name in glyph_order})
    builder.setupHorizontalHeader(ascent=800, descent=-200)
    builder.setupNameTable(
        {
            "familyName": FAMILY,
            "styleName": "Regular",
            "uniqueFontIdentifier": f"{FAMILY}-Regular",
            "fullName": f"{FAMILY} Regular",
            "psName": f"{FAMILY}-Regular",
            "version": "Version 1.0",
        }
    )
    builder.setupOS2(
        sTypoAscender=800,
        sTypoDescender=-200,
        usWinAscent=800,
        usWinDescent=200,
    )
    builder.setupPost()
    builder.save(f"{FAMILY}.ttf")


if __name__ == "__main__":
    main()
