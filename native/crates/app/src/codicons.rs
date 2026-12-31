use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use gpui::{Svg, svg};

/// codicons.ts: the icons the workbench registers as another codicon's glyph, by its id or by its code point
/// (`register('drop-down-button', 0xeab4)`, chevron-down's; mapping.json lists none of these).
const DERIVED: [(&str, &str); 24] = [
    ("drop-down-button", "chevron-down"),
    ("symbol-customcolor", "symbol-color"),
    ("workspace-unspecified", "workspace-unknown"),
    ("git-fetch", "repo-fetch"),
    ("lightbulb-sparkle-autofix", "lightbulb-sparkle"),
    ("debug-breakpoint-pending", "issue-draft"),
    ("dialog-error", "error"),
    ("dialog-warning", "warning"),
    ("dialog-info", "info"),
    ("dialog-close", "close"),
    ("tree-item-expanded", "chevron-down"),
    ("tree-filter-on-type-on", "list-filter"),
    ("tree-filter-on-type-off", "list-selection"),
    ("tree-filter-clear", "close"),
    ("tree-item-loading", "loading"),
    ("menu-selection", "check"),
    ("menu-submenu", "chevron-right"),
    ("menubar-more", "more"),
    ("scrollbar-button-left", "triangle-left"),
    ("scrollbar-button-right", "triangle-right"),
    ("scrollbar-button-up", "triangle-up"),
    ("scrollbar-button-down", "triangle-down"),
    ("toolbar-more", "more"),
    ("quick-input-back", "arrow-left"),
];

/// KnoxCoder's icons, the font of 2.x: icons of Lucide at the code points of the codicons.
static KNOX_FONT: &[u8] = include_bytes!("codicons/lucide.ttf");

/// mapping.json, which lists the names of each code point.
struct Library {
    /// codiconsLibrary.ts registers aliases (`plus`, `gist-new`) under the code point of another icon, and src/icons
    /// ships one file per code point: the file of each name that has none.
    files: HashMap<String, String>,
    characters: HashMap<String, char>,
}

const ICONS: &str = "node_modules/@vscode/codicons/src/icons";

fn library(app_root: &Path) -> &'static Library {
    static LIBRARY: OnceLock<Library> = OnceLock::new();
    LIBRARY.get_or_init(|| read_library(&app_root.join("node_modules/@vscode/codicons/src/template/mapping.json"), &app_root.join(ICONS)))
}

/// The icon by the name of its file.
fn file_name<'a>(app_root: &Path, name: &'a str) -> &'a str {
    let name = DERIVED.iter().find(|(derived, _)| *derived == name).map_or(name, |(_, glyph)| glyph);
    library(app_root).files.get(name).map_or(name, String::as_str)
}

/// VS Code's SVG for a codicon name.
pub fn svg_path(app_root: &Path, name: &str) -> PathBuf {
    app_root.join(ICONS).join(format!("{}.svg", file_name(app_root, name)))
}

/// The SVG that KnoxCoder draws for a codicon name: None for an icon that its font lacks.
pub fn knox_svg(app_root: &Path, name: &str) -> Option<Arc<[u8]>> {
    type Drawn = HashMap<String, Option<Arc<[u8]>>>;
    static DRAWN: LazyLock<Mutex<Drawn>> = LazyLock::new(Mutex::default);
    static FACE: LazyLock<ttf_parser::Face> = LazyLock::new(|| ttf_parser::Face::parse(KNOX_FONT, 0).expect("the icon font is a font"));
    let name = file_name(app_root, name);
    let mut drawn = DRAWN.lock().unwrap();
    if let Some(svg) = drawn.get(name) {
        return svg.clone();
    }
    let svg = library(app_root).characters.get(name).and_then(|character| {
        let (outline, em) = crate::file_icons::glyph_outline(&FACE, *character)?;
        // A glyph stands on the baseline and reaches to the ascender, which is the square of the font. codicon.css
        // centers the few that are narrower.
        let left = (f32::from(FACE.units_per_em()) - f32::from(FACE.glyph_hor_advance(FACE.glyph_index(*character)?)?)) / 2.;
        let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 {em} {em}" fill="currentColor"><path transform="matrix(1 0 0 -1 {left} {em})" d="{outline}"/></svg>"#);
        Some(Arc::from(svg.into_bytes()))
    });
    drawn.insert(name.into(), svg.clone());
    svg
}

/// The icon of a codicon name: KnoxCoder's, or VS Code's for one that is newer than the font.
pub fn icon(app_root: &Path, name: &str) -> Svg {
    match knox_svg(app_root, name) {
        Some(data) => svg().data(&data),
        None => svg().external_path(svg_path(app_root, name).to_string_lossy().into_owned()),
    }
}

/// [`icon`] as the text of its SVG, for a web page.
pub fn svg_text(app_root: &Path, name: &str) -> String {
    match knox_svg(app_root, name) {
        Some(data) => String::from_utf8_lossy(&data).into_owned(),
        None => std::fs::read_to_string(svg_path(app_root, name)).unwrap_or_default(),
    }
}

// A null default denotes a built-in font glyph. Borrow the names from the embedded registry.
static REGISTRY: LazyLock<HashMap<&str, Option<&str>>> = LazyLock::new(|| serde_json::from_str(include_str!("icon_registry.json")).expect("icon_registry.json is a map of ids"));

pub fn is_registered(id: &str) -> bool {
    REGISTRY.contains_key(id)
}

/// iconRegistry.ts `_resolveIconDefinition`'s walk: `id`, then each registered default after it, ending at a codicon
/// with a font character. The defaults come from port/tools/generate/gen-icon-registry.ts. A ThemeIcon id's `~modifier`
/// (`sync~spin`) is a CSS class of its own upstream, not part of the glyph's id.
pub fn icon_ids(id: &str) -> Vec<&str> {
    let mut ids = vec![id.split_once('~').map_or(id, |(id, _)| id)];
    while let Some(&Some(default)) = REGISTRY.get(*ids.last().expect("starts with id")) {
        ids.push(default);
    }
    ids
}

fn read_library(mapping: &Path, icons: &Path) -> Library {
    let mut library = Library { files: HashMap::new(), characters: HashMap::new() };
    let Ok(text) = std::fs::read_to_string(mapping) else { return library };
    let groups: HashMap<u32, Vec<String>> = serde_json::from_str(&text).expect("codicons mapping.json is a map of code points to names");
    for (code_point, names) in groups {
        library.characters.extend(names.iter().cloned().zip(std::iter::repeat(char::from_u32(code_point).expect("a code point is a character"))));
        let Some(file) = names.iter().find(|name| icons.join(format!("{name}.svg")).exists()) else { continue };
        for name in &names {
            if name != file {
                library.files.insert(name.clone(), file.clone());
            }
        }
    }
    library
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_alias_resolves_to_the_file_of_its_code_point() {
        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        assert!(super::svg_path(&app_root, "plus").ends_with("add.svg"));
        assert!(super::svg_path(&app_root, "gear").ends_with("gear.svg"));
        assert!(super::svg_path(&app_root, "git-fetch").ends_with("repo-fetch.svg"));
        assert!(super::svg_path(&app_root, "toolbar-more").ends_with("ellipsis.svg"));
    }

    /// The font of 2.x has all icons but these, which are newer than it.
    #[test]
    fn the_icons_are_those_of_knoxcoder() {
        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        let face = ttf_parser::Face::parse(super::KNOX_FONT, 0).unwrap();
        assert_eq!((face.ascender(), face.descender()), (i16::try_from(face.units_per_em()).unwrap(), 0));
        let library = super::library(&app_root);
        let mut missing: Vec<&str> = library.characters.iter().filter(|(_, character)| face.glyph_index(**character).is_none()).map(|(name, _)| name.as_str()).collect();
        missing.sort_unstable();
        assert_eq!(missing, [
            "book-compact", "compare", "copilot-dot", "copilot-dot-compact", "git-branch-checkout", "gripper-corner",
            "layout-density-compact", "layout-density-default", "mcp-compact", "metered-connection", "mic-off", "mic-off-compact",
            "report-question", "terminal-secure-compact", "thinking-compact", "tools-compact", "trophy",
        ]);
        let width = |name: &str| face.glyph_index(library.characters[name]).and_then(|glyph| face.glyph_hor_advance(glyph));
        assert!(library.characters.keys().filter(|name| !missing.contains(&name.as_str())).all(|name| matches!(width(name), Some(288 | 300))));
        assert_eq!((face.units_per_em(), width("add"), width("output")), (300, Some(300), Some(288)));
        let left = |name: &str| String::from_utf8_lossy(&super::knox_svg(&app_root, name).unwrap()).split_once("matrix(1 0 0 -1 ").unwrap().1.split_once(' ').unwrap().0.to_owned();
        assert_eq!((left("add"), left("output")), ("0".into(), "6".into()));

        let add = super::knox_svg(&app_root, "plus").unwrap();
        assert!(String::from_utf8_lossy(&add).contains("<path") && std::sync::Arc::ptr_eq(&add, &super::knox_svg(&app_root, "add").unwrap()));
        assert_eq!(super::knox_svg(&app_root, "git-branch-checkout"), None);
        assert!(super::svg_text(&app_root, "git-branch-checkout").contains("<svg"));
    }

    #[test]
    fn a_registered_icon_resolves_through_its_defaults() {
        assert_eq!(super::icon_ids("explorer-view-icon"), ["explorer-view-icon", "files"]);
        assert_eq!(super::icon_ids("folding-manual-collapsed"), ["folding-manual-collapsed", "folding-collapsed", "chevron-right"]);
        assert_eq!(super::icon_ids("gear"), ["gear"]);
        assert_eq!(super::icon_ids("debug-start"), ["debug-start"]);
        assert_eq!(super::icon_ids("sync~spin"), ["sync"]);
    }

    /// Every codicon and registered icon upstream knows draws the SVG of the code point codicon.css gives it, as
    /// `Workbench::turned_icon` resolves it. Extension `$(id)`s go the same way; an unregistered one (copilot's
    /// `$(symbol)`) has no glyph upstream either.
    #[test]
    fn every_icon_id_draws_the_svg_of_its_code_point() {
        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        let mut code_points = std::collections::BTreeMap::new();
        let register = regex::Regex::new(r"register\('([\w-]+)', (?:0x([0-9a-fA-F]+)|'([\w-]+)')\)").unwrap();
        for file in ["src/vs/base/common/codiconsLibrary.ts", "src/vs/base/common/codicons.ts"] {
            let source = std::fs::read_to_string(app_root.join(file)).unwrap();
            for captures in register.captures_iter(&source) {
                let code_point = match (captures.get(2), captures.get(3)) {
                    (Some(hex), _) => u32::from_str_radix(hex.as_str(), 16).unwrap(),
                    (_, Some(alias)) => code_points[alias.as_str()],
                    _ => unreachable!(),
                };
                code_points.insert(captures[1].to_owned(), code_point);
            }
        }
        assert!(code_points.keys().all(|id| super::is_registered(id)));
        let mapping: std::collections::HashMap<u32, Vec<String>> =
            serde_json::from_str(&std::fs::read_to_string(app_root.join("node_modules/@vscode/codicons/src/template/mapping.json")).unwrap()).unwrap();
        let mut wrong = Vec::new();
        for &id in super::REGISTRY.keys() {
            let codicon = *super::icon_ids(id).last().unwrap();
            let path = super::svg_path(&app_root, crate::symbol_icons::svg_name(codicon));
            let file = path.file_stem().unwrap().to_string_lossy().into_owned();
            if !path.exists() || !mapping[&code_points[codicon]].contains(&file) {
                wrong.push(format!("{id}: {file}"));
            }
        }
        assert!(code_points.len() > 600, "{} codicons", code_points.len());
        assert_eq!(wrong, Vec::<String>::new());
    }
}
