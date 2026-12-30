#!/usr/bin/env python3
"""Generate GpuiTestFormat13.ttf: a font whose only `cmap` subtable is format 13.

Format 13 maps ranges of characters to one glyph each, as last-resort fonts do.
This font maps printable ASCII and the Private Use Area to a box. Tests use it
to verify that text systems load such a font and fall back to it.

Run from this directory: `python3 make_test_format_13_font.py`. Needs fontTools.
"""

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib.tables._c_m_a_p import CmapSubtable

UPEM = 1000
FAMILY = "GpuiTestFormat13"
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
    builder = FontBuilder(UPEM, isTTF=True)
    builder.setupGlyphOrder([".notdef", "box"])
    builder.setupCharacterMap({})
    builder.setupGlyf({".notdef": TTGlyphPen(None).glyph(), "box": box()})
    builder.setupHorizontalMetrics({".notdef": (ADVANCE, 0), "box": (ADVANCE, 100)})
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

    subtable = CmapSubtable.newSubtable(13)
    subtable.platformID = 3
    subtable.platEncID = 10
    subtable.language = 0
    subtable.cmap = {
        code_point: "box"
        for start, end in [(0x20, 0x7E), (0xE000, 0xF8FF)]
        for code_point in range(start, end + 1)
    }
    builder.font["cmap"].tables = [subtable]

    builder.save(f"{FAMILY}.ttf")


if __name__ == "__main__":
    main()
