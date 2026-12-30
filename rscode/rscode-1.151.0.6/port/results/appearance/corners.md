# Rounded corners against VS Code 1.147.0

Fixture `port/fixtures/ui-pair/corners/workbench.json` (dark, `FILE=src/main.ts`), 2x. Each corner is a 24x24 device px
crop that starts 2 px outside the box's outer edges. Port and reference crops are aligned on each app's own corner, so a
layout offset of the whole box does not count. AE: pixels whose RGB differs in any channel. Max: the largest channel
difference. Reference noise: the same crop in two reference runs (different runs and lanes, the hover, caret and list
states differ between runs).

Before: the binary before these fixes (runs b1, b2; sliders run b3). After: `port-corners` with the workbench fixes
(run a2, gui-vm1). Vendored GPUI: `port-corners` at c06e08aa0c0, GPUI from `native/vendor/wu` (run a14). Now:
`port-corners` with `port-integrate` merged (run a39): Skia Graphite corner coverage, theme alpha as the workbench writes
it, frosted glass at 80% as a mirrored backdrop blur halved as Skia does above sigma 4 with its fill in one clip, outer
shadows cut out of their element only where it covers the pixel fully, panel titles on the card's 8px radius, the title
bar and quick input list on their 22px lines, settings rows on Chromium's heights, measured text ceiled to a
LayoutUnit. The merge moved the scm button: its crops follow the port's box. Sum over all 72 corners: AE 9088 after, 8923 vendored, 5212 now; max
1839, 1872 and 1608.

Causes:
- **G**: GPUI paints a rounded box differently from Chromium. The `corner_lab` test measures this
  (`port/tools/ui/corner-lab`, `port/fixtures/corners/lab.json`, `cargo test -p app corner_lab`, fails past 4 levels; the backdrop blur past 9 on the arc or 1 inside).
  The vendored GPUI now follows Chromium's rules (`port/notes.md`, Rounded corners): the background shrinks behind an
  opaque border, painted values round .5 device px up, elliptical inner edges use Skia's implicit function,
  translucent and uneven borders take 4x MSAA inner coverage on Skia's conic chords, translucent fills quantize to
  8-bit premultiplied, the outer edge follows Graphite's AnalyticRRect. Left, in the lab: inner focus corners and
  half pt offsets (4), one-sided borders (2), box shadows (2), the backdrop blur (9, Skia blurs a downscaled copy). In the fixture these show as a few pixels
  moving by 1 to 5 levels; the 8x crops (z3.sh) look the same.
- **C**: the crop differs for a reason other than the corner (color, state, text, caret, layout).

| corner | before AE / max | after AE / max | vendored GPUI AE / max | now AE / max | reference noise AE / max | cause |
|---|---|---|---|---|---|---|
| sidebar-tl | 86 / 2 | 86 / 2 | 86 / 3 | 9 / 2 | 0 / 0 | G |
| sidebar-tr | 6 / 1 | 6 / 1 | 16 / 3 | 19 / 4 | 0 / 0 | G |
| sidebar-bl | 2 / 1 | 2 / 1 | 2 / 1 | 2 / 1 | 0 / 0 | G |
| sidebar-br | 37 / 4 | 37 / 4 | 39 / 7 | 39 / 4 | 0 / 0 | G |
| editor-tl | 66 / 19 | 56 / 6 | 56 / 6 | 56 / 6 | 0 / 0 | fixed: tab strip and first tab clipped to the part content's 8px corners; rest G |
| editor-tr | 68 / 19 | 39 / 5 | 39 / 3 | 39 / 3 | 0 / 0 | fixed: tab strip and first tab clipped to the part content's 8px corners; rest G |
| editor-bl | 41 / 5 | 41 / 5 | 41 / 3 | 41 / 3 | 0 / 0 | G |
| editor-br | 53 / 7 | 53 / 7 | 53 / 7 | 53 / 7 | 0 / 0 | G |
| tab-tr | 13 / 6 | 13 / 6 | 24 / 6 | 25 / 6 | 0 / 0 | G |
| tab-shoulder | 48 / 12 | 48 / 12 | 48 / 12 | 48 / 12 | 0 / 0 | G |
| cc-tl | 91 / 25 | 91 / 25 | 78 / 25 | 86 / 54 | 0 / 0 | fixed: the title bar's 22px line (titlebarpart.css `.mac`); rest C: the title text in the crop; edges G |
| cc-tr | 82 / 6 | 82 / 6 | 69 / 9 | 77 / 1 | 0 / 0 | fixed: the title bar's 22px line (titlebarpart.css `.mac`); edges G |
| cc-bl | 89 / 16 | 89 / 16 | 76 / 16 | 86 / 52 | 0 / 0 | fixed: the title bar's 22px line (titlebarpart.css `.mac`); rest C: the title text in the crop; edges G |
| cc-br | 82 / 6 | 82 / 6 | 69 / 9 | 77 / 1 | 0 / 0 | fixed: the title bar's 22px line (titlebarpart.css `.mac`); edges G |
| actitem-tl | 418 / 40 | 418 / 40 | 418 / 40 | 46 / 40 | 0 / 0 | fixed: theme alpha rounds to two decimals (#FFFFFF22 paints at 0.13); rest C: the icon in the crop |
| actitem-br | 444 / 22 | 444 / 22 | 445 / 22 | 37 / 22 | 0 / 0 | fixed: theme alpha rounds to two decimals (#FFFFFF22 paints at 0.13); rest C: the icon in the crop |
| row-tl | 4 / 1 | 4 / 1 | 4 / 1 | 0 / 0 | 2 / 1 | G |
| row-br | 4 / 1 | 4 / 1 | 4 / 1 | 0 / 0 | 2 / 1 | G |
| panel-tl | 389 / 19 | 389 / 19 | 389 / 19 | 21 / 5 | 0 / 0 | fixed: the title takes the card's 8px top radius, the active tab starts on the top stroke; rest G |
| panel-tr | 57 / 19 | 57 / 19 | 57 / 19 | 11 / 1 | 0 / 0 | fixed: the title takes the card's 8px top radius; rest G |
| panel-bl | 27 / 4 | 27 / 4 | 27 / 4 | 27 / 4 | 1 / 1 | G |
| panel-br | 67 / 23 | 67 / 23 | 67 / 23 | 27 / 4 | 1 / 1 | G |
| editor-br-panel | 53 / 7 | 53 / 7 | 53 / 7 | 53 / 7 | 0 / 0 | G |
| aux-tl | 56 / 19 | 56 / 19 | 56 / 19 | 7 / 1 | 0 / 0 | fixed: the title takes the card's 8px top radius; rest G |
| aux-tr | 57 / 19 | 57 / 19 | 57 / 19 | 8 / 1 | 0 / 0 | fixed: the title takes the card's 8px top radius; rest G |
| aux-bl | 39 / 4 | 39 / 4 | 39 / 4 | 39 / 4 | 2 / 1 | G |
| aux-br | 39 / 4 | 39 / 4 | 39 / 4 | 39 / 4 | 2 / 1 | G |
| hover-tl | 481 / 10 | 481 / 10 | 479 / 13 | 454 / 16 | 115 / 35 | fixed: frosted glass at 80% (was 92%), backdrop blurred as Skia does (mirror mode, halved until sigma is at most 4) with the fill in its clip; the contents take their rounded width + 2 (contentHoverWidget.ts `handleContentsChanged`), anchored on the rounded pixel offset (viewLine.ts `_readPixelOffset`); rest G: lab `backdrop blur` max 9 on the arc, 1 inside |
| hover-bl | 349 / 16 | 376 / 15 | 461 / 17 | 441 / 21 | 145 / 33 | fixed: frosted glass at 80% (was 92%), backdrop blurred as Skia does (mirror mode, halved until sigma is at most 4) with the fill in its clip; the contents take their rounded width + 2 (contentHoverWidget.ts `handleContentsChanged`), anchored on the rounded pixel offset (viewLine.ts `_readPixelOffset`); rest G: lab `backdrop blur` max 9 on the arc, 1 inside |
| hover-tr | 481 / 9 | 481 / 9 | 480 / 13 | 454 / 16 | 160 / 38 | fixed: frosted glass at 80% (was 92%), backdrop blurred as Skia does (mirror mode, halved until sigma is at most 4) with the fill in its clip; the contents take their rounded width + 2 (contentHoverWidget.ts `handleContentsChanged`), anchored on the rounded pixel offset (viewLine.ts `_readPixelOffset`); rest G: lab `backdrop blur` max 9 on the arc, 1 inside |
| hover-br | 439 / 10 | 437 / 10 | 439 / 14 | 417 / 17 | 183 / 33 | fixed: frosted glass at 80% (was 92%), backdrop blurred as Skia does (mirror mode, halved until sigma is at most 4) with the fill in its clip; the contents take their rounded width + 2 (contentHoverWidget.ts `handleContentsChanged`), anchored on the rounded pixel offset (viewLine.ts `_readPixelOffset`); rest G: lab `backdrop blur` max 9 on the arc, 1 inside |
| tooltip-tl | 489 / 38 | 489 / 38 | 487 / 38 | 262 / 23 | 0 / 0 | fixed: frosted glass at 80% (was 92%), backdrop blurred as Skia does (mirror mode, halved until sigma is at most 4) with the fill in its clip; rest G: lab `backdrop blur` max 9 on the arc, 1 inside; the pointer is a solid square in the hover background |
| tooltip-bl | 500 / 38 | 500 / 38 | 496 / 38 | 178 / 16 | 0 / 0 | fixed: frosted glass at 80% (was 92%), backdrop blurred as Skia does (mirror mode, halved until sigma is at most 4) with the fill in its clip; rest G: lab `backdrop blur` max 9 on the arc, 1 inside; the pointer is a solid square in the hover background |
| find-br | 23 / 10 | 23 / 10 | 16 / 10 | 16 / 10 | 0 / 0 | G |
| findinput-tr | 43 / 10 | 43 / 10 | 43 / 10 | 41 / 10 | 10 / 3 | G |
| findinput-br | 20 / 5 | 20 / 4 | 20 / 7 | 18 / 8 | 10 / 3 | G |
| suggest-tl | 194 / 66 | 163 / 25 | 157 / 26 | 153 / 26 | 298 / 5 | fixed: first row takes the list's 8px clip; rest G |
| suggest-tr | 131 / 66 | 100 / 16 | 94 / 17 | 90 / 20 | 354 / 5 | fixed: first row takes the list's 8px clip; rest G |
| suggest-bl | 131 / 23 | 130 / 23 | 120 / 23 | 110 / 23 | 56 / 2 | G |
| suggest-br | 63 / 9 | 63 / 9 | 52 / 9 | 42 / 1 | 0 / 0 | G |
| suggestrow-tl | 170 / 66 | 139 / 26 | 133 / 27 | 129 / 27 | 360 / 5 | fixed: first row takes the list's 8px clip; rest G |
| suggestrow-tr | 79 / 66 | 48 / 32 | 42 / 32 | 40 / 108 | 438 / 5 | fixed: first row takes the list's 8px clip; rest G |
| palette-tl | 362 / 179 | 343 / 7 | 343 / 7 | 45 / 8 | 8 / 3 | fixed: input box 4px (was 6); rest G |
| palette-tr | 362 / 179 | 343 / 7 | 343 / 7 | 45 / 8 | 8 / 3 | fixed: input box 4px (was 6); rest G |
| palette-bl | 377 / 7 | 377 / 7 | 377 / 6 | 27 / 6 | 0 / 0 | G |
| palette-br | 316 / 5 | 316 / 5 | 125 / 4 | 128 / 5 | 0 / 0 | G |
| paletteinput-tl | 164 / 179 | 129 / 34 | 129 / 34 | 25 / 34 | 8 / 3 | fixed: input box 4px (was 6); rest G |
| paletteinput-br | 69 / 178 | 34 / 4 | 75 / 9 | 18 / 9 | 3 / 3 | fixed: input box 4px (was 6); rest G |
| paletterow-tl | 121 / 50 | 121 / 50 | 121 / 50 | 24 / 50 | 450 / 1 | fixed: rows on the list's 22px line (quickInput.css); rest C: the row text in the crop; edges G |
| paletterow-br | 131 / 47 | 131 / 47 | 131 / 47 | 71 / 48 | 449 / 1 | fixed: rows on the list's 22px line (quickInput.css); rest C: the row text in the crop; edges G |
| menu-tl | 59 / 8 | 59 / 8 | 57 / 8 | 55 / 8 | 228 / 38 | C: the menu item in the crop; edges G (shadow kept on a partly covered edge pixel) |
| menu-tr | 59 / 8 | 59 / 8 | 57 / 8 | 55 / 8 | 228 / 38 | fixed: measured text ceiled to a LayoutUnit, the menu has the reference width; edges G |
| notif-tl | 46 / 7 | 35 / 7 | 39 / 7 | 39 / 7 | 0 / 0 | fixed: header and last row take the 7px inner clip; rest G |
| notif-tr | 46 / 7 | 35 / 7 | 39 / 7 | 39 / 7 | 0 / 0 | fixed: header and last row take the 7px inner clip; rest G |
| notif-bl | 46 / 7 | 35 / 7 | 39 / 7 | 39 / 7 | 0 / 0 | fixed: header and last row take the 7px inner clip; rest G |
| notif-br | 46 / 7 | 35 / 7 | 39 / 7 | 39 / 7 | 0 / 0 | fixed: header and last row take the 7px inner clip; rest G |
| searchinput-tl | 23 / 33 | 23 / 33 | 23 / 33 | 21 / 33 | 6 / 3 | C: text, caret or half-point layout offset inside the crop |
| searchinput-br | 20 / 5 | 20 / 4 | 20 / 9 | 18 / 9 | 6 / 3 | C: text, caret or half-point layout offset inside the crop |
| badge-tl | 159 / 151 | 159 / 151 | 159 / 151 | 68 / 55 | 140 / 151 | fixed: modern UI count badge (10px text, 4px 6px padding, 19px circle), measured text ceiled to a LayoutUnit (1/64 px) as Chromium does, so its box matches; rest C: the digits 1 device px lower |
| badge-br | 166 / 151 | 166 / 151 | 166 / 151 | 77 / 55 | 194 / 151 | fixed: modern UI count badge (10px text, 4px 6px padding, 19px circle), measured text ceiled to a LayoutUnit (1/64 px) as Chromium does, so its box matches; rest C: the digits 1 device px lower |
| button-tl | 17 / 15 | 20 / 15 | 16 / 15 | 14 / 15 | 126 / 192 | C: text, caret or half-point layout offset inside the crop |
| button-br | 17 / 9 | 20 / 8 | 16 / 6 | 14 / 6 | 130 / 192 | C: text, caret or half-point layout offset inside the crop |
| modal-tl | 174 / 86 | 120 / 86 | 118 / 86 | 117 / 86 | 145 / 85 | fixed: border editor.border (was editorWidget.border); rest G |
| modal-tr | 225 / 29 | 168 / 9 | 170 / 9 | 170 / 9 | 83 / 23 | fixed: border editor.border (was editorWidget.border); rest G |
| settingsinput-tl | 70 / 155 | 44 / 155 | 70 / 155 | 35 / 26 | 107 / 181 | fixed: search text 13px (suggestEnabledInput), the caret solid as `editor.cursorBlinking: solid` and one editor line tall; rest C: the text |
| settingsinput-br | 44 / 155 | 44 / 155 | 44 / 155 | 42 / 155 | 89 / 181 | C: text, caret or half-point layout offset inside the crop |
| numberinput-tl | 95 / 155 | 95 / 155 | 95 / 155 | 49 / 46 | 164 / 173 | fixed: text 6px in (inputBox.css `padding: 4px 6px`); rest C: the text 1 device px apart |
| checkbox-tl | 150 / 29 | 150 / 29 | 152 / 29 | 104 / 5 | 479 / 26 | fixed: the checkbox sits in `.setting-item-description` with its margin-top -1px; rest C: the check glyph |
| dropdown-tl | 61 / 53 | 61 / 53 | 61 / 53 | 4 / 27 | 442 / 71 | fixed: settings rows advance by their rounded heights (listView.ts `offsetHeight`); rest C: the text |
| editor-slider-bl | 33 / 69 | 22 / 69 | 19 / 69 | 13 / 69 | 11 / 1 | fixed: sliders 4px (were square); rest is minimap content |
| editor-slider-br | 20 / 36 | 7 / 1 | 6 / 1 | 0 / 0 | 0 / 0 | fixed: sliders 4px (were square); rest is minimap content |
| minimap-slider-bl | 51 / 18 | 45 / 1 | 4 / 1 | 0 / 0 | 115 / 109 | fixed: sliders 4px (were square); rest is minimap content |

Not measured: toasts (the formatter message is a native dialog in both apps), peek (square in 1.147), dialogs (native),
the horizontal editor scrollbar (judged not a gap in an earlier session, reason not recorded). The settings list's scrollbar shows its
slider on hover since 277de49704a.
