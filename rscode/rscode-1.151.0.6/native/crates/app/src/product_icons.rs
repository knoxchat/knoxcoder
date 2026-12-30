//! The product icon theme (productIconThemeData.ts): an extension's `productIconThemes` contribution maps icon ids
//! to glyphs of its icon fonts. GPUI's text system cannot load icon fonts (no 'm' glyph), so each glyph is read with
//! ttf-parser and drawn as an SVG path, sized and placed as the `.codicon` glyph of `font-size` and `line-height: 1`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use anyhow::Context as _;
use exthost::scan::ScannedExtension;
use serde_json::Value;

use crate::file_icons::{font_character, glyph_outline};

/// `ThemeSettingDefaults.PRODUCT_ICON_THEME`: the codicons, no contributed theme.
pub const DEFAULT_PRODUCT_ICON_THEME: &str = "Default";

/// A `contributes.productIconThemes` entry: its settings id, label and description.
pub struct ProductIconThemeEntry {
    pub settings_id: String,
    pub label: String,
    pub description: Option<String>,
}

/// `contributes.productIconThemes` of every extension; an entry without an id or a path is skipped.
pub fn product_icon_themes(extensions: &[ScannedExtension]) -> Vec<ProductIconThemeEntry> {
    let mut entries = Vec::new();
    for extension in extensions {
        for theme in extension.description["contributes"]["productIconThemes"].as_array().into_iter().flatten() {
            let (Some(id), Some(path)) = (theme["id"].as_str(), theme["path"].as_str()) else { continue };
            let label = theme["label"].as_str().map_or_else(|| path.rsplit('/').next().unwrap_or(path).to_string(), str::to_string);
            entries.push(ProductIconThemeEntry { settings_id: id.to_string(), label, description: theme["description"].as_str().map(str::to_owned) });
        }
    }
    entries
}

struct Glyph {
    // Bound the cache to the two Activity Bar sizes. Theme changes drop the glyphs.
    compact: OnceLock<Arc<[u8]>>,
    activity: OnceLock<Arc<[u8]>>,
    outline: String,
    units_per_em: f32,
    ascender: f32,
    descender: f32,
    advance: f32,
}

impl Glyph {
    fn from_face(face: &ttf_parser::Face, character: char) -> Option<Self> {
        let (outline, units_per_em) = glyph_outline(face, character)?;
        let advance = face.glyph_index(character).and_then(|glyph| face.glyph_hor_advance(glyph)).map_or(units_per_em, f32::from);
        Some(Glyph { compact: OnceLock::new(), activity: OnceLock::new(), outline, units_per_em, ascender: f32::from(face.ascender()), descender: f32::from(face.descender()), advance })
    }

    fn svg(&self, size: f32) -> Arc<[u8]> {
        let render = || Arc::from(self.render_svg(size).into_bytes());
        match size {
            16. => self.compact.get_or_init(render).clone(),
            24. => self.activity.get_or_init(render).clone(),
            _ => render(),
        }
    }

    fn render_svg(&self, size: f32) -> String {
        let scale = size / self.units_per_em;
        let x = (size - self.advance * scale) / 2.;
        let baseline = (size - (self.ascender - self.descender) * scale) / 2. + self.ascender * scale;
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 {size} {size}"><path transform="translate({x} {baseline}) scale({scale} -{scale})" d="{}"/></svg>"#,
            self.outline
        )
    }
}

pub struct ProductIconTheme {
    /// The theme's id in `contributes.productIconThemes`, its `workbench.productIconTheme` value.
    pub settings_id: String,
    glyphs: HashMap<String, Glyph>,
}

impl ProductIconTheme {
    /// `_loadProductIconThemeDocument`: the fonts with a valid id and source, then each icon definition whose font
    /// (its `fontId`, else the first font) loaded and has the glyph. Invalid parts are skipped as upstream warns.
    pub fn load(extensions: &[ScannedExtension], settings_id: &str) -> anyhow::Result<Self> {
        let (extension, path) = extensions
            .iter()
            .find_map(|extension| {
                let themes = extension.description["contributes"]["productIconThemes"].as_array()?;
                let theme = themes.iter().find(|theme| theme["id"] == settings_id)?;
                Some((extension, theme["path"].as_str()?))
            })
            .with_context(|| format!("no product icon theme {settings_id}"))?;
        let document_path = extension.location.join(path);
        let document: Value = serde_json::from_str(&crate::theme::strip_jsonc(&std::fs::read_to_string(&document_path)?))?;
        let folder = document_path.parent().expect("a theme file has a folder");
        let fonts = document["fonts"].as_array().context("product icon theme without fonts")?;
        let primary_font_id = fonts.first().and_then(|font| font["id"].as_str()).context("product icon theme without fonts")?;
        let mut faces: HashMap<&str, Vec<u8>> = HashMap::new();
        for font in fonts {
            let Some(id) = font["id"].as_str().filter(|id| is_font_id(id)) else { continue };
            // The first source the font loads from, as the browser's @font-face falls back through `src`.
            let data = font["src"].as_array().into_iter().flatten().find_map(|source| {
                let data = std::fs::read(folder.join(source["path"].as_str()?)).ok()?;
                decompress_font(source["format"].as_str()?, data)
            });
            if let Some(data) = data {
                faces.insert(id, data);
            }
        }
        let faces: HashMap<&str, ttf_parser::Face> = faces.iter().filter_map(|(id, data)| Some((*id, ttf_parser::Face::parse(data, 0).ok()?))).collect();
        let mut glyphs = HashMap::new();
        for (icon_id, definition) in document["iconDefinitions"].as_object().into_iter().flatten() {
            let Some(character) = definition["fontCharacter"].as_str().and_then(font_character) else { continue };
            let font_id = definition["fontId"].as_str().unwrap_or(primary_font_id);
            let Some(face) = faces.get(font_id) else { continue };
            let Some(glyph) = Glyph::from_face(face, character) else { continue };
            glyphs.insert(icon_id.clone(), glyph);
        }
        Ok(ProductIconTheme { settings_id: settings_id.to_string(), glyphs })
    }

    /// The SVG of the first of `ids` the theme defines (`_resolveIconDefinition`: an icon, then its defaults) in a
    /// `size` square, as the glyph sits in a `.codicon` box of `font-size: size` and `line-height: 1`: centered on its
    /// advance, the baseline where the half-leading puts it. `None` when the theme defines none.
    pub fn svg(&self, ids: &[&str], size: f32) -> Option<Arc<[u8]>> {
        let glyph = ids.iter().find_map(|id| self.glyphs.get(*id))?;
        Some(glyph.svg(size))
    }
}

/// `iconExtensionPoint.ts`: icons contributed via `contributes.icons`, each either a font glyph (`fontPath` +
/// `fontCharacter`) or an alias to another icon id (a string `default`).
#[derive(Default)]
pub struct ExtensionIcons {
    glyphs: HashMap<String, Glyph>,
    defaults: HashMap<String, String>,
}

impl ExtensionIcons {
    /// Registers every valid `contributes.icons` entry across `extensions`, matching `iconExtensionPoint.ts`.
    /// Each unique font file is read, decompressed and parsed once even when an extension contributes many glyphs.
    pub fn load(extensions: &[ScannedExtension]) -> Self {
        let mut defaults = HashMap::new();
        let mut registered = HashSet::new();
        let mut font_requests = HashMap::<PathBuf, (&str, Vec<(String, char)>)>::new();
        for extension in extensions {
            let Some(icons) = extension.description["contributes"].get("icons").and_then(Value::as_object) else { continue };
            let root = std::cell::OnceCell::new();
            for (id, contribution) in icons {
                if !is_icon_id(id) || crate::codicons::is_registered(id) || contribution["description"].as_str().is_none_or(str::is_empty) {
                    continue;
                }
                let default = &contribution["default"];
                if let Some(target) = default.as_str() {
                    if !target.is_empty() && registered.insert(id) {
                        defaults.insert(id.clone(), target.to_owned());
                    }
                    continue;
                }
                let (Some(font_path), Some(character)) = (default["fontPath"].as_str(), default["fontCharacter"].as_str().and_then(font_character)) else {
                    continue;
                };
                if Path::new(font_path).is_absolute() || font_path.contains('\\') {
                    continue;
                }
                let Some(format) = Path::new(font_path).extension().and_then(|ext| ext.to_str()).and_then(font_format_for_extension) else { continue };
                let location = crate::extension_point_messages::join_path(&extension.location, font_path);
                if !location.starts_with(&extension.location) {
                    continue;
                }
                let Ok(root) = root.get_or_init(|| extension.location.canonicalize()) else { continue };
                if !font_requests.contains_key(&location) && !location.canonicalize().is_ok_and(|path| path.starts_with(root)) {
                    continue;
                }
                // iconRegistry.ts registerIcon keeps the first registration.
                if registered.insert(id) {
                    let (_, requests) = font_requests.entry(location).or_insert_with(|| (format, Vec::new()));
                    requests.push((id.clone(), character));
                }
            }
        }
        let mut glyphs = HashMap::new();
        for (path, (format, requests)) in font_requests {
            let Ok(raw) = std::fs::read(&path) else { continue };
            let Some(data) = decompress_font(format, raw) else { continue };
            let Ok(face) = ttf_parser::Face::parse(&data, 0) else { continue };
            for (id, character) in requests {
                if let Some(glyph) = Glyph::from_face(&face, character) {
                    glyphs.insert(id, glyph);
                }
            }
        }
        ExtensionIcons { glyphs, defaults }
    }

    /// `iconRegistry.ts` `_resolveIconDefinition` extended with contributed string defaults: starts with
    /// `codicons::icon_ids(name)` and follows any contributed icon alias chains, guarding against cycles.
    pub fn resolve_ids<'a>(&'a self, name: &'a str) -> Vec<&'a str> {
        let mut ids = crate::codicons::icon_ids(name);
        loop {
            let current = *ids.last().expect("icon_ids starts with the id");
            let Some(next) = self.defaults.get(current).map(String::as_str) else { break };
            let next = next.split_once('~').map_or(next, |(id, _)| id);
            if ids.contains(&next) {
                break;
            }
            for id in crate::codicons::icon_ids(next) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        ids
    }

    /// The SVG of the first of `ids` defined by an extension's `contributes.icons` font glyph.
    pub fn svg(&self, ids: &[&str], size: f32) -> Option<Arc<[u8]>> {
        let glyph = ids.iter().find_map(|id| self.glyphs.get(*id))?;
        Some(glyph.svg(size))
    }
}

fn decompress_font(format: &str, data: Vec<u8>) -> Option<Vec<u8>> {
    match format {
        "woff" => wuff::decompress_woff1(&data).ok(),
        "woff2" => wuff::decompress_woff2(&data).ok(),
        "truetype" | "opentype" => Some(data),
        _ => None,
    }
}

fn font_format_for_extension(ext: &str) -> Option<&'static str> {
    match ext {
        "woff" => Some("woff"),
        "woff2" => Some("woff2"),
        "ttf" => Some("truetype"),
        _ => None,
    }
}

/// iconExtensionPoint.ts `^[A-Za-z0-9]+(-[A-Za-z0-9]+)+$`.
fn is_icon_id(id: &str) -> bool {
    id.contains('-') && id.split('-').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// `restoreProductIconTheme`: the theme `workbench.productIconTheme` names, `None` for Default or a theme that is not
/// installed or does not load.
pub fn settings_product_icons(extensions: &[ScannedExtension], settings: &config::service::Settings) -> Option<ProductIconTheme> {
    let id = settings.get_value(Some("workbench.productIconTheme"), &Default::default())?;
    let id = id.as_str().filter(|id| *id != DEFAULT_PRODUCT_ICON_THEME)?;
    match ProductIconTheme::load(extensions, id) {
        Ok(theme) => Some(theme),
        Err(error) => {
            eprintln!("loading product icon theme {id}: {error:#}");
            None
        }
    }
}

/// iconRegistry.ts `fontIdRegex`.
fn is_font_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fixture_theme_draws_its_glyphs_for_codicon_ids() {
        let fixture = exthost::scan::scan_extension(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/extensions/product-icons"), false).unwrap();
        let extensions = [fixture];
        assert_eq!(product_icon_themes(&extensions).iter().map(|theme| theme.label.as_str()).collect::<Vec<_>>(), ["Fixture Icons"]);
        let theme = ProductIconTheme::load(&extensions, "fixture-icons").unwrap();
        let files = theme.svg(&["files"], 16.).unwrap();
        assert!(files.starts_with(br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16""#));
        assert!(std::str::from_utf8(&files).unwrap().contains(r#"d="M"#));
        assert_ne!(files, theme.svg(&["search"], 16.).unwrap());
        assert!(theme.svg(&["gear"], 16.).is_none());
        let explorer = theme.svg(&crate::codicons::icon_ids("explorer-view-icon"), 16.).unwrap();
        assert_ne!(explorer, files);
        assert_eq!(theme.svg(&crate::codicons::icon_ids("open-editors-view-icon"), 16.), None);
        assert_eq!(theme.svg(&crate::codicons::icon_ids("search-view-icon"), 16.), None);
        assert_eq!(theme.svg(&crate::codicons::icon_ids("run-view-icon"), 16.), theme.svg(&["debug-alt"], 16.));
    }

    #[test]
    fn built_in_and_first_valid_icon_registrations_win() {
        let location = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/extensions/product-icons");
        let extension = |id: &str, icons: Value| ScannedExtension {
            id: id.into(),
            location: location.clone(),
            description: Arc::new(serde_json::json!({ "contributes": { "icons": icons } })),
        };
        let alias = serde_json::json!({ "description": "Alias", "default": "ext-target" });
        let glyph = serde_json::json!({ "description": "Glyph", "default": { "fontPath": "./codicon.woff2", "fontCharacter": "\\EB05" } });
        let invalid = serde_json::json!({ "description": "Unsupported font", "default": { "fontPath": "./package.json", "fontCharacter": "\\EB05" } });
        let first = extension("test.first", serde_json::json!({
            "explorer-view-icon": glyph, "git-commit": glyph, "repo-create": alias, "ext-alias": alias, "ext-retry": invalid
        }));
        let second = extension("test.second", serde_json::json!({ "ext-alias": glyph, "ext-target": glyph, "ext-retry": glyph }));
        let icons = ExtensionIcons::load(&[first, second]);

        assert!(icons.svg(&["explorer-view-icon", "git-commit"], 16.).is_none());
        assert_eq!(icons.resolve_ids("repo-create"), crate::codicons::icon_ids("repo-create"));
        assert_eq!(icons.resolve_ids("ext-alias"), ["ext-alias", "ext-target"]);
        assert!(icons.svg(&["ext-alias"], 16.).is_none());
        assert!(icons.svg(&["ext-retry"], 16.).is_some());
    }

    #[test]
    fn extension_contributed_icons_draw_font_glyphs_and_resolve_aliases() {
        let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/extensions/product-icons");
        let extension = ScannedExtension {
            id: "test.ext-icons".into(),
            location: fixture_dir.clone(),
            description: std::sync::Arc::new(serde_json::json!({
                "name": "ext-icons",
                "publisher": "test",
                "version": "1.0.0",
                "contributes": {
                    "icons": {
                        "ext-primary": {
                            "description": "Primary glyph",
                            "default": { "fontPath": "./codicon.woff2", "fontCharacter": "\\EB05" }
                        },
                        "ext-secondary": {
                            "description": "Secondary glyph",
                            "default": { "fontPath": "./codicon.woff2", "fontCharacter": "\\EB59" }
                        },
                        "ext-alias-glyph": {
                            "description": "Alias to contributed glyph",
                            "default": "ext-primary"
                        },
                        "ext-alias-codicon": {
                            "description": "Alias to built-in icon",
                            "default": "explorer-view-icon"
                        },
                        "ext-cycle-a": {
                            "description": "Cycle A",
                            "default": "ext-cycle-b"
                        },
                        "ext-cycle-b": {
                            "description": "Cycle B",
                            "default": "ext-cycle-a"
                        },
                        "singleword": {
                            "description": "Invalid id without dash",
                            "default": { "fontPath": "./codicon.woff2", "fontCharacter": "\\EB05" }
                        },
                        "ext-no-desc": {
                            "description": "",
                            "default": { "fontPath": "./codicon.woff2", "fontCharacter": "\\EB05" }
                        }
                    }
                }
            })),
        };
        let escaping = ScannedExtension {
            id: "test.ext-escape".into(),
            location: fixture_dir.join("sub"),
            description: std::sync::Arc::new(serde_json::json!({
                "name": "ext-escape",
                "publisher": "test",
                "version": "1.0.0",
                "contributes": {
                    "icons": {
                        "ext-escape": {
                            "description": "Path traversal rejected",
                            "default": { "fontPath": "../codicon.woff2", "fontCharacter": "\\EB05" }
                        }
                    }
                }
            })),
        };
        let duplicate = ScannedExtension {
            id: "test.duplicate".into(),
            location: fixture_dir,
            description: std::sync::Arc::new(serde_json::json!({
                "contributes": {"icons": {"ext-primary": {"description": "Duplicate", "default": "ext-secondary"}}}
            })),
        };
        let icons = ExtensionIcons::load(&[extension, escaping, duplicate]);

        let primary_ids = icons.resolve_ids("ext-primary");
        assert_eq!(primary_ids, ["ext-primary"]);
        let primary_svg = icons.svg(&primary_ids, 24.).unwrap();
        assert!(primary_svg.starts_with(br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24""#));
        assert!(std::str::from_utf8(&primary_svg).unwrap().contains(r#"d="M"#));

        let secondary_svg = icons.svg(&icons.resolve_ids("ext-secondary"), 24.).unwrap();
        assert_ne!(primary_svg, secondary_svg);

        // String default pointing to another contributed icon resolves to its glyph.
        let alias_glyph_ids = icons.resolve_ids("ext-alias-glyph");
        assert_eq!(alias_glyph_ids, ["ext-alias-glyph", "ext-primary"]);
        assert_eq!(icons.svg(&alias_glyph_ids, 24.).unwrap(), primary_svg);

        // String default pointing to a built-in registered icon walks built-in defaults too.
        assert_eq!(icons.resolve_ids("ext-alias-codicon"), ["ext-alias-codicon", "explorer-view-icon", "files"]);

        // Cycles terminate without panicking.
        assert_eq!(icons.resolve_ids("ext-cycle-a"), ["ext-cycle-a", "ext-cycle-b"]);
        assert!(icons.svg(&icons.resolve_ids("ext-cycle-a"), 24.).is_none());

        // Invalid entries are skipped.
        assert!(icons.svg(&["singleword"], 24.).is_none());
        assert!(icons.svg(&["ext-no-desc"], 24.).is_none());
        assert!(icons.svg(&["ext-escape"], 24.).is_none());
    }
}
