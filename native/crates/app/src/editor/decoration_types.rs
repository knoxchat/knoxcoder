//! `vscode.window.createTextEditorDecorationType` on the main side: codeEditorService.ts `DecorationTypeOptionsProvider`
//! (the `IDecorationRenderOptions` an extension registers, with its `light` and `dark` overrides) and the ranges
//! `$trySetDecorations` / `$trySetDecorationsFast` set per text editor and type.

use std::borrow::Cow;
use std::ops::Range;

use serde_json::Value;

use super::Position;
use super::emoji_columns;
use super::folding::tracked;
use super::full_width_columns;
use super::injected_text::{InjectedText, InjectionOwner};
use super::minimap::is_full_width_character;

/// A CSS value an extension gives: a string, or a `ThemeColor` id where a color goes.
#[derive(Clone, Debug, PartialEq)]
pub enum CssValue {
    Css(String),
    Theme(String),
}

impl CssValue {
    fn from_value(value: &Value) -> Option<Self> {
        match value {
            Value::String(css) => Some(CssValue::Css(css.clone())),
            Value::Object(theme) => theme.get("id").and_then(Value::as_str).map(|id| CssValue::Theme(id.to_string())),
            _ => None,
        }
    }

    fn css(&self) -> Option<&str> {
        match self {
            CssValue::Css(css) => Some(css),
            CssValue::Theme(_) => None,
        }
    }
}

/// A registered decoration type: its render options for each theme kind, read once, and the `rangeBehavior` its
/// decorations track edits with (`DecorationTypeOptionsProvider.stickiness`).
#[derive(Clone, Debug, PartialEq)]
pub struct DecorationType {
    light: DecorationStyle,
    dark: DecorationStyle,
    /// The base options alone and each theme kind's object alone: as range text rules, a `.vs-dark` one is more
    /// specific than every type's unthemed one.
    unthemed_rule: DecorationStyle,
    light_rule: DecorationStyle,
    dark_rule: DecorationStyle,
    pub stickiness: Stickiness,
    /// domStylesheets.ts `createCSSRule` inserts each rule first in the sheet, so where two types' rules tie, the
    /// one registered first (the lower `order`) wins.
    pub order: usize,
}

impl DecorationType {
    pub fn new(options: &Value, order: usize) -> Self {
        let stickiness = Stickiness::from_range_behavior(&options["rangeBehavior"]);
        DecorationType {
            light: DecorationStyle::from_options(options, false),
            dark: DecorationStyle::from_options(options, true),
            unthemed_rule: DecorationStyle::from_rule(options),
            light_rule: DecorationStyle::from_rule(&options["light"]),
            dark_rule: DecorationStyle::from_rule(&options["dark"]),
            stickiness,
            order,
        }
    }

    /// The unthemed rule and the theme kind's rule, apart.
    pub fn rules(&self, dark: bool) -> (&DecorationStyle, &DecorationStyle) {
        (&self.unthemed_rule, if dark { &self.dark_rule } else { &self.light_rule })
    }

    /// The `.vs-dark` and `.hc-black` rules when `dark`, else the `.vs` and `.hc-light` ones.
    pub fn style(&self, dark: bool) -> &DecorationStyle {
        if dark { &self.dark } else { &self.light }
    }
}

/// `TrackedRangeStickiness`, which `DecorationRangeBehavior` maps to one to one (extHostTypeConverters.ts).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stickiness {
    #[default]
    AlwaysGrowsWhenTypingAtEdges,
    NeverGrowsWhenTypingAtEdges,
    GrowsOnlyWhenTypingBefore,
    GrowsOnlyWhenTypingAfter,
}

impl Stickiness {
    fn from_range_behavior(value: &Value) -> Self {
        match value.as_u64() {
            Some(1) => Stickiness::NeverGrowsWhenTypingAtEdges,
            Some(2) => Stickiness::GrowsOnlyWhenTypingBefore,
            Some(3) => Stickiness::GrowsOnlyWhenTypingAfter,
            _ => Stickiness::AlwaysGrowsWhenTypingAtEdges,
        }
    }

    /// intervalTree.ts `nodeAcceptEdit`: whether the start and the end stick to the character before them.
    fn sticks_to_previous(self) -> (bool, bool) {
        match self {
            Stickiness::AlwaysGrowsWhenTypingAtEdges => (true, false),
            Stickiness::NeverGrowsWhenTypingAtEdges => (false, true),
            Stickiness::GrowsOnlyWhenTypingBefore => (true, true),
            Stickiness::GrowsOnlyWhenTypingAfter => (false, false),
        }
    }
}

/// One declaration of the CSS rule abstractCodeEditorService.ts writes for a `before` or `after`.
#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    pub property: &'static str,
    pub value: CssValue,
    pub important: bool,
}

/// The properties `ContentStyle` reads. The others an extension writes into `textDecoration` (`vertical-align`,
/// `overflow`) are dropped when the options are read.
const CONTENT_PROPERTIES: &[&str] = &[
    "content", "color", "background-color", "background", "border-radius", "box-sizing", "display", "font-style", "font-weight", "font-size", "font-family", "text-decoration", "opacity", "margin", "padding", "width", "height", "white-space", "box-shadow",
    "border", "border-color", "border-style", "border-width",
    "border-top", "border-top-color", "border-top-style", "border-top-width",
    "border-right", "border-right-color", "border-right-style", "border-right-width",
    "border-bottom", "border-bottom-color", "border-bottom-style", "border-bottom-width",
    "border-left", "border-left-color", "border-left-style", "border-left-width",
    "margin-top", "margin-right", "margin-bottom", "margin-left",
    "padding-top", "padding-right", "padding-bottom", "padding-left",
];

fn content_property(name: &str) -> Option<&'static str> {
    CONTENT_PROPERTIES.iter().find(|property| **property == name).copied()
}

/// The `property: value` declarations of a CSS text, lowercase property first and `!important` last.
fn css_declarations(css: &str) -> impl Iterator<Item = (String, &str, bool)> {
    split_top_level(css, ';').into_iter().filter_map(|declaration| {
        let (property, value) = declaration.split_once(':')?;
        let value = value.trim();
        Some(match value.strip_suffix("!important") {
            Some(value) => (property.trim().to_ascii_lowercase(), value.trim_end(), true),
            None => (property.trim().to_ascii_lowercase(), value, false),
        })
    })
}

/// `IContentDecorationRenderOptions` of `before` and `after`, as the declarations
/// `getCSSTextForModelDecorationContentClassName` writes, in its order: a later one wins, as in the CSS rule. The
/// `textDecoration` value is written into the rule as it is, so the declarations an extension appends to it after a
/// `;` take part.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Attachment {
    pub declarations: Vec<Declaration>,
    /// Where the `light` or `dark` object's declarations start: their `.vs-dark` rule is one class more specific.
    themed_from: usize,
}

impl Attachment {
    fn unthemed_and_themed(&self) -> (&[Declaration], &[Declaration]) {
        self.declarations.split_at(self.themed_from)
    }

    fn from_options(options: &Value) -> Option<Self> {
        if !options.is_object() {
            return None;
        }
        let mut attachment = Attachment::default();
        if attachment.collect(options, &["border", "borderColor", "borderRadius", "borderSpacing", "borderStyle", "borderWidth"]) {
            attachment.declare("box-sizing", CssValue::Css("border-box".into()));
        }
        if let Some(text) = options["contentText"].as_str() {
            attachment.declare("content", CssValue::Css(text.split(['\n', '\r']).next().unwrap_or_default().to_string()));
        }
        attachment.collect(options, &["verticalAlign", "fontStyle", "fontWeight", "fontSize", "fontFamily", "textDecoration", "color", "opacity", "backgroundColor", "margin", "padding"]);
        if attachment.collect(options, &["width", "height"]) {
            attachment.declare("display", CssValue::Css("inline-block".into()));
        }
        Some(attachment)
    }

    /// `collectCSSText`: whether any of `properties` is set.
    fn collect(&mut self, options: &Value, properties: &[&str]) -> bool {
        let before = self.declarations.len();
        for property in properties {
            let Some(value) = CssValue::from_value(&options[*property]) else { continue };
            let property = kebab_case(property);
            match (&value, property.as_str()) {
                // `color:{0} !important;`
                (_, "color") => self.declarations.push(Declaration { property: "color", value, important: true }),
                (CssValue::Css(css), "text-decoration") => self.declare_css(&format!("text-decoration:{css}")),
                _ => self.declare(&property, value),
            }
        }
        self.declarations.len() != before
    }

    fn declare(&mut self, property: &str, value: CssValue) {
        if let Some(property) = content_property(property) {
            self.declarations.push(Declaration { property, value, important: false });
        }
    }

    fn declare_css(&mut self, css: &str) {
        for (property, value, important) in css_declarations(css) {
            if let Some(property) = content_property(&property) {
                self.declarations.push(Declaration { property, value: CssValue::Css(value.to_string()), important });
            }
        }
    }
}

/// `fontWeight` -> `font-weight`.
fn kebab_case(name: &str) -> String {
    let mut kebab = String::with_capacity(name.len() + 2);
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            kebab.push('-');
        }
        kebab.push(c.to_ascii_lowercase());
    }
    kebab
}

/// A CSS length: `em` is the font size, `ch` the width of the font's `0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CssLength {
    Px(f32),
    Em(f32),
    Ch(f32),
    Percent(f32),
}

impl Default for CssLength {
    fn default() -> Self {
        CssLength::Px(0.)
    }
}

impl CssLength {
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        let unit = value.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+')).unwrap_or(value.len());
        let number = value[..unit].parse::<f32>().ok().filter(|number| number.is_finite())?;
        match &value[unit..] {
            "px" => Some(CssLength::Px(number)),
            "pt" => Some(CssLength::Px(number * 4. / 3.)),
            "em" | "rem" => Some(CssLength::Em(number)),
            "ch" => Some(CssLength::Ch(number)),
            "%" => Some(CssLength::Percent(number)),
            "" if number == 0. => Some(CssLength::Px(0.)),
            _ => None,
        }
    }

    /// In px for a font of `font_size` whose chars are `char_width` wide, a percentage being of `whole`.
    pub fn px(self, font_size: f32, char_width: f32, whole: f32) -> f32 {
        let px = match self {
            CssLength::Px(px) => px,
            CssLength::Em(em) => em * font_size,
            CssLength::Ch(ch) => ch * char_width,
            CssLength::Percent(percent) => percent / 100. * whole,
        };
        // A finite length times the font size can still overflow to infinity.
        px.clamp(-1e6, 1e6)
    }
}

/// A CSS box shorthand's values for the top, right, bottom and left sides.
fn sides<T: Clone>(values: &[T]) -> Option<[T; 4]> {
    match values {
        [all] => Some([all.clone(), all.clone(), all.clone(), all.clone()]),
        [vertical, horizontal] => Some([vertical.clone(), horizontal.clone(), vertical.clone(), horizontal.clone()]),
        [top, horizontal, bottom] => Some([top.clone(), horizontal.clone(), bottom.clone(), horizontal.clone()]),
        [top, right, bottom, left] => Some([top.clone(), right.clone(), bottom.clone(), left.clone()]),
        _ => None,
    }
}

fn side_index(side: &str) -> Option<usize> {
    ["top", "right", "bottom", "left"].iter().position(|name| *name == side)
}

/// Render options: what one theme kind sees, the base with its `light` or `dark` object over it (`from_options`), or
/// one rule alone (`from_rule`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DecorationStyle {
    pub is_whole_line: bool,
    pub background_color: Option<CssValue>,
    pub color: Option<CssValue>,
    pub outline: Stroke,
    pub border: Stroke,
    pub border_radius: Option<CssLength>,
    pub font_style: Option<String>,
    pub font_weight: Option<String>,
    pub text_decoration: Option<String>,
    pub opacity: Option<f32>,
    /// `display: none`: the range's text is not drawn and takes no room.
    pub hides_text: bool,
    pub before: Option<Attachment>,
    pub after: Option<Attachment>,
    pub overview_ruler_color: Option<CssValue>,
    /// `OverviewRulerLane`: 1 left, 2 center, 4 right, 7 full.
    pub overview_ruler_lane: u64,
}

impl DecorationStyle {
    /// `IDecorationRenderOptions` for a dark (or high contrast dark) theme when `dark`.
    pub fn from_options(options: &Value, dark: bool) -> Self {
        let mut style = DecorationStyle { is_whole_line: options["isWholeLine"] == true, overview_ruler_lane: options["overviewRulerLane"].as_u64().unwrap_or(7), ..DecorationStyle::default() };
        style.apply(options);
        for attachment in [&mut style.before, &mut style.after].into_iter().flatten() {
            attachment.themed_from = attachment.declarations.len();
        }
        style.apply(&options[if dark { "dark" } else { "light" }]);
        style
    }

    /// The options of one rule alone, the base or a theme kind's object.
    fn from_rule(options: &Value) -> Self {
        let mut style = DecorationStyle::default();
        style.apply(options);
        style
    }

    fn apply(&mut self, options: &Value) {
        let color = |key: &str| CssValue::from_value(&options[key]);
        let text = |key: &str| options[key].as_str().map(str::to_string);
        set(&mut self.background_color, color("backgroundColor"));
        self.outline.apply(options, "outline");
        self.border.apply(options, "border");
        // `border-radius` with one radius per corner rounds every corner by the first.
        set(&mut self.border_radius, options["borderRadius"].as_str().and_then(|radius| radius.split_whitespace().next()).and_then(CssLength::parse));
        // `getCSSTextForModelDecorationInlineClassName` writes `fontStyle`, `fontWeight`, `textDecoration` as it is,
        // `color` and `opacity` in this order, so a declaration an extension appends to `textDecoration` after a `;`
        // styles the range's text, and `color` and `opacity` override it.
        set(&mut self.font_style, text("fontStyle"));
        set(&mut self.font_weight, text("fontWeight"));
        if let Some(css) = options["textDecoration"].as_str() {
            for (property, value, _) in css_declarations(&format!("text-decoration:{css}")) {
                let value = Some(value.to_string());
                match property.as_str() {
                    "text-decoration" => set(&mut self.text_decoration, value),
                    "font-style" => set(&mut self.font_style, value),
                    "font-weight" => set(&mut self.font_weight, value),
                    "color" => set(&mut self.color, value.map(CssValue::Css)),
                    "opacity" => set(&mut self.opacity, value.as_deref().and_then(opacity)),
                    "display" => self.hides_text = value.as_deref() == Some("none"),
                    _ => {}
                }
            }
        }
        set(&mut self.color, color("color"));
        set(&mut self.opacity, options["opacity"].as_str().and_then(opacity));
        set(&mut self.overview_ruler_color, color("overviewRulerColor"));
        // The theme kind's rule follows the base one, so its declarations win.
        for (key, slot) in [("before", &mut self.before), ("after", &mut self.after)] {
            if let Some(attachment) = Attachment::from_options(&options[key]) {
                slot.get_or_insert_default().declarations.extend(attachment.declarations);
            }
        }
    }
}

/// A CSS `outline` or `border` (abstractCodeEditorService.ts `_collectOutlineSettingsCSSText`,
/// `_collectBorderSettingsCSSText`): the width in px and style of the top, right, bottom and left sides, and the
/// color, `None` being `currentColor`. One color draws every side: a side's color (`border-left-color`) colors them all.
#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub widths: [f32; 4],
    pub styles: [&'static str; 4],
    pub color: Option<CssValue>,
}

/// CSS initial values: `medium none currentColor`.
impl Default for Stroke {
    fn default() -> Self {
        Stroke { widths: [3.; 4], styles: ["none"; 4], color: None }
    }
}

impl Stroke {
    /// The widths of the drawn sides, `None` when none is drawn.
    pub fn drawn_widths(&self) -> Option<[f32; 4]> {
        let widths = std::array::from_fn(|side| if matches!(self.styles[side], "none" | "hidden") { 0. } else { self.widths[side] });
        widths.iter().any(|width| *width > 0.).then_some(widths)
    }

    /// Whether a drawn side is `dotted` or `dashed`, which GPUI draws as dashes.
    pub fn is_dashed(&self) -> bool {
        (0..4).any(|side| self.widths[side] > 0. && matches!(self.styles[side], "dotted" | "dashed"))
    }

    /// The options' properties in the order of the CSS text: the shorthand (`outline`, `border`) resets every part,
    /// then the longhands set theirs.
    fn apply(&mut self, options: &Value, property: &str) {
        for part in ["", "Color", "Style", "Width"] {
            if let Some(value) = CssValue::from_value(&options[format!("{property}{part}")]) {
                self.declare(&part.to_ascii_lowercase(), &value);
            }
        }
    }

    /// One CSS declaration: `part` is empty for the shorthand, else `color`, `style`, `width`, or a side's name
    /// (`left`) or longhand (`left-width`).
    fn declare(&mut self, part: &str, value: &CssValue) {
        let css = match value {
            CssValue::Theme(_) => {
                if matches!(part, "" | "color") || part.ends_with("-color") || side_index(part).is_some() {
                    self.color = Some(value.clone());
                }
                return;
            }
            CssValue::Css(css) => css.as_str(),
        };
        let tokens = css_tokens(css);
        let (side, part) = match part.split_once('-') {
            Some((side, part)) => (side_index(side), part),
            None => match side_index(part) {
                Some(side) => (Some(side), ""),
                None => (None, part),
            },
        };
        let set_sides = |stroke: &mut Stroke, width: f32, style: &'static str| match side {
            Some(side) => (stroke.widths[side], stroke.styles[side]) = (width, style),
            None => (stroke.widths, stroke.styles) = ([width; 4], [style; 4]),
        };
        match part {
            "" => {
                if tokens.is_empty() {
                    return;
                }
                // Every part the shorthand leaves out takes its initial value.
                let (mut width, mut style, mut color) = (3., "none", None);
                for token in tokens {
                    if let Some(px) = css_width(&token) {
                        width = px;
                    } else if let Some(line) = line_style(&token) {
                        style = line;
                    } else if !token.eq_ignore_ascii_case("currentcolor") {
                        color = Some(CssValue::Css(token));
                    }
                }
                // shortcut: one color for every side, so a side's shorthand without a color keeps it.
                if side.is_none() || color.is_some() {
                    self.color = color;
                }
                set_sides(self, width, style);
            }
            // `currentColor` is the stroke's `None`.
            "color" => self.color = tokens.into_iter().next().filter(|token| !token.eq_ignore_ascii_case("currentcolor")).map(CssValue::Css),
            "style" => match side {
                Some(side) => self.styles[side] = tokens.first().and_then(|token| line_style(token)).unwrap_or(self.styles[side]),
                None => {
                    let styles: Vec<&'static str> = tokens.iter().filter_map(|token| line_style(token)).collect();
                    if let Some(styles) = sides(&styles) {
                        self.styles = styles;
                    }
                }
            },
            "width" => match side {
                Some(side) => self.widths[side] = tokens.first().and_then(|token| css_width(token)).unwrap_or(self.widths[side]),
                None => {
                    let widths: Option<Vec<f32>> = tokens.iter().map(|token| css_width(token)).collect();
                    if let Some(widths) = widths.as_deref().and_then(sides) {
                        self.widths = widths;
                    }
                }
            },
            _ => {}
        }
    }
}

const LINE_STYLES: [&str; 10] = ["none", "hidden", "dotted", "dashed", "solid", "double", "groove", "ridge", "inset", "outset"];

fn line_style(token: &str) -> Option<&'static str> {
    LINE_STYLES.iter().find(|style| **style == token).copied()
}

/// A CSS line width in px: a keyword, px, pt, or a unitless 0.
fn css_width(value: &str) -> Option<f32> {
    match value {
        "thin" => Some(1.),
        "medium" => Some(3.),
        "thick" => Some(5.),
        _ => match CssLength::parse(value)? {
            CssLength::Px(px) => Some(px),
            _ => None,
        },
    }
}

/// `value` split at each `separator` outside parentheses: `linear-gradient(a, b), c` is two layers.
pub fn split_top_level(value: &str, separator: char) -> Vec<&str> {
    let (mut parts, mut depth, mut start) = (Vec::new(), 0, 0);
    for (index, c) in value.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            c if c == separator && depth == 0 => {
                parts.push(&value[start..index]);
                start = index + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&value[start..]);
    parts
}

/// The space-separated values of a shorthand, keeping `rgb(1, 2, 3)` whole.
pub fn css_tokens(value: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let (mut token, mut depth) = (String::new(), 0);
    for c in value.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if c.is_whitespace() && depth == 0 {
            if !token.is_empty() {
                tokens.push(std::mem::take(&mut token));
            }
            continue;
        }
        token.push(c);
    }
    if !token.is_empty() {
        tokens.push(token);
    }
    tokens
}

/// A CSS `opacity`, clamped to 0..1 as CSS does.
fn opacity(css: &str) -> Option<f32> {
    css.trim().parse::<f32>().ok().filter(|opacity| opacity.is_finite()).map(|opacity| opacity.clamp(0., 1.))
}

fn set<T>(slot: &mut Option<T>, value: Option<T>) {
    if value.is_some() {
        *slot = value;
    }
}

/// A `before` or `after` as its CSS rules style it, the `!important` declarations over the rest. The decoration's
/// own rule (`DecorationSubTypeOptionsProvider`'s) names both classes, so it wins over its type's unthemed rule, but
/// it ties with the type's `.vs-dark` rule and loses on order, being inserted later at the top of the sheet.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContentStyle {
    /// The `content`: without one the pseudo element is not generated.
    pub content_text: Option<String>,
    /// `display` other than the pseudo element's `inline`, which gives it a `width` and a `height`.
    pub inline_block: bool,
    pub color: Option<CssValue>,
    pub background_color: Option<CssValue>,
    pub border: Stroke,
    pub border_radius: Option<CssLength>,
    /// `box-sizing: border-box`: `width` includes the padding and the border.
    pub border_box: bool,
    pub font_style: Option<String>,
    pub font_weight: Option<String>,
    pub font_size: Option<CssLength>,
    pub font_family: Option<String>,
    pub text_decoration: Option<String>,
    pub opacity: Option<f32>,
    pub margin: [CssLength; 4],
    pub padding: [CssLength; 4],
    pub width: Option<CssLength>,
    pub height: Option<CssLength>,
    /// `box-shadow: inset <x> <y> <color>`.
    pub inset_shadow: Option<(CssLength, CssLength, CssValue)>,
    /// `white-space: pre`; else the view line's `nowrap` collapses the spaces of the content text.
    pub white_space_pre: bool,
}

/// Where a content's box goes, in px: the margins around it, its border box, and the inside of its border.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContentBox {
    pub margin_left: f32,
    pub margin_right: f32,
    pub width: f32,
    pub height: Option<f32>,
    pub font_size: f32,
    /// The width of its own font's `0`.
    pub char_width: f32,
    pub padding: [f32; 4],
}

impl ContentBox {
    /// The room it takes on its line.
    pub fn advance(&self) -> f32 {
        self.margin_left + self.width + self.margin_right
    }
}

impl ContentStyle {
    /// The type's `base` rules and the decoration's `own`, in the order their specificity and place in the sheet
    /// rank them: type unthemed, own unthemed, type themed, own themed.
    pub fn cascade(base: Option<&Attachment>, own: Option<&Attachment>) -> Self {
        let (base_unthemed, base_themed) = base.map_or((&[][..], &[][..]), Attachment::unthemed_and_themed);
        let (own_unthemed, own_themed) = own.map_or((&[][..], &[][..]), Attachment::unthemed_and_themed);
        ContentStyle::resolve(base_unthemed.iter().chain(own_unthemed).chain(base_themed).chain(own_themed))
    }

    pub fn resolve<'a>(declarations: impl Iterator<Item = &'a Declaration> + Clone) -> Self {
        let mut style = ContentStyle::default();
        for important in [false, true] {
            for declaration in declarations.clone().filter(|declaration| declaration.important == important) {
                style.declare(&declaration.property, &declaration.value);
            }
        }
        style
    }

    fn declare(&mut self, property: &str, value: &CssValue) {
        let css = value.css();
        let text = || css.map(|css| css.trim().to_string());
        let length = || css.and_then(CssLength::parse);
        let box_sides = || css.and_then(|css| sides(&css_tokens(css).iter().map(|token| CssLength::parse(token)).collect::<Option<Vec<_>>>()?));
        match property {
            "content" => self.content_text = Some(css.unwrap_or_default().to_string()),
            "display" => self.inline_block = css.is_some_and(|css| css.trim() != "inline"),
            "color" => self.color = Some(value.clone()),
            "background-color" => self.background_color = Some(value.clone()),
            // The shorthand's color is its first value that is no image: `var(--vscode-editorGutter-background)`,
            // `#fff center`; layers (`linear-gradient(<tint>, <tint>), <color>`) stay whole, to be painted together.
            "background" => {
                self.background_color = match css {
                    None => Some(value.clone()),
                    Some(css) if split_top_level(css, ',').len() > 1 => Some(CssValue::Css(css.trim().to_string())),
                    Some(css) => css_tokens(css).into_iter().find(|token| !token.starts_with("url(")).map(CssValue::Css),
                }
            }
            "border-radius" => self.border_radius = css.and_then(|css| css.split_whitespace().next()).and_then(CssLength::parse),
            "box-sizing" => self.border_box = css == Some("border-box"),
            "font-style" => self.font_style = text(),
            "font-weight" => self.font_weight = text(),
            "font-size" => self.font_size = length(),
            "font-family" => self.font_family = text(),
            "text-decoration" => self.text_decoration = text(),
            "opacity" => self.opacity = css.and_then(opacity),
            "margin" => self.margin = box_sides().unwrap_or(self.margin),
            "padding" => self.padding = box_sides().unwrap_or(self.padding),
            "width" => self.width = length(),
            "height" => self.height = length(),
            "white-space" => self.white_space_pre = css.is_some_and(|css| css.trim().starts_with("pre")),
            "box-shadow" => self.inset_shadow = css.and_then(inset_shadow),
            property => {
                if let Some(part) = property.strip_prefix("border") {
                    self.border.declare(part.trim_start_matches('-'), value);
                } else if let Some((side, length)) = ["margin-", "padding-"].iter().find_map(|prefix| property.strip_prefix(prefix)).and_then(side_index).zip(length()) {
                    let target = if property.starts_with("margin") { &mut self.margin } else { &mut self.padding };
                    target[side] = length;
                }
            }
        }
    }

    /// The text it shows: CSS collapses each run of spaces, tabs and segment breaks (not a no-break space) to one
    /// space unless `white-space: pre`.
    pub fn text(&self) -> Cow<'_, str> {
        let content = self.content_text.as_deref().unwrap_or_default();
        let collapsible = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}');
        if self.white_space_pre || !content.contains(collapsible) {
            return Cow::Borrowed(content);
        }
        let mut text = String::with_capacity(content.len());
        for c in content.chars() {
            if collapsible(c) {
                if !text.ends_with(' ') {
                    text.push(' ');
                }
            } else {
                text.push(c);
            }
        }
        Cow::Owned(text)
    }

    /// Drops the collapsible spaces a line box removes at its `start` and its `end`.
    pub fn trim_collapsible(&mut self, start: bool, end: bool) {
        if self.white_space_pre {
            return;
        }
        let text = self.text();
        let mut trimmed = text.as_ref();
        if start {
            trimmed = trimmed.trim_start_matches(' ');
        }
        if end {
            trimmed = trimmed.trim_end_matches(' ');
        }
        if trimmed.len() != text.len() || matches!(text, Cow::Owned(_)) {
            self.content_text = Some(trimmed.to_string());
        }
    }

    /// The columns its text draws in, in typical half-width columns: one per char, but a grapheme cluster drawn wide
    /// takes the width the UI thread measured for it, and the marks of a cluster take none of their own. The column
    /// grid, and what it still clips, is port/notes.md "Decoration content width" (rscode#526).
    fn text_columns(&self) -> f32 {
        let text = self.text();
        // ASCII labels need no grapheme segmentation.
        if text.is_ascii() {
            return text.len() as f32;
        }
        let mut columns = 0.;
        let mut start = 0;
        for end in icu_segmenter::GraphemeClusterSegmenter::new().segment_str(&text).skip(1) {
            columns += cluster_columns(&text[start..end]);
            start = end;
        }
        columns
    }

    /// The box of its text in an editor font of `font_size` with chars `char_width` wide.
    pub fn layout(&self, font_size: f32, char_width: f32) -> ContentBox {
        let own_font_size = match self.font_size.map(|size| size.px(font_size, char_width, font_size)) {
            // CSS drops a negative size; the cap keeps an extension's glyph raster within the atlas.
            Some(size) if size >= 0. => size.min(font_size * 8.),
            _ => font_size,
        };
        let own_char_width = char_width * own_font_size / font_size.max(1.);
        let px = |length: CssLength| length.px(own_font_size, own_char_width, 0.).max(0.);
        let border = self.border.drawn_widths().unwrap_or_default();
        let padding = self.padding.map(px);
        let margin = self.margin.map(|length| length.px(own_font_size, own_char_width, 0.));
        let frame = padding[1] + padding[3] + border[1] + border[3];
        // An inline box takes no `width` or `height`.
        let sized = |length: Option<CssLength>| length.filter(|_| self.inline_block).map(px);
        let width = match sized(self.width) {
            Some(width) if self.border_box => width.max(frame),
            Some(width) => width + frame,
            None => self.text_columns() * own_char_width + frame,
        };
        ContentBox { margin_left: margin[3], margin_right: margin[1], width, height: sized(self.height), font_size: own_font_size, char_width: own_char_width, padding }
    }
}

/// The columns a grapheme cluster of a content text is drawn in: an emoji takes the emoji font's advance, an
/// upstream full-width char (`strings.isFullWidthCharacter`) the editor font's full-width one, every other cluster
/// one column, its combining marks and joiners drawing inside it.
fn cluster_columns(cluster: &str) -> f32 {
    let base = cluster.chars().next().expect("a grapheme has a char");
    // An emoji variation selector anywhere in the cluster asks for emoji presentation (UTS #51), a keycap included.
    if icu_properties::CodePointSetData::new::<icu_properties::props::EmojiPresentation>().contains(base) || cluster.contains(EMOJI_VARIATION_SELECTOR) {
        return emoji_columns();
    }
    if is_full_width_character(base as u32) {
        return full_width_columns();
    }
    1.
}

/// U+FE0F, the variation selector that asks for a char's emoji form.
const EMOJI_VARIATION_SELECTOR: char = '\u{FE0F}';

/// `box-shadow: inset 2px 0 #f00`: the offsets and the color of the first inset shadow.
fn inset_shadow(css: &str) -> Option<(CssLength, CssLength, CssValue)> {
    let tokens = css_tokens(split_top_level(css, ',').first()?);
    if !tokens.iter().any(|token| token == "inset") {
        return None;
    }
    let lengths: Vec<CssLength> = tokens.iter().filter_map(|token| CssLength::parse(token)).collect();
    let color = tokens.into_iter().find(|token| token != "inset" && CssLength::parse(token).is_none())?;
    Some((*lengths.first()?, *lengths.get(1)?, CssValue::Css(color)))
}

/// `renderOptions` of `IDecorationOptions`: the decoration's own `before` and `after`, per theme kind, the dark
/// ones only when the options have a `light` or `dark` object.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InstanceRenderOptions {
    light: [Option<Attachment>; 2],
    dark: Option<[Option<Attachment>; 2]>,
}

impl InstanceRenderOptions {
    fn from_options(options: &Value) -> Option<Self> {
        options.is_object().then(|| {
            let kind = |dark: bool| {
                let style = DecorationStyle::from_options(options, dark);
                [style.before, style.after]
            };
            let themed = options["light"].is_object() || options["dark"].is_object();
            InstanceRenderOptions { light: kind(false), dark: themed.then(|| kind(true)) }
        })
    }

    pub fn attachment(&self, dark: bool, side: usize) -> Option<&Attachment> {
        (if dark { self.dark.as_ref().unwrap_or(&self.light) } else { &self.light })[side].as_ref()
    }
}

/// One decoration of a type in an editor: 0-based model positions, the `renderOptions` and `hoverMessage` of
/// `IDecorationOptions`, and the stickiness of its type.
#[derive(Clone, Debug, PartialEq)]
pub struct TextDecoration {
    pub key: String,
    pub start: Position,
    pub end: Position,
    pub render_options: Option<Box<InstanceRenderOptions>>,
    /// The `IMarkdownString`s of `hoverMessage`.
    pub hover_message: Vec<Value>,
    pub stickiness: Stickiness,
    pub is_whole_line: bool,
    /// Its type's `DecorationStyle::hides_text`.
    pub hides_text: bool,
}

impl TextDecoration {
    pub fn new(key: impl Into<String>, start: Position, end: Position) -> Self {
        TextDecoration { key: key.into(), start, end, render_options: None, hover_message: Vec::new(), stickiness: Stickiness::default(), is_whole_line: false, hides_text: false }
    }

    /// Where `before` (`side == 0`) or `after` (`side == 1`) sits in the model: inlineDecorations.ts
    /// `_getOrCreateViewModelDecoration` expands `isWholeLine` to column 0 of `start.line` through the end of
    /// `end.line`.
    pub fn content_position(&self, side: usize, lines: &[String]) -> Position {
        if self.is_whole_line {
            match side {
                0 => Position::new(self.start.line, 0),
                _ => Position::new(self.end.line, lines.get(self.end.line).map_or(self.end.column, |line| line.chars().count())),
            }
        } else if side == 0 {
            self.start
        } else {
            self.end
        }
    }

    /// The decoration is a tracked range of the model: it moves through the replace of `start..end` by text ending
    /// at `new_end` as its stickiness says.
    pub(super) fn track(&mut self, start: Position, end: Position, new_end: Position) {
        let (start_sticks, end_sticks) = self.stickiness.sticks_to_previous();
        self.start = track_marker(self.start, start, end, new_end, start_sticks);
        self.end = track_marker(self.end, start, end, new_end, end_sticks).max(self.start);
    }
}

/// intervalTree.ts `nodeAcceptEdit`: a marker within the first `min(deleted, inserted)` chars of a replace keeps its
/// place, one at that point too when more is deleted than inserted or it sticks to the char before it.
// shortcut: that step only for a replace within one line, a multi-line one needs the inserted text, which the model's
// edit log does not keep; there its markers go to the end of the inserted text.
fn track_marker(marker: Position, start: Position, end: Position, new_end: Position, sticks_to_previous: bool) -> Position {
    if start < marker && marker <= end && start.line == end.line && end.line == new_end.line {
        let (deleted, inserted) = (end.column - start.column, new_end.column - start.column);
        let common = start.column + deleted.min(inserted);
        if marker.column < common || (marker.column == common && (deleted > inserted || sticks_to_previous)) {
            return marker;
        }
    }
    tracked(marker, start, end, new_end, sticks_to_previous)
}

/// `$trySetDecorations(id, key, ranges)`: `IDecorationOptions` with 1-based `range`s.
pub fn decorations_from_options(key: &str, options: &Value) -> Vec<TextDecoration> {
    options
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|option| {
            let range = &option["range"];
            let position = |line: &str, column: &str| Some(host_position(host_coord(&range[line])?, host_coord(&range[column])?));
            let mut decoration = TextDecoration::new(key, position("startLineNumber", "startColumn")?, position("endLineNumber", "endColumn")?);
            decoration.render_options = InstanceRenderOptions::from_options(&option["renderOptions"]).map(Box::new);
            decoration.hover_message = match &option["hoverMessage"] {
                Value::Array(messages) => messages.iter().filter(|message| message.is_object()).cloned().collect(),
                Value::String(message) => vec![serde_json::json!({ "value": message })],
                message if message.is_object() => vec![message.clone()],
                _ => Vec::new(),
            };
            Some(decoration)
        })
        .collect()
}

/// `$trySetDecorationsFast(id, key, ranges)`: four 1-based numbers per range.
pub fn decorations_from_numbers(key: &str, numbers: &Value) -> Vec<TextDecoration> {
    let numbers: Vec<usize> = numbers.as_array().into_iter().flatten().filter_map(host_coord).collect();
    numbers.chunks_exact(4).map(|range| TextDecoration::new(key, host_position(range[0], range[1]), host_position(range[2], range[3]))).collect()
}

/// A 1-based line or column coordinate from JSON: non-negative integers and finite floats (such as JS
/// `Number.MAX_VALUE`, used by extensions to mean end of line), floored and saturated to `usize::MAX`
/// (textModel.ts `_validateRangeRelaxedNoAllocations`).
fn host_coord(value: &Value) -> Option<usize> {
    if let Some(number) = value.as_u64() {
        return Some(usize::try_from(number).unwrap_or(usize::MAX));
    }
    let number = value.as_f64()?;
    if !number.is_finite() || number < 0.0 {
        return None;
    }
    let floored = number.floor();
    if floored >= usize::MAX as f64 { Some(usize::MAX) } else { Some(floored as usize) }
}

/// A 1-based position of the host, its column in UTF-16 units; a line below 1 is the model's start
/// (textModel.ts `_validateRangeRelaxedNoAllocations`).
fn host_position(line: usize, column: usize) -> Position {
    match line {
        0 => Position::default(),
        line => Position::new(line - 1, column.saturating_sub(1)),
    }
}

/// Puts each `before` and `after` injected text at its decoration's start and end, which their own stickiness
/// would not keep.
pub(super) fn place_decoration_content(decorations: &[TextDecoration], lines: &[String], injected_text: &mut [InjectedText]) {
    if decorations.is_empty() {
        return;
    }
    let mut moved = false;
    for injection in injected_text.iter_mut().filter(|injection| injection.owner == InjectionOwner::DecorationContent) {
        let Some(decoration) = decorations.get(injection.id / 2) else { continue };
        let position = decoration.content_position(injection.id % 2, lines);
        moved |= injection.position != position;
        injection.position = position;
    }
    if moved {
        injected_text.sort_by_key(|injection| injection.position);
    }
}

/// The char columns the decorations hide per model line, by position, overlapping ranges joined.
pub(super) fn hidden_text(decorations: &[TextDecoration], lines: &[String]) -> Vec<(usize, Range<usize>)> {
    let mut ranges = Vec::new();
    for decoration in decorations.iter().filter(|decoration| decoration.hides_text) {
        for line in decoration.start.line..=decoration.end.line {
            let start = if line == decoration.start.line && !decoration.is_whole_line { decoration.start.column } else { 0 };
            let end = if line == decoration.end.line && !decoration.is_whole_line { decoration.end.column } else { lines[line].chars().count() };
            if start < end {
                ranges.push((line, start..end));
            }
        }
    }
    ranges.sort_by_key(|(line, range)| (*line, range.start));
    ranges.dedup_by(|(line, range), (last_line, last)| {
        let joins = line == last_line && range.start <= last.end;
        if joins {
            last.end = last.end.max(range.end);
        }
        joins
    });
    ranges
}

impl super::OpenEditor {
    /// Call after `text_decorations` or the text under them changed.
    pub fn refresh_hidden_text(&mut self) {
        self.hidden_text = hidden_text(&self.text_decorations, &self.model.borrow().document.lines);
    }

    /// Sets the decorations of `key`, keeping the others'. The `before` and `after` injections name their decorations
    /// by index, so they follow the indices the others move to; `decorations` get no content: a built-in key has none,
    /// and a removed type passes none.
    pub fn replace_decorations(&mut self, key: &str, decorations: Vec<TextDecoration>) {
        let mut moved_to = Vec::with_capacity(self.text_decorations.len());
        let mut kept = 0;
        for decoration in &self.text_decorations {
            if decoration.key == key {
                moved_to.push(None);
            } else {
                moved_to.push(Some(kept));
                kept += 1;
            }
        }
        self.text_decorations.retain(|decoration| decoration.key != key);
        self.text_decorations.extend(decorations);
        let injections = self
            .injected_text
            .iter()
            .filter(|injection| injection.owner == InjectionOwner::DecorationContent)
            .filter_map(|injection| Some(InjectedText { id: moved_to.get(injection.id / 2).copied().flatten()? * 2 + injection.id % 2, ..injection.clone() }))
            .collect();
        self.set_injected_text(InjectionOwner::DecorationContent, injections);
        self.refresh_hidden_text();
    }

    pub(super) fn track_text_decorations(&mut self, start: Position, end: Position, new_end: Position) {
        for decoration in &mut self.text_decorations {
            decoration.track(start, end, new_end);
        }
        place_decoration_content(&self.text_decorations, &self.model.borrow().document.lines, &mut self.injected_text);
        self.refresh_hidden_text();
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn theme_overrides_apply_over_the_base_options() {
        let options = json!({
            "isWholeLine": true,
            "backgroundColor": { "id": "merge.currentHeaderBackground" },
            "outlineWidth": "1pt",
            "after": { "contentText": " (Current Change)", "color": { "id": "descriptionForeground" } },
            "light": { "backgroundColor": "#ff000033" },
        });
        let dark = DecorationStyle::from_options(&options, true);
        assert!(dark.is_whole_line);
        assert_eq!(dark.background_color, Some(CssValue::Theme("merge.currentHeaderBackground".into())));
        assert_eq!(ContentStyle::resolve(dark.after.as_ref().unwrap().declarations.iter()).content_text.as_deref(), Some(" (Current Change)"));
        assert_eq!(DecorationStyle::from_options(&options, false).background_color, Some(CssValue::Css("#ff000033".into())));
    }

    #[test]
    fn outline_and_border_follow_the_css_cascade() {
        let options = json!({
            "outlineColor": { "id": "merge.border" },
            "outlineStyle": "solid",
            "outlineWidth": "1pt",
            "border": "2px dashed rgb(1, 2, 3)",
            "borderStyle": "dotted",
            "dark": { "border": "solid" },
        });
        let light = DecorationStyle::from_options(&options, false);
        assert_eq!(light.outline, Stroke { widths: [4. / 3.; 4], styles: ["solid"; 4], color: Some(CssValue::Theme("merge.border".into())) });
        assert_eq!(light.border, Stroke { widths: [2.; 4], styles: ["dotted"; 4], color: Some(CssValue::Css("rgb(1, 2, 3)".into())) });
        // The theme's shorthand resets the base's width and color.
        assert_eq!(DecorationStyle::from_options(&options, true).border, Stroke { widths: [3.; 4], styles: ["solid"; 4], color: None });
        // A color without a style draws nothing, as `border-style: none`.
        assert!(DecorationStyle::from_options(&json!({ "borderColor": "red" }), false).border.drawn_widths().is_none());
    }

    /// The issue's `borderWidth: "0 0 2px 0"`: one width per side, top, right, bottom, left.
    #[test]
    fn border_widths_and_styles_are_per_side() {
        let style = DecorationStyle::from_options(&json!({ "borderWidth": "0 0 2px 0", "borderStyle": "solid", "borderColor": "#e5534b", "borderRadius": "6px" }), true);
        assert_eq!(style.border.drawn_widths(), Some([0., 0., 2., 0.]));
        assert_eq!(style.border_radius, Some(CssLength::Px(6.)));
        let style = DecorationStyle::from_options(&json!({ "borderWidth": "1px 2px", "borderStyle": "solid none" }), true);
        assert_eq!(style.border.drawn_widths(), Some([1., 0., 1., 0.]));
        assert!(DecorationStyle::from_options(&json!({ "border": "1px dotted #58a6ff" }), true).border.is_dashed());
    }

    /// IntelliJ-style gutter blame: the type's `before` gives the color and margin, the decoration's own the text and
    /// a `textDecoration` that carries a CSS box.
    #[test]
    fn the_decorations_own_before_merges_with_its_types_field_by_field() {
        let kind = DecorationType::new(&json!({ "before": { "color": { "id": "editorLineNumber.foreground" }, "margin": "0 1.5em 0 0", "fontStyle": "normal" } }), 0);
        let own = decorations_from_options("k", &json!([{
            "range": { "startLineNumber": 1, "startColumn": 1, "endLineNumber": 1, "endColumn": 1 },
            "renderOptions": { "before": { "contentText": "  Ada  2 days ago", "textDecoration": "none; display: inline-block; box-sizing: content-box; width: 20ch; padding: 0 1ch; font-size: 90%; background: var(--vscode-editorGutter-background); box-shadow: inset 2px 0 #3fb950; white-space: pre" } },
            "hoverMessage": { "value": "blame" },
        }]));
        let own_before = own[0].render_options.as_ref().unwrap().attachment(true, 0).unwrap();
        let style = ContentStyle::cascade(kind.style(true).before.as_ref(), Some(own_before));
        assert_eq!(style.color, Some(CssValue::Theme("editorLineNumber.foreground".into())));
        assert_eq!(style.margin, [CssLength::Px(0.), CssLength::Em(1.5), CssLength::Px(0.), CssLength::Px(0.)]);
        assert_eq!((style.width, style.padding[1], style.font_size), (Some(CssLength::Ch(20.)), CssLength::Ch(1.), Some(CssLength::Percent(90.))));
        assert_eq!(style.background_color, Some(CssValue::Css("var(--vscode-editorGutter-background)".into())));
        assert_eq!(style.inset_shadow, Some((CssLength::Px(2.), CssLength::Px(0.), CssValue::Css("#3fb950".into()))));
        assert_eq!(style.text(), "  Ada  2 days ago");
        // 20ch plus 1ch of padding each side at 90% of a 10px font with 6px chars, and the 1.5em right margin.
        let content = style.layout(10., 6.);
        assert!((content.advance() - (22. * 5.4 + 13.5)).abs() < 0.01, "{content:?}");
        assert_eq!(own[0].hover_message, [json!({ "value": "blame" })]);
    }

    /// The view line's `white-space: nowrap` collapses the content text's runs of spaces.
    #[test]
    fn content_text_collapses_white_space_and_takes_its_padding() {
        let kind = DecorationType::new(&json!({ "after": { "contentText": "    \u{2190} label", "margin": "0 0 0 3em", "padding": "0 2px", "border": "1px solid red" } }), 0);
        let style = ContentStyle::resolve(kind.style(false).after.as_ref().unwrap().declarations.iter());
        assert_eq!(style.text(), " \u{2190} label");
        assert!(style.border_box);
        let content = style.layout(10., 6.);
        assert_eq!((content.margin_left, content.width), (30., 8. * 6. + 4. + 2.));
    }

    /// rscode#526: Dependi's `✅` and `❌ 4.19.0` were clipped on the right, the box counting an emoji as one
    /// column; it is drawn in the columns the UI thread measured for an emoji, as a CJK char is in its own.
    #[test]
    fn an_emoji_content_text_takes_the_columns_it_is_drawn_in() {
        // The measured widths, as `EditorMetrics::measure` sets them: an emoji of 2.5 half-width columns, a
        // full-width char of 1.5, so a 6px grid draws them 15px and 9px wide.
        crate::editor::set_emoji_columns(2.5);
        crate::editor::set_full_width_columns(1.5);
        let content = |text: &str| ContentStyle::resolve(DecorationType::new(&json!({ "after": { "contentText": text } }), 0).style(false).after.as_ref().unwrap().declarations.iter());
        assert_eq!(content("\u{2705}").layout(10., 6.).width, 15.);
        assert_eq!(content("\u{274C} 4.19.0").layout(10., 6.).width, 15. + 7. * 6.);
        assert_eq!(content("🇺🇸🇩🇪").layout(10., 6.).width, 30.);
        assert_eq!(content("🀄🃏🆎").layout(10., 6.).width, 45.);
        // A cluster is drawn once: the variation selector of `⚠️`, the joiners and marks of a family, the skin tone
        // of a hand, and the `1` of a keycap, add nothing of their own.
        assert_eq!(content("\u{26A0}\u{FE0F}").layout(10., 6.).width, 15.);
        assert_eq!(content("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}").layout(10., 6.).width, 15.);
        assert_eq!(content("\u{1F44D}\u{1F3FD}").layout(10., 6.).width, 15.);
        assert_eq!(content("1\u{FE0F}\u{20E3}").layout(10., 6.).width, 15.);
        // A full-width char takes the editor font's full-width advance, as the editor's own text does.
        assert_eq!(content("\u{732B}a").layout(10., 6.).width, 9. + 6.);
        // A text dingbat stays one column wide, and plain text keeps the width it had.
        assert_eq!(content("\u{2713} ok").layout(10., 6.).width, 4. * 6.);
        assert_eq!(content("ab \u{2190}").layout(10., 6.).width, 4. * 6.);
        crate::editor::set_emoji_columns(2.);
        crate::editor::set_full_width_columns(2.);
    }

    /// The pseudo element exists when `getCSSTextForModelDecorationContentClassName` writes a `content`, so for an
    /// empty `contentText` and not for a `width` alone, which takes room only as an inline block.
    #[test]
    fn a_content_needs_a_content_text_and_its_width_an_inline_block() {
        let content = |options: Value| ContentStyle::resolve(DecorationType::new(&json!({ "before": options }), 0).style(true).before.as_ref().unwrap().declarations.iter());
        assert_eq!(content(json!({ "width": "2ch", "backgroundColor": "red" })).content_text, None);
        let bar = content(json!({ "contentText": "", "borderWidth": "0 0 0 2px", "borderStyle": "solid", "borderColor": "red", "margin": "0 4px" }));
        assert_eq!(bar.content_text.as_deref(), Some(""));
        assert_eq!(bar.layout(10., 6.).advance(), 4. + 2. + 4.);
        // `display: inline-block` comes with a `width` option, not with a `width` appended to `textDecoration`.
        assert_eq!(content(json!({ "contentText": "ab", "width": "5ch" })).layout(10., 6.).width, 30.);
        assert_eq!(content(json!({ "contentText": "ab", "textDecoration": "none; width: 5ch" })).layout(10., 6.).width, 12.);
    }

    /// The range's `textDecoration` goes into the inline class rule as it is, before `color` and `opacity`.
    #[test]
    fn declarations_appended_to_a_ranges_text_decoration_style_its_text() {
        let style = DecorationStyle::from_options(&json!({ "fontWeight": "300", "textDecoration": "none; font-weight: bold; opacity: 0.5; color: red", "color": "blue" }), true);
        assert_eq!((style.text_decoration.as_deref(), style.font_weight.as_deref(), style.opacity), (Some("none"), Some("bold"), Some(0.5)));
        assert_eq!(style.color, Some(CssValue::Css("blue".into())));
        assert_eq!(DecorationStyle::from_options(&json!({ "opacity": "0.8", "textDecoration": "underline; opacity: 0.5" }), true).opacity, Some(0.8));
    }

    /// A side's shorthand without a color keeps the stroke's color instead of making every side `currentColor`.
    #[test]
    fn a_sides_shorthand_without_a_color_keeps_the_strokes() {
        let kind = DecorationType::new(&json!({ "after": { "contentText": "x", "textDecoration": "none; border: 1px solid red; border-left: 3px solid" } }), 0);
        let style = ContentStyle::resolve(kind.style(false).after.as_ref().unwrap().declarations.iter());
        assert_eq!(style.border, Stroke { widths: [1., 1., 1., 3.], styles: ["solid"; 4], color: Some(CssValue::Css("red".into())) });
    }

    /// Only the properties a content box reads are kept, and a decoration's options without a theme object are
    /// stored once for both theme kinds.
    #[test]
    fn render_options_keep_what_is_read_once() {
        let options = |render_options: Value| decorations_from_options("k", &json!([{ "range": { "startLineNumber": 1, "startColumn": 1, "endLineNumber": 1, "endColumn": 1 }, "renderOptions": render_options }])).remove(0).render_options.unwrap();
        let own = options(json!({ "before": { "contentText": "a", "textDecoration": "none; display: inline-block; vertical-align: top; overflow: hidden; width: 2ch" } }));
        assert!(own.dark.is_none());
        let properties: Vec<_> = own.attachment(true, 0).unwrap().declarations.iter().map(|declaration| declaration.property).collect();
        assert_eq!(properties, ["content", "text-decoration", "display", "width"]);
        let themed = options(json!({ "before": { "contentText": "a" }, "dark": { "before": { "color": "red" } } }));
        assert_eq!(themed.attachment(true, 0).unwrap().declarations.len(), 2);
        assert_eq!(themed.attachment(false, 0).unwrap().declarations.len(), 1);
    }

    #[test]
    fn important_colors_win_over_the_text_decorations_own() {
        let kind = DecorationType::new(&json!({ "after": { "color": "red", "textDecoration": "none; color: blue" } }), 0);
        assert_eq!(ContentStyle::resolve(kind.style(false).after.as_ref().unwrap().declarations.iter()).color, Some(CssValue::Css("red".into())));
    }

    #[test]
    fn ranges_become_zero_based_positions() {
        let fast = decorations_from_numbers("k", &json!([1, 1, 2, 5, 3, 2, 3, 4]));
        assert_eq!((fast[1].start, fast[1].end), (Position::new(2, 1), Position::new(2, 3)));
        assert_eq!(decorations_from_numbers("k", &json!([0, 5, 1, 3]))[0].start, Position::default());
        let options = decorations_from_options("k", &json!([{ "range": { "startLineNumber": 4, "startColumn": 1, "endLineNumber": 4, "endColumn": 7 }, "renderOptions": { "after": { "contentText": "x" } } }]));
        assert_eq!(options[0].start, Position::new(3, 0));
        assert!(options[0].render_options.is_some());
        assert_eq!(DecorationType::new(&json!({ "rangeBehavior": 1 }), 0).stickiness, Stickiness::NeverGrowsWhenTypingAtEdges);
    }

    /// The decoration's own rule ties with its type's `.vs-dark` rule and comes earlier in the sheet.
    #[test]
    fn the_types_themed_rule_wins_over_the_decorations_own_unthemed_one() {
        let kind = DecorationType::new(&json!({ "after": { "contentText": "x", "color": "green" }, "dark": { "after": { "color": "red" } } }), 0);
        let own = |render_options: Value| decorations_from_options("k", &json!([{ "range": { "startLineNumber": 1, "startColumn": 1, "endLineNumber": 1, "endColumn": 1 }, "renderOptions": render_options }])).remove(0).render_options.unwrap();
        let blue = own(json!({ "after": { "color": "blue" } }));
        let color = |dark: bool, own: &InstanceRenderOptions| ContentStyle::cascade(kind.style(dark).after.as_ref(), own.attachment(dark, 1)).color;
        assert_eq!(color(true, &blue), Some(CssValue::Css("red".into())));
        assert_eq!(color(false, &blue), Some(CssValue::Css("blue".into())));
        assert_eq!(color(true, &own(json!({ "dark": { "after": { "color": "blue" } } }))), Some(CssValue::Css("blue".into())));
    }

    #[test]
    fn a_no_break_space_does_not_collapse() {
        let style = ContentStyle { content_text: Some("\u{a0}\u{a0}a  b".into()), ..ContentStyle::default() };
        assert_eq!(style.text(), "\u{a0}\u{a0}a b");
    }

    #[test]
    fn a_line_box_drops_the_collapsible_spaces_at_its_edges() {
        let trimmed = |text: &str, start: bool, end: bool| {
            let mut style = ContentStyle { content_text: Some(text.into()), ..ContentStyle::default() };
            style.trim_collapsible(start, end);
            style.text().into_owned()
        };
        assert_eq!((trimmed("  x  ", true, false), trimmed("  x  ", false, true), trimmed("\u{a0}x ", true, true)), ("x ".to_string(), " x".to_string(), "\u{a0}x".to_string()));
    }

    #[test]
    fn current_color_strokes_take_the_text_color() {
        assert_eq!(DecorationStyle::from_options(&json!({ "border": "1px solid currentColor" }), true).border.color, None);
        assert_eq!(DecorationStyle::from_options(&json!({ "border": "1px solid red", "borderColor": "currentcolor" }), true).border.color, None);
    }

    /// An extension's lengths, sizes and opacities stay finite and in range.
    #[test]
    fn out_of_range_css_values_are_dropped() {
        assert_eq!(CssLength::parse("1111111111111111111111111111111111111111ch"), None);
        let style = |css: &str| ContentStyle::resolve(DecorationType::new(&json!({ "after": { "contentText": "ab", "textDecoration": css } }), 0).style(false).after.as_ref().unwrap().declarations.iter());
        assert_eq!(style("none; font-size: -2em").layout(10., 6.).font_size, 10.);
        assert_eq!(style("none; font-size: 5000em").layout(10., 6.).font_size, 80.);
        assert_eq!(style("none; opacity: NaN").opacity, None);
        assert_eq!(style("none; opacity: 3").opacity, Some(1.));
        assert_eq!(style("none; box-shadow: inset 2px 0 rgba(63, 185, 80, 0.4)").inset_shadow, Some((CssLength::Px(2.), CssLength::Px(0.), CssValue::Css("rgba(63, 185, 80, 0.4)".into()))));
    }

    /// intervalTree.ts `nodeAcceptEdit`: what each stickiness does with typing at either edge of `1..3`, and a
    /// replace that keeps the markers within its common length.
    #[test]
    fn decorations_track_edits_as_their_stickiness_says() {
        let at = |column: usize| Position::new(0, column);
        let typed = |stickiness: Stickiness, column: usize| {
            let mut decoration = TextDecoration { stickiness, ..TextDecoration::new("k", at(1), at(3)) };
            decoration.track(at(column), at(column), at(column + 1));
            (decoration.start.column, decoration.end.column)
        };
        assert_eq!((typed(Stickiness::AlwaysGrowsWhenTypingAtEdges, 1), typed(Stickiness::AlwaysGrowsWhenTypingAtEdges, 3)), ((1, 4), (1, 4)));
        assert_eq!((typed(Stickiness::NeverGrowsWhenTypingAtEdges, 1), typed(Stickiness::NeverGrowsWhenTypingAtEdges, 3)), ((2, 4), (1, 3)));
        assert_eq!((typed(Stickiness::GrowsOnlyWhenTypingBefore, 1), typed(Stickiness::GrowsOnlyWhenTypingBefore, 3)), ((1, 4), (1, 3)));
        assert_eq!((typed(Stickiness::GrowsOnlyWhenTypingAfter, 1), typed(Stickiness::GrowsOnlyWhenTypingAfter, 3)), ((2, 4), (1, 4)));
        // `foo` replaced by `fooBar`: the decoration on its `o` stays.
        let mut decoration = TextDecoration::new("k", at(1), at(2));
        decoration.track(at(0), at(3), at(6));
        assert_eq!((decoration.start, decoration.end), (at(1), at(2)));
        // `abc` replaced by `x`: a marker past the common length goes to the end of the inserted text.
        let mut decoration = TextDecoration::new("k", at(2), at(3));
        decoration.track(at(0), at(3), at(1));
        assert_eq!((decoration.start, decoration.end), (at(1), at(1)));
    }

    /// Extensions such as GitLens pass JS `Number.MAX_VALUE` (`f64::MAX`) for end-of-line columns; non-negative
    /// finite floats saturate to `usize::MAX` instead of dropping the decoration, while negative and non-number
    /// values are still rejected.
    #[test]
    fn large_float_range_coordinates_saturate_instead_of_dropping() {
        let options = decorations_from_options(
            "k",
            &json!([
                { "range": { "startLineNumber": 2, "startColumn": f64::MAX, "endLineNumber": 2, "endColumn": f64::MAX } },
                { "range": { "startLineNumber": 1, "startColumn": -1, "endLineNumber": 1, "endColumn": 2 } },
                { "range": { "startLineNumber": 1, "startColumn": "bad", "endLineNumber": 1, "endColumn": 2 } },
            ]),
        );
        assert_eq!(options.len(), 1);
        assert_eq!((options[0].start, options[0].end), (Position::new(1, usize::MAX - 1), Position::new(1, usize::MAX - 1)));

        let fast = decorations_from_numbers("k", &json!([2, f64::MAX, 2, f64::MAX]));
        assert_eq!(fast.len(), 1);
        assert_eq!((fast[0].start, fast[0].end), (Position::new(1, usize::MAX - 1), Position::new(1, usize::MAX - 1)));
    }
}
