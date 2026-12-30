//! viewCursors.ts `_updateBlinking` for the focused code editor, with viewCursors.css's blink animations.

use std::time::{Duration, Instant};

use gpui::{App, Context, EntityId, Task, Window};

use super::super::Workbench;
use crate::editor::{OpenEditor, Selection};
use crate::workbench::editor_options::CURSOR_BLINKING;

/// viewCursors.ts `BLINK_INTERVAL`.
const BLINK_INTERVAL: Duration = Duration::from_millis(500);
/// viewCursors.css: `animation: ... 0.5s ease-in-out 0s 20 alternate`.
const ANIMATION_ITERATIONS: u32 = 20;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Style {
    Blink,
    Smooth,
    Phase,
    Expand,
}

#[derive(Default)]
pub(in crate::workbench) struct CursorBlink {
    /// The focused editor, its cursors, the style and the layout the blinking started for: a change starts it again,
    /// shown.
    key: Option<(u32, Vec<Selection>, Style, Layout)>,
    started: Option<Instant>,
    pub(in crate::workbench) hidden: bool,
    /// Whether a focused editor drew since the last toggle; the interval stops once none does.
    drawn: bool,
    /// The view the cursors drew in last: a toggle redraws it alone (a cached part view or the Workbench).
    view: Option<EntityId>,
    interval: Option<Task<()>>,
}

/// How the cursors draw in a frame: viewCursors.css's `opacity` and `.cursor-expand`'s `scaleY` (about the center).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(in crate::workbench) struct CursorLook {
    pub opacity: f32,
    pub scale_y: f32,
}

#[cfg(test)]
impl CursorBlink {
    /// Whether the flat blink's interval runs.
    pub(in crate::workbench) fn blinking(&self) -> bool {
        self.interval.is_some()
    }
}

const SOLID: CursorLook = CursorLook { opacity: 1., scale_y: 1. };

/// The computed editor options whose change is also `onConfigurationChanged`: `layoutInfo` (the viewport and the
/// content left, which follows the line number digits), `fontInfo` (char width and line height, with the editor zoom)
/// and `pixelRatio`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(in crate::workbench) struct Layout {
    pub width: f32,
    pub height: f32,
    pub content_left: f32,
    pub char_width: f32,
    pub line_height: f32,
    pub pixel_ratio: f32,
}

/// The names of editorOptions.ts's (1.147.0) options read from the `editor` settings: a change to one is the view's
/// `onConfigurationChanged`, which restarts the blinking (viewCursors.ts).
pub(in crate::workbench) const EDITOR_OPTION_NAMES: [&str; 171] = [
    "acceptSuggestionOnCommitCharacter", "acceptSuggestionOnEnter", "accessibilityPageSize", "accessibilitySupport",
    "allowOverflow", "allowVariableFonts", "allowVariableFontsInAccessibilityMode", "allowVariableLineHeights",
    "ariaLabel", "ariaRequired", "autoClosingBrackets", "autoClosingComments", "autoClosingDelete",
    "autoClosingOvertype", "autoClosingQuotes", "autoIndent", "autoIndentOnPaste", "autoIndentOnPasteWithinString",
    "automaticLayout", "autoSurround", "bracketPairColorization", "codeLens", "codeLensFontFamily", "codeLensFontSize",
    "colorDecorators", "colorDecoratorsActivatedOn", "colorDecoratorsLimit", "columnSelection", "comments",
    "contextmenu", "copyWithSyntaxHighlighting", "cursorBlinking", "cursorHeight", "cursorSmoothCaretAnimation",
    "cursorStyle", "cursorSurroundingLines", "cursorSurroundingLinesStyle", "cursorWidth", "defaultColorDecorators",
    "definitionLinkOpensInPeek", "disableLayerHinting", "disableMonospaceOptimizations", "domReadOnly",
    "doubleClickSelectsBlock", "dragAndDrop", "dropIntoEditor", "editContext", "emptySelectionClipboard",
    "experimentalGpuAcceleration", "experimentalWhitespaceRendering", "extraEditorClassName", "fastScrollSensitivity",
    "find", "fixedOverflowWidgets", "folding", "foldingHighlight", "foldingImportsByDefault", "foldingMaximumRegions",
    "foldingStrategy", "fontFamily", "fontLigatures", "fontSize", "fontVariations", "fontWeight", "formatOnPaste",
    "formatOnType", "fullwidthCharacterWidth", "glyphMargin", "gotoLocation", "guides", "hideCursorInOverviewRuler",
    "hover", "inDiffEditor", "inertialScroll", "inlayHints", "inlineCompletionsAccessibilityVerbose", "inlineSuggest",
    "letterSpacing", "lightbulb", "lineDecorationsWidth", "lineHeight", "lineNumbers", "lineNumbersMinChars",
    "linkedEditing", "links", "markdownImages", "matchBrackets", "minimap", "mouseMiddleClickAction", "mouseStyle",
    "mouseWheelScrollSensitivity", "mouseWheelZoom", "multiCursorLimit", "multiCursorMergeOverlapping",
    "multiCursorModifier", "multiCursorPaste", "occurrencesHighlight", "occurrencesHighlightDelay",
    "occurrencesHighlightFromAllProviders", "overtypeCursorStyle", "overtypeOnPaste", "overviewRulerBorder",
    "overviewRulerLanes", "padding", "parameterHints", "pasteAs", "peekWidgetDefaultFocus", "placeholder",
    "quickSuggestions", "quickSuggestionsDelay", "readOnly", "readOnlyMessage", "renameOnType",
    "renderControlCharacters", "renderFinalNewline", "renderLineHighlight", "renderLineHighlightOnlyWhenFocus",
    "renderRichScreenReaderContent", "renderValidationDecorations", "renderWhitespace", "revealHorizontalRightPadding",
    "roundedSelection", "rulers", "screenReaderAnnounceInlineSuggestion", "scrollbar", "scrollBeyondLastColumn",
    "scrollBeyondLastLine", "scrollOnMiddleClick", "scrollPredominantAxis", "selectedTextMatchMode",
    "selectionClipboard", "selectionHighlight", "selectionHighlightMaxLength", "selectionHighlightMultiline",
    "selectOnLineNumbers", "showDeprecated", "showFoldingControls", "showUnused", "smartSelect", "smoothScrolling",
    "snippetSuggestions", "stickyScroll", "stickyTabStops", "stopRenderingLineAfter", "suggest", "suggestFontSize",
    "suggestLineHeight", "suggestOnTriggerCharacters", "suggestSelection", "tabCompletion", "tabFocusMode", "tabIndex",
    "trimWhitespaceOnDelete", "unfoldOnClickAfterEndOfLine", "unicodeHighlight", "unusualLineTerminators",
    "useShadowDOM", "useTabStops", "wordBreak", "wordSegmenterLocales", "wordSeparators", "wordWrap",
    "wordWrapBreakAfterCharacters", "wordWrapBreakBeforeCharacters", "wordWrapColumn", "wordWrapIndicator",
    "wordWrapOverride1", "wordWrapOverride2", "wrapOnEscapedLineFeeds", "wrappingIndent", "wrappingStrategy",
];

impl Workbench {
    /// The focused `editor`'s cursors in this frame, `None` while hidden. `editor.cursorBlinking` "blink" toggles them
    /// every 500ms (`_cursorFlatBlinkInterval`); "smooth", "phase" and "expand" run their CSS animation 500ms after the
    /// cursors last changed (`_startCursorBlinkAnimation`); "solid" and a read-only editor keep them.
    pub(in crate::workbench) fn focused_cursor_look(&self, editor: &OpenEditor, layout: Layout, window: &mut Window, cx: &mut Context<Self>) -> Option<CursorLook> {
        let mut blink = self.cursor_blink.borrow_mut();
        let style = match self.editor_option(editor, &CURSOR_BLINKING) {
            "blink" => Some(Style::Blink),
            "smooth" => Some(Style::Smooth),
            "phase" => Some(Style::Phase),
            "expand" => Some(Style::Expand),
            _ => None,
        };
        // A screenshot draws the cursor as ref-screenshot's `editor.cursorBlinking: solid` does.
        // viewCursors.ts `_getCursorBlinking`: a read-only editor's cursor is solid.
        let readonly = self.active_editor_readonly().is_some();
        let Some(style) = style.filter(|_| !self.input_carets_hidden && !readonly) else {
            *blink = CursorBlink::default();
            return Some(SOLID);
        };
        blink.drawn = true;
        blink.view = Some(window.current_view());
        let key = (editor.model_id, editor.selections.clone(), style, layout);
        if blink.key.as_ref() != Some(&key) {
            blink.key = Some(key);
            blink.started = Some(Instant::now());
            blink.hidden = false;
            blink.interval = (style == Style::Blink).then(|| self.start_flat_blink(cx));
        }
        if style == Style::Blink {
            return (!blink.hidden).then_some(SOLID);
        }
        let elapsed = blink.started.expect("set with the key").elapsed();
        if elapsed < BLINK_INTERVAL + BLINK_INTERVAL * ANIMATION_ITERATIONS {
            window.request_animation_frame();
        }
        Some(animated_look(style, elapsed))
    }

    /// viewCursors.ts `onFocusChanged` for a window (de)activation, which blurs or focuses the textarea upstream: the
    /// interval stops, and the view the cursors drew in draws again, without them while the window is inactive and
    /// with them shown once it is active again. The editor part is a cached view, which the window's refresh reuses.
    pub(in crate::workbench) fn cursor_blink_window_activation_changed(&mut self, cx: &mut Context<Self>) {
        let view = {
            let mut blink = self.cursor_blink.borrow_mut();
            let view = blink.view;
            *blink = CursorBlink { view, ..CursorBlink::default() };
            view
        };
        match view {
            Some(view) => App::notify(cx, view),
            None => self.notify_editor_view(cx),
        }
    }

    fn start_flat_blink(&self, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |workbench, cx| {
            loop {
                cx.background_executor().timer(BLINK_INTERVAL).await;
                let running = workbench.update(cx, |workbench, cx| {
                    let mut blink = workbench.cursor_blink.borrow_mut();
                    if !std::mem::take(&mut blink.drawn) {
                        blink.key = None;
                        return false;
                    }
                    blink.hidden = !blink.hidden;
                    App::notify(cx, blink.view.expect("set with drawn"));
                    true
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        })
    }
}

/// viewCursors.css `monaco-cursor-smooth`, `-phase` and `-expand`, `elapsed` after the cursors changed: solid for the
/// 500ms delay, then 20 alternating 0.5s iterations eased per keyframe segment, then solid again (no fill mode).
fn animated_look(style: Style, elapsed: Duration) -> CursorLook {
    let Some(running) = elapsed.checked_sub(BLINK_INTERVAL) else { return SOLID };
    let iterations = running.as_secs_f32() / BLINK_INTERVAL.as_secs_f32();
    if iterations >= ANIMATION_ITERATIONS as f32 {
        return SOLID;
    }
    let progress = iterations.fract();
    // `alternate`: odd iterations run backwards; ease-in-out is symmetric, so reversing the timing function changes nothing.
    let progress = if iterations as u32 % 2 == 1 { 1. - progress } else { progress };
    let (fade_start, fade_end) = match style {
        Style::Smooth => (0.2, 0.6),
        Style::Phase => (0.2, 0.9),
        Style::Expand => (0.2, 0.8),
        Style::Blink => unreachable!("blink toggles, it has no animation"),
    };
    let value = if progress <= fade_start {
        1.
    } else if progress >= fade_end {
        0.
    } else {
        1. - ease_in_out((progress - fade_start) / (fade_end - fade_start))
    };
    match style {
        Style::Expand => CursorLook { opacity: 1., scale_y: value },
        _ => CursorLook { opacity: value, scale_y: 1. },
    }
}

/// CSS `ease-in-out`, cubic-bezier(0.42, 0, 0.58, 1): the curve's x solved by bisection, then its y.
fn ease_in_out(x: f32) -> f32 {
    let bezier = |p1: f32, p2: f32, t: f32| 3. * p1 * t * (1. - t).powi(2) + 3. * p2 * t * t * (1. - t) + t.powi(3);
    let (mut low, mut high) = (0., 1.);
    for _ in 0..24 {
        let mid = (low + high) / 2.;
        if bezier(0.42, 0.58, mid) < x { low = mid } else { high = mid }
    }
    bezier(0., 1., (low + high) / 2.)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{CursorLook, SOLID, Style, animated_look};

    #[test]
    fn the_animations_follow_view_cursors_css() {
        let at = |style, millis| animated_look(style, Duration::from_millis(millis));
        // The 500ms delay, then the first iteration's first 20% keep the cursor.
        assert_eq!(at(Style::Smooth, 0), SOLID);
        assert_eq!(at(Style::Smooth, 600), SOLID);
        // Halfway through smooth's 20%..60% fade, then gone until the iteration turns back.
        assert!((at(Style::Smooth, 700).opacity - 0.5).abs() < 0.01);
        assert_eq!(at(Style::Smooth, 850).opacity, 0.);
        assert_eq!(at(Style::Smooth, 1150).opacity, 0.);
        // The second iteration runs backwards: its end is the first's start.
        assert_eq!(at(Style::Smooth, 1450), SOLID);
        // Phase fades later, expand scales instead.
        assert!(at(Style::Phase, 850).opacity > 0.);
        assert_eq!(at(Style::Expand, 950), CursorLook { opacity: 1., scale_y: 0. });
        // After 20 iterations the animation ends and the cursor stays.
        assert_eq!(at(Style::Phase, 500 + 20 * 500 + 100), SOLID);
    }
}
