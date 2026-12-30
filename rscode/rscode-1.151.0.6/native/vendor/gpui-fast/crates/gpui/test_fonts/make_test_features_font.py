#!/usr/bin/env python3
"""Generate GpuiTestFeatures.ttf: one letter per OpenType feature.

Each feature below has a lookup that changes only its own letter: a
substitution feature replaces the letter with a glyph that no character maps
to, and a positioning feature widens the letter's advance. Tests shape each
letter with the feature left alone and with it turned off or on, to see which
features a text system applies by default and which it applies on request.

Every lookup is registered for the default script and Latin, so a shaper that
applies a feature for Latin text applies it to these letters.

Run from this directory: `python3 make_test_features_font.py`.
"""

from fontTools.feaLib.builder import addOpenTypeFeaturesFromString
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

UPEM = 1000
ADVANCE = 600
SUBSTITUTED_ADVANCE = 900
EXTRA_ADVANCE = 300
OUT = "GpuiTestFeatures.ttf"

# Features HarfBuzz applies to Latin text by default, by the table they belong to.
DEFAULT_SUBSTITUTIONS = ["ccmp", "locl", "rlig", "rvrn", "calt", "clig", "liga", "rclt"]
DEFAULT_POSITIONINGS = ["kern", "mark", "mkmk", "curs", "dist", "abvm", "blwm"]
# Features applied only on request.
DISCRETIONARY_SUBSTITUTIONS = ["dlig", "smcp", "ss01", "salt", "swsh", "onum", "zero"]

LETTERS = "abcdefghijklmnopqrstuvwxyz"


def box():
    pen = TTGlyphPen(None)
    pen.moveTo((100, 0))
    pen.lineTo((500, 0))
    pen.lineTo((500, 700))
    pen.lineTo((100, 700))
    pen.closePath()
    return pen.glyph()


def empty():
    return TTGlyphPen(None).glyph()


def main():
    substitutions = DEFAULT_SUBSTITUTIONS + DISCRETIONARY_SUBSTITUTIONS
    features = substitutions + DEFAULT_POSITIONINGS
    assert len(features) <= len(LETTERS)
    letters = dict(zip(features, LETTERS))

    glyph_order = [".notdef", "space"]
    glyph_order += [letters[feature] for feature in features]
    glyph_order += [f"{letters[feature]}.{feature}" for feature in substitutions]

    builder = FontBuilder(UPEM, isTTF=True)
    builder.setupGlyphOrder(glyph_order)
    cmap = {0x20: "space"}
    cmap.update({ord(letters[feature]): letters[feature] for feature in features})
    builder.setupCharacterMap(cmap)
    builder.setupGlyf(
        {name: empty() if name in (".notdef", "space") else box() for name in glyph_order}
    )
    metrics = {name: (ADVANCE, 0) for name in glyph_order}
    metrics.update(
        {f"{letters[feature]}.{feature}": (SUBSTITUTED_ADVANCE, 0) for feature in substitutions}
    )
    builder.setupHorizontalMetrics(metrics)
    builder.setupHorizontalHeader(ascent=800, descent=-200)
    builder.setupNameTable(
        {
            "familyName": "GpuiTestFeatures",
            "styleName": "Regular",
            "uniqueFontIdentifier": "GpuiTestFeatures-Regular",
            "fullName": "GpuiTestFeatures",
            "psName": "GpuiTestFeatures-Regular",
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

    fea = ["languagesystem DFLT dflt;", "languagesystem latn dflt;"]
    for feature in substitutions:
        letter = letters[feature]
        fea.append(f"feature {feature} {{ sub {letter} by {letter}.{feature}; }} {feature};")
    for feature in DEFAULT_POSITIONINGS:
        letter = letters[feature]
        fea.append(
            f"feature {feature} {{ pos {letter} <0 0 {EXTRA_ADVANCE} 0>; }} {feature};"
        )
    addOpenTypeFeaturesFromString(builder.font, "\n".join(fea))
    builder.save(OUT)

    for feature in features:
        print(f"{feature}: {letters[feature]}")


if __name__ == "__main__":
    main()
