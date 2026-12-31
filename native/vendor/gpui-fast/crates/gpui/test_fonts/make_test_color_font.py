#!/usr/bin/env python3
"""Generate the color test fonts.

GpuiTestColor.ttf has one COLRv0 color glyph ("A"). Tests use it to verify
that color-glyph capability is detected from font tables (COLR/CPAL), not
from a font's PostScript name.

GpuiTestColorV1.ttf has one COLRv1 color glyph ("A") that also has a plain
outline. Tests use it for color glyphs that a rasterizer without COLRv1
support has to draw from their outline.

Run from this directory: `python3 make_test_color_font.py`.
"""

from fontTools.colorLib.builder import buildCOLR, buildCPAL
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

UPEM = 1000
SQUARE = [(200, 0), (800, 0), (800, 600), (200, 600)]
# COLRv1 paint table formats.
PAINT_SOLID = 2
PAINT_GLYPH = 10


def glyph(contours=()):
    pen = TTGlyphPen(None)
    for contour in contours:
        pen.moveTo(contour[0])
        for point in contour[1:]:
            pen.lineTo(point)
        pen.closePath()
    return pen.glyph()


def build(family, base_contours, colr):
    builder = FontBuilder(UPEM, isTTF=True)
    builder.setupGlyphOrder([".notdef", "A", "layer0", "space"])
    builder.setupCharacterMap({0x41: "A", 0x6D: "space"})
    builder.setupGlyf(
        {
            ".notdef": glyph(),
            "A": glyph(base_contours),
            "layer0": glyph([SQUARE]),
            "space": glyph(),
        }
    )
    builder.setupHorizontalMetrics(
        {
            ".notdef": (500, 0),
            "A": (600, 0),
            "layer0": (600, 0),
            "space": (600, 0),
        }
    )
    builder.setupHorizontalHeader(ascent=800, descent=-200)
    builder.setupNameTable(
        {
            "familyName": family,
            "styleName": "Regular",
            "uniqueFontIdentifier": f"{family}-Regular",
            "fullName": family,
            "psName": f"{family}-Regular",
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

    builder.font["CPAL"] = buildCPAL([[(1.0, 0.0, 0.0, 1.0)]])
    builder.font["COLR"] = colr
    builder.save(f"{family}.ttf")


def main():
    build("GpuiTestColor", (), buildCOLR({"A": [("layer0", 0)]}, version=0))
    build(
        "GpuiTestColorV1",
        [SQUARE],
        buildCOLR(
            {
                "A": {
                    "Format": PAINT_GLYPH,
                    "Paint": {
                        "Format": PAINT_SOLID,
                        "PaletteIndex": 0,
                        "Alpha": 1.0,
                    },
                    "Glyph": "layer0",
                }
            },
            version=1,
        ),
    )


if __name__ == "__main__":
    main()
