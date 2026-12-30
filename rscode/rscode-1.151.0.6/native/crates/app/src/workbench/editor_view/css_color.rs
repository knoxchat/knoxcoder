//! The CSS colors an extension's decoration render options may give, which upstream hands to the browser as CSS
//! text: hex, `rgb()`/`rgba()` and `hsl()`/`hsla()` in the comma and the space syntax, the named colors and
//! `transparent`. `var(--vscode-*)` needs the theme and is read by `Workbench::text_decoration_color`.

use gpui::Rgba;

use crate::theme::{from_hsla, parse_hex};

pub(super) fn css_color(css: &str) -> Option<Rgba> {
    let css = css.trim();
    if css.starts_with('#') {
        return parse_hex(css);
    }
    let lower = css.to_ascii_lowercase();
    if let Some((function, arguments)) = lower.strip_suffix(')').and_then(|css| css.split_once('(')) {
        let (channels, alpha) = arguments_of(arguments)?;
        let alpha = match alpha {
            Some(alpha) => number(alpha, 1.)?.clamp(0., 1.),
            None => 1.,
        };
        return match (function.trim(), &channels[..]) {
            ("rgb" | "rgba", [r, g, b]) => Some(Rgba { r: number(r, 255.)?.clamp(0., 255.) / 255., g: number(g, 255.)?.clamp(0., 255.) / 255., b: number(b, 255.)?.clamp(0., 255.) / 255., a: alpha }),
            ("hsl" | "hsla", [h, s, l]) => Some(from_hsla(hue(h)? as f64, percent(s)? as f64, percent(l)? as f64, alpha as f64)),
            _ => None,
        };
    }
    if lower == "transparent" {
        return Some(Rgba { r: 0., g: 0., b: 0., a: 0. });
    }
    let index = NAMED_COLORS.binary_search_by_key(&lower.as_str(), |(name, _)| name).ok()?;
    let rgb = NAMED_COLORS[index].1;
    Some(Rgba { r: (rgb >> 16) as f32 / 255., g: ((rgb >> 8) & 0xff) as f32 / 255., b: (rgb & 0xff) as f32 / 255., a: 1. })
}

/// The three channels and the alpha of `1, 2, 3, 0.5`, `1 2 3 / 50%` or `1 2 3`.
fn arguments_of(arguments: &str) -> Option<(Vec<&str>, Option<&str>)> {
    let (channels, alpha) = match arguments.split_once('/') {
        Some((channels, alpha)) => (channels, Some(alpha.trim())),
        None => (arguments, None),
    };
    let mut channels: Vec<&str> = if channels.contains(',') { channels.split(',').map(str::trim).collect() } else { channels.split_whitespace().collect() };
    if alpha.is_none() && channels.len() == 4 {
        let alpha = channels.pop();
        return Some((channels, alpha));
    }
    (channels.len() == 3).then_some((channels, alpha))
}

/// A number, a percentage being of `whole`.
fn number(value: &str, whole: f32) -> Option<f32> {
    let number = match value.strip_suffix('%') {
        Some(percent) => percent.trim().parse::<f32>().ok()? / 100. * whole,
        None => value.trim().parse().ok()?,
    };
    number.is_finite().then_some(number)
}

fn percent(value: &str) -> Option<f32> {
    let value = value.strip_suffix('%').unwrap_or(value);
    Some((value.trim().parse::<f32>().ok().filter(|value| value.is_finite())? / 100.).clamp(0., 1.))
}

/// A hue in degrees, from `deg`, `turn`, `rad`, `grad` or a plain number.
fn hue(value: &str) -> Option<f32> {
    let (number, factor) = [("deg", 1.), ("grad", 0.9), ("rad", 180. / std::f32::consts::PI), ("turn", 360.)].iter().find_map(|(unit, factor)| value.strip_suffix(unit).map(|number| (number, *factor))).unwrap_or((value, 1.));
    Some((number.trim().parse::<f32>().ok().filter(|number| number.is_finite())? * factor).rem_euclid(360.))
}

/// CSS Color Module Level 4 named colors, sorted by name.
const NAMED_COLORS: [(&str, u32); 148] = [
    ("aliceblue", 0xf0f8ff),
    ("antiquewhite", 0xfaebd7),
    ("aqua", 0x00ffff),
    ("aquamarine", 0x7fffd4),
    ("azure", 0xf0ffff),
    ("beige", 0xf5f5dc),
    ("bisque", 0xffe4c4),
    ("black", 0x000000),
    ("blanchedalmond", 0xffebcd),
    ("blue", 0x0000ff),
    ("blueviolet", 0x8a2be2),
    ("brown", 0xa52a2a),
    ("burlywood", 0xdeb887),
    ("cadetblue", 0x5f9ea0),
    ("chartreuse", 0x7fff00),
    ("chocolate", 0xd2691e),
    ("coral", 0xff7f50),
    ("cornflowerblue", 0x6495ed),
    ("cornsilk", 0xfff8dc),
    ("crimson", 0xdc143c),
    ("cyan", 0x00ffff),
    ("darkblue", 0x00008b),
    ("darkcyan", 0x008b8b),
    ("darkgoldenrod", 0xb8860b),
    ("darkgray", 0xa9a9a9),
    ("darkgreen", 0x006400),
    ("darkgrey", 0xa9a9a9),
    ("darkkhaki", 0xbdb76b),
    ("darkmagenta", 0x8b008b),
    ("darkolivegreen", 0x556b2f),
    ("darkorange", 0xff8c00),
    ("darkorchid", 0x9932cc),
    ("darkred", 0x8b0000),
    ("darksalmon", 0xe9967a),
    ("darkseagreen", 0x8fbc8f),
    ("darkslateblue", 0x483d8b),
    ("darkslategray", 0x2f4f4f),
    ("darkslategrey", 0x2f4f4f),
    ("darkturquoise", 0x00ced1),
    ("darkviolet", 0x9400d3),
    ("deeppink", 0xff1493),
    ("deepskyblue", 0x00bfff),
    ("dimgray", 0x696969),
    ("dimgrey", 0x696969),
    ("dodgerblue", 0x1e90ff),
    ("firebrick", 0xb22222),
    ("floralwhite", 0xfffaf0),
    ("forestgreen", 0x228b22),
    ("fuchsia", 0xff00ff),
    ("gainsboro", 0xdcdcdc),
    ("ghostwhite", 0xf8f8ff),
    ("gold", 0xffd700),
    ("goldenrod", 0xdaa520),
    ("gray", 0x808080),
    ("green", 0x008000),
    ("greenyellow", 0xadff2f),
    ("grey", 0x808080),
    ("honeydew", 0xf0fff0),
    ("hotpink", 0xff69b4),
    ("indianred", 0xcd5c5c),
    ("indigo", 0x4b0082),
    ("ivory", 0xfffff0),
    ("khaki", 0xf0e68c),
    ("lavender", 0xe6e6fa),
    ("lavenderblush", 0xfff0f5),
    ("lawngreen", 0x7cfc00),
    ("lemonchiffon", 0xfffacd),
    ("lightblue", 0xadd8e6),
    ("lightcoral", 0xf08080),
    ("lightcyan", 0xe0ffff),
    ("lightgoldenrodyellow", 0xfafad2),
    ("lightgray", 0xd3d3d3),
    ("lightgreen", 0x90ee90),
    ("lightgrey", 0xd3d3d3),
    ("lightpink", 0xffb6c1),
    ("lightsalmon", 0xffa07a),
    ("lightseagreen", 0x20b2aa),
    ("lightskyblue", 0x87cefa),
    ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899),
    ("lightsteelblue", 0xb0c4de),
    ("lightyellow", 0xffffe0),
    ("lime", 0x00ff00),
    ("limegreen", 0x32cd32),
    ("linen", 0xfaf0e6),
    ("magenta", 0xff00ff),
    ("maroon", 0x800000),
    ("mediumaquamarine", 0x66cdaa),
    ("mediumblue", 0x0000cd),
    ("mediumorchid", 0xba55d3),
    ("mediumpurple", 0x9370db),
    ("mediumseagreen", 0x3cb371),
    ("mediumslateblue", 0x7b68ee),
    ("mediumspringgreen", 0x00fa9a),
    ("mediumturquoise", 0x48d1cc),
    ("mediumvioletred", 0xc71585),
    ("midnightblue", 0x191970),
    ("mintcream", 0xf5fffa),
    ("mistyrose", 0xffe4e1),
    ("moccasin", 0xffe4b5),
    ("navajowhite", 0xffdead),
    ("navy", 0x000080),
    ("oldlace", 0xfdf5e6),
    ("olive", 0x808000),
    ("olivedrab", 0x6b8e23),
    ("orange", 0xffa500),
    ("orangered", 0xff4500),
    ("orchid", 0xda70d6),
    ("palegoldenrod", 0xeee8aa),
    ("palegreen", 0x98fb98),
    ("paleturquoise", 0xafeeee),
    ("palevioletred", 0xdb7093),
    ("papayawhip", 0xffefd5),
    ("peachpuff", 0xffdab9),
    ("peru", 0xcd853f),
    ("pink", 0xffc0cb),
    ("plum", 0xdda0dd),
    ("powderblue", 0xb0e0e6),
    ("purple", 0x800080),
    ("rebeccapurple", 0x663399),
    ("red", 0xff0000),
    ("rosybrown", 0xbc8f8f),
    ("royalblue", 0x4169e1),
    ("saddlebrown", 0x8b4513),
    ("salmon", 0xfa8072),
    ("sandybrown", 0xf4a460),
    ("seagreen", 0x2e8b57),
    ("seashell", 0xfff5ee),
    ("sienna", 0xa0522d),
    ("silver", 0xc0c0c0),
    ("skyblue", 0x87ceeb),
    ("slateblue", 0x6a5acd),
    ("slategray", 0x708090),
    ("slategrey", 0x708090),
    ("snow", 0xfffafa),
    ("springgreen", 0x00ff7f),
    ("steelblue", 0x4682b4),
    ("tan", 0xd2b48c),
    ("teal", 0x008080),
    ("thistle", 0xd8bfd8),
    ("tomato", 0xff6347),
    ("turquoise", 0x40e0d0),
    ("violet", 0xee82ee),
    ("wheat", 0xf5deb3),
    ("white", 0xffffff),
    ("whitesmoke", 0xf5f5f5),
    ("yellow", 0xffff00),
    ("yellowgreen", 0x9acd32),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_colors_parse() {
        assert_eq!(css_color("rgba(255, 0, 0, 0.5)").unwrap().a, 0.5);
        assert_eq!(css_color("#00ff00").unwrap().g, 1.);
        assert_eq!(css_color("transparent").unwrap().a, 0.);
        assert!(NAMED_COLORS.is_sorted_by_key(|(name, _)| *name));
        assert_eq!(css_color("Gold"), Some(Rgba { r: 1., g: 215. / 255., b: 0., a: 1. }));
        let green = css_color("rgb(63 185 80 / 40%)").unwrap();
        assert_eq!((green.g, green.a), (185. / 255., 0.4));
        // hsl(280, 60%, 40%) is #7a29a3.
        assert_eq!(css_color("hsl(280, 60%, 40%)"), parse_hex("#7a29a3"));
        assert_eq!(css_color("hsla(280deg 60% 40% / 0.5)").unwrap().a, 0.5);
        assert!(css_color("var(--vscode-editor-background)").is_none());
        assert!(css_color("notacolor").is_none());
        assert!(css_color("rgb(nan, 0, 0)").is_none() && css_color("hsl(inf, 0%, 0%)").is_none() && css_color("rgb(0 0 0 / nan)").is_none());
    }
}
