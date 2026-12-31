//! The file icon theme, as fileIconThemeData.ts turns it into CSS: each file gets the icon definition of the most
//! specific matching association (file name, then extensions, then language, then the default file icon).
//! Font glyph outlines are read from the theme's woff font and drawn as SVG; image icons are drawn from their file.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use exthost::scan::ScannedExtension;
use gpui::{
    AnyElement, App, Bounds, Div, Edges, ElementId, GlobalElementId, InspectorElementId, LayoutId, Pixels, Position, Rgba, Style, TransformationMatrix,
    Window, chromium_baseline, div, img, prelude::*, px, size, svg,
};
use serde_json::Value;

use crate::theme::{ThemeKind, parse_hex};

/// `workbench.iconTheme` default.
pub const DEFAULT_ICON_THEME: &str = "vs-seti";

/// A `contributes.iconThemes` entry (`FileIconThemeData.fromExtensionTheme`): its id, label and description.
pub struct FileIconThemeEntry {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
}

/// `contributes.iconThemes` of every extension; an entry without an id or a path is skipped.
pub fn file_icon_themes(extensions: &[ScannedExtension]) -> Vec<FileIconThemeEntry> {
    let mut entries = Vec::new();
    for extension in extensions {
        for theme in extension.description["contributes"]["iconThemes"].as_array().into_iter().flatten() {
            let (Some(id), Some(_)) = (theme["id"].as_str(), theme["path"].as_str()) else { continue };
            let label = theme["label"].as_str().unwrap_or(id).to_string();
            entries.push(FileIconThemeEntry { id: id.to_string(), label, description: theme["description"].as_str().map(str::to_owned) });
        }
    }
    entries
}

pub struct FileIconTheme {
    /// The theme's id, its `workbench.iconTheme` value.
    pub id: String,
    base: Associations,
    light: Associations,
    high_contrast: Associations,
    /// The icons extensions give the languages the theme has none for, as the definitions of the dark and the light one.
    contributed: HashMap<String, [String; 2]>,
    definitions: HashMap<String, IconDefinition>,
    /// The first font's `size`, relative to the label's font size (150% when unset).
    font_scale: f32,
    /// `usesCurrentColor`: image icons are masks filled with the label color.
    uses_current_color: bool,
    pub hides_explorer_arrows: bool,
}

#[derive(Default)]
struct Associations {
    file: Option<String>,
    folder: Option<String>,
    folder_expanded: Option<String>,
    root_folder: Option<String>,
    root_folder_expanded: Option<String>,
    folder_names: HashMap<String, String>,
    folder_names_expanded: HashMap<String, String>,
    root_folder_names: HashMap<String, String>,
    root_folder_names_expanded: HashMap<String, String>,
    file_extensions: HashMap<String, String>,
    file_names: HashMap<String, String>,
    language_ids: HashMap<String, String>,
}

struct IconDefinition {
    /// The glyph outline as an SVG path in font units (y up), with its units per em.
    outline: Option<(String, f32)>,
    /// `iconPath`, resolved against the theme file's folder.
    image: Option<PathBuf>,
    /// `iconMaskPath`: its alpha drawn over `image` in the label color.
    mask: Option<PathBuf>,
    color: Option<Rgba>,
}

/// The folder a row shows, as getIconClasses.ts names it: by its name and its parent folder's.
pub struct FolderIcon<'a> {
    pub path: &'a Path,
    pub is_root: bool,
    pub expanded: bool,
}

impl FileIconTheme {
    pub fn load(extensions: &[ScannedExtension], id: &str) -> anyhow::Result<Self> {
        let (extension, theme, path) = extensions
            .iter()
            .find_map(|extension| {
                let themes = extension.description["contributes"]["iconThemes"].as_array()?;
                let theme = themes.iter().find(|theme| theme["id"] == id)?;
                Some((extension, theme, theme["path"].as_str()?))
            })
            .with_context(|| format!("no icon theme {id}"))?;
        let document_path = extension.location.join(path);
        let document: Value = match theme[exthost::zed_manifest::ICON_THEME_KEY].as_str() {
            Some(name) => crate::zed_theme::icon_theme(&document_path, name, &extension.location)?,
            None => serde_json::from_str(&crate::theme::strip_jsonc(&std::fs::read_to_string(&document_path)?))?,
        };
        let folder = document_path.parent().expect("a theme file has a folder");
        let shows_language_icons = document["showLanguageModeIcons"].as_bool();
        let mut icons = Self::from_document(id, folder, document)?;
        if shows_language_icons.unwrap_or_else(|| icons.has_specific_file_icons()) {
            icons.add_language_icons(extensions);
        }
        Ok(icons)
    }

    /// fileIconThemeData.ts `showLanguageModeIcons`: a language the theme has no icon for shows its `contributes.languages` one.
    fn add_language_icons(&mut self, extensions: &[ScannedExtension]) {
        for extension in extensions {
            for language in extension.description["contributes"]["languages"].as_array().into_iter().flatten() {
                let (Some(id), Some(light), Some(dark)) = (language["id"].as_str(), language["icon"]["light"].as_str(), language["icon"]["dark"].as_str()) else { continue };
                if self.contributed.contains_key(id) || [&self.base, &self.light, &self.high_contrast].iter().any(|section| section.language_ids.contains_key(id)) {
                    continue;
                }
                let icons = [("dark", dark), ("light", light)].map(|(name, path)| {
                    let definition = format!("{id}-lang-file-icon {name}");
                    self.definitions.insert(definition.clone(), IconDefinition { outline: None, image: Some(extension.location.join(path)), mask: None, color: None });
                    definition
                });
                self.contributed.insert(id.to_owned(), icons);
            }
        }
    }

    fn from_document(id: &str, folder: &Path, document: Value) -> anyhow::Result<Self> {
        let font = &document["fonts"][0];
        let face_data = match font["src"][0]["path"].as_str() {
            Some(font_path) => wuff::decompress_woff1(&std::fs::read(folder.join(font_path))?)?,
            None => Vec::new(),
        };
        let face = ttf_parser::Face::parse(&face_data, 0).ok();
        let font_scale = font["size"].as_str().and_then(|size| size.strip_suffix('%')).and_then(|size| size.parse::<f32>().ok()).unwrap_or(150.) / 100.;
        let mut definitions = HashMap::new();
        for (name, definition) in document["iconDefinitions"].as_object().into_iter().flatten() {
            let character = definition["fontCharacter"].as_str().and_then(font_character);
            let outline = character.zip(face.as_ref()).and_then(|(character, face)| glyph_outline(face, character));
            let image = definition["iconPath"].as_str().map(|image| folder.join(image));
            let mask = definition["iconMaskPath"].as_str().map(|mask| folder.join(mask));
            let color = definition["fontColor"].as_str().and_then(parse_hex);
            definitions.insert(name.clone(), IconDefinition { outline, image, mask, color });
        }
        Ok(FileIconTheme {
            id: id.to_string(),
            base: Associations::read(&document),
            light: Associations::read(&document["light"]),
            high_contrast: Associations::read(&document["highContrast"]),
            contributed: HashMap::new(),
            definitions,
            font_scale,
            uses_current_color: document["usesCurrentColor"] == true,
            hides_explorer_arrows: document["hidesExplorerArrows"] == true,
        })
    }

    /// The icon of a file in a label box 16px wide and `line_height` tall (iconlabel.css `::before`), the glyph
    /// sitting on the baseline of a line of `font_size` text. `None` when the theme has no glyph for the file.
    pub fn file_icon(&self, path: &Path, language_id: &str, kind: ThemeKind, font_size: f32, line_height: f32, foreground: Rgba) -> Option<Div> {
        path.file_name()?;
        self.icon(self.definition_id(&path.to_string_lossy(), language_id, kind)?, font_size, line_height, foreground)
    }

    pub fn has_file_icons(&self) -> bool {
        self.has_specific_file_icons() || [&self.base, &self.light, &self.high_contrast].into_iter().any(|section| section.file.is_some())
    }

    fn has_specific_file_icons(&self) -> bool {
        [&self.base, &self.light, &self.high_contrast]
            .into_iter()
            .any(|section| !section.file_extensions.is_empty() || !section.file_names.is_empty() || !section.language_ids.is_empty())
    }

    /// fileIconThemeData.ts `hasFolderIcons`.
    pub fn has_folder_icons(&self) -> bool {
        [&self.base, &self.light, &self.high_contrast].into_iter().any(Associations::has_folder_icons)
    }

    pub fn folder_icon(&self, folder: FolderIcon, kind: ThemeKind, font_size: f32, line_height: f32, foreground: Rgba) -> Option<Div> {
        self.icon(self.folder_definition_id(folder, kind)?, font_size, line_height, foreground)
    }

    /// `getIconClassesForLanguageId`: the icon of the language alone, no file name or extension.
    pub fn language_icon(&self, language_id: &str, kind: ThemeKind, font_size: f32, line_height: f32, foreground: Rgba) -> Option<Div> {
        self.icon(self.definition_id("", language_id, kind)?, font_size, line_height, foreground)
    }

    /// The icon of a file or, with `folder`, of a folder in the middle of a square, for places that are no label.
    pub fn icon_in_square(&self, path: &Path, folder: Option<bool>, language_id: &str, kind: ThemeKind, size: f32, foreground: Rgba) -> Option<Div> {
        const FONT_SIZE: f32 = 13.;
        let id = match folder {
            Some(expanded) => self.folder_definition_id(FolderIcon { path, is_root: false, expanded }, kind)?,
            None => self.definition_id(&path.to_string_lossy(), language_id, kind)?,
        };
        let definition = &self.definitions[id];
        let is_glyph = definition.image.is_none() && definition.mask.is_none();
        let width = if is_glyph { FONT_SIZE * self.font_scale } else { 16. };
        let icon = self.icon(id, FONT_SIZE, size, foreground)?;
        Some(div().relative().flex_none().size(px(size)).child(icon.absolute().top_0().left(px((size - width) / 2.))))
    }

    fn icon(&self, id: &str, font_size: f32, line_height: f32, foreground: Rgba) -> Option<Div> {
        let definition = &self.definitions[id];
        let label_box = || div().relative().w(px(16.)).h(px(line_height)).flex_none();
        // fileIconThemeData.ts: `.monaco-file-icon` shows `iconPath` with the mask's `::before` over it in `currentColor`.
        if let Some(mask) = definition.mask.as_ref().filter(|_| !self.uses_current_color) {
            let top = px((line_height - 16.) / 2.);
            let image = definition.image.as_ref().map(|image| img(image.clone()).absolute().top(top).left_0().size(px(16.)));
            let mask = svg().external_path(mask.to_string_lossy().into_owned()).absolute().top(top).left_0().size(px(16.)).text_color(foreground);
            return Some(label_box().children(image).child(mask));
        }
        if let Some(image) = definition.image.as_ref().or(definition.mask.as_ref()) {
            return Some(label_box().child(self.image_icon(image, line_height, foreground)));
        }
        let (outline, units_per_em) = definition.outline.as_ref()?;
        let glyph_size = font_size * self.font_scale;
        let scale = glyph_size / units_per_em;
        // The glyph may be wider than the 16px box; CSS lets it overflow.
        let width = 24.;
        let glyph = Glyph { outline: outline.clone(), scale, glyph_size, line_height, width, color: definition.color.unwrap_or(foreground) };
        Some(div().relative().w(px(16.)).h(px(line_height)).flex_none().child(glyph))
    }

    /// iconlabel.css `::before`: a 16px image at the left, centered in the line.
    fn image_icon(&self, image: &Path, line_height: f32, foreground: Rgba) -> AnyElement {
        let top = px((line_height - 16.) / 2.);
        match self.uses_current_color {
            true => svg().external_path(image.to_string_lossy().into_owned()).absolute().top(top).left_0().size(px(16.)).text_color(foreground).into_any_element(),
            false => img(image.to_path_buf()).absolute().top(top).left_0().size(px(16.)).into_any_element(),
        }
    }

    /// Specificity as in `definition_id`; `expanded` is `.monaco-tl-twistie.collapsible:not(.collapsed) + .monaco-tl-contents`.
    fn folder_definition_id(&self, folder: FolderIcon, kind: ThemeKind) -> Option<&str> {
        self.folder_definition_id_for(folder, kind, cfg!(windows))
    }

    /// `windows` selects `Path`'s `\` separator normalization; tests pass it explicitly to cover Windows paths on
    /// every host.
    fn folder_definition_id_for(&self, folder: FolderIcon, kind: ThemeKind, windows: bool) -> Option<&str> {
        let path = crate::languages::resource_path(&folder.path.to_string_lossy(), windows);
        let (name, parent) = name_and_parent(&path);
        let mut candidates: Vec<(usize, &String)> = Vec::new();
        for (section, qualifier) in self.sections(kind) {
            let (plain, expanded, plain_named, expanded_named) = match folder.is_root {
                true => (
                    section.root_folder.as_ref().or(section.folder.as_ref()),
                    section.root_folder_expanded.as_ref().or(section.folder_expanded.as_ref()),
                    named(&section.root_folder_names, name, None),
                    named(&section.root_folder_names_expanded, name, None),
                ),
                false => (section.folder.as_ref(), section.folder_expanded.as_ref(), named(&section.folder_names, name, parent), named(&section.folder_names_expanded, name, parent)),
            };
            candidates.extend(plain.map(|id| (2 + qualifier, id)));
            candidates.extend(plain_named.into_iter().map(|(extra, id)| (3 + extra + qualifier, id)));
            if folder.expanded {
                candidates.extend(expanded.map(|id| (6 + qualifier, id)));
                candidates.extend(expanded_named.into_iter().map(|(extra, id)| (7 + extra + qualifier, id)));
            }
        }
        self.most_specific(candidates)
    }

    /// The highest CSS specificity wins; on a tie the rule written later, so the light and high contrast sections
    /// (collected after the base one) and within a section file names over extensions over languages. A key's
    /// parent folder (`dir/name`) adds its `-name-dir-icon` class.
    fn definition_id(&self, path: &str, language_id: &str, kind: ThemeKind) -> Option<&str> {
        self.definition_id_for(path, language_id, kind, cfg!(windows))
    }

    /// `windows` selects `Path`'s `\` separator normalization, as in `folder_definition_id_for`.
    fn definition_id_for(&self, path: &str, language_id: &str, kind: ThemeKind, windows: bool) -> Option<&str> {
        let path = crate::languages::resource_path(path, windows);
        let (name, parent) = name_and_parent(&path);
        let mut candidates: Vec<(usize, &String)> = Vec::new();
        for (section, qualifier) in self.sections(kind) {
            // `.show-file-icons` (+ `.vs` / `.hc-black`) then the classes each selector lists.
            if let Some(id) = &section.file {
                candidates.push((2 + qualifier, id));
            }
            if let Some(id) = section.language_ids.get(language_id) {
                candidates.push((3 + qualifier, id));
            }
            for (dot, _) in name.match_indices('.') {
                let extension = &name[dot + 1..];
                for (extra, id) in named(&section.file_extensions, extension, parent) {
                    candidates.push((4 + extension.matches('.').count() + extra + qualifier, id));
                }
            }
            for (extra, id) in named(&section.file_names, name, parent) {
                candidates.push((5 + name.matches('.').count() + extra + qualifier, id));
            }
        }
        // Upstream writes these rules after all of the theme's.
        if let Some([dark, light]) = self.contributed.get(language_id) {
            candidates.push(if kind == ThemeKind::Light { (4, light) } else { (3, dark) });
        }
        self.most_specific(candidates)
    }

    fn sections(&self, kind: ThemeKind) -> Vec<(&Associations, usize)> {
        match kind {
            ThemeKind::Dark => vec![(&self.base, 0)],
            ThemeKind::Light => vec![(&self.base, 0), (&self.light, 1)],
            ThemeKind::HighContrastDark | ThemeKind::HighContrastLight => vec![(&self.base, 0), (&self.high_contrast, 1)],
        }
    }

    fn most_specific<'a>(&self, candidates: Vec<(usize, &'a String)>) -> Option<&'a str> {
        let mut best: Option<(usize, &String)> = None;
        for (specificity, id) in candidates {
            if self.definitions.contains_key(id) && best.is_none_or(|(best_specificity, _)| specificity >= best_specificity) {
                best = Some((specificity, id));
            }
        }
        best.map(|(_, id)| id.as_str())
    }
}

impl Associations {
    fn has_folder_icons(&self) -> bool {
        let names = [&self.folder_names, &self.folder_names_expanded, &self.root_folder_names, &self.root_folder_names_expanded];
        [&self.folder, &self.folder_expanded, &self.root_folder, &self.root_folder_expanded].iter().any(|id| id.is_some()) || names.iter().any(|names| !names.is_empty())
    }

    fn read(section: &Value) -> Self {
        let map = |key: &str| -> HashMap<String, String> {
            section[key].as_object().into_iter().flatten().filter_map(|(name, id)| Some((name.to_lowercase(), id.as_str()?.to_string()))).collect()
        };
        let mut language_ids: HashMap<String, String> = section["languageIds"].as_object().into_iter().flatten().filter_map(|(id, icon)| Some((id.clone(), icon.as_str()?.to_string()))).collect();
        if let (Some(json), false) = (language_ids.get("json").cloned(), language_ids.contains_key("jsonc")) {
            language_ids.insert("jsonc".into(), json);
        }
        Associations {
            file: section["file"].as_str().map(str::to_string),
            folder: section["folder"].as_str().map(str::to_string),
            folder_expanded: section["folderExpanded"].as_str().map(str::to_string),
            root_folder: section["rootFolder"].as_str().map(str::to_string),
            root_folder_expanded: section["rootFolderExpanded"].as_str().map(str::to_string),
            folder_names: map("folderNames"),
            folder_names_expanded: map("folderNamesExpanded"),
            root_folder_names: map("rootFolderNames"),
            root_folder_names_expanded: map("rootFolderNamesExpanded"),
            file_extensions: map("fileExtensions"),
            file_names: map("fileNames"),
            language_ids,
        }
    }
}

/// getIconClasses.ts `fileIconDirectoryRegex`: the last segment and the one before it, if any.
fn name_and_parent(path: &str) -> (&str, Option<&str>) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (name, dir.rsplit('/').next().filter(|parent| !parent.is_empty())),
        None => (path, None),
    }
}

/// The key's own entry and its `parent/key` entry (handleParentFolder), the latter one class more specific.
fn named<'a>(map: &'a HashMap<String, String>, key: &str, parent: Option<&str>) -> Vec<(usize, &'a String)> {
    let mut found: Vec<(usize, &String)> = map.get(key).map(|id| (0, id)).into_iter().collect();
    found.extend(parent.and_then(|parent| map.get(&format!("{parent}/{key}"))).map(|id| (1, id)));
    found
}

/// `"\\E023"` (a CSS escape) or the character itself.
pub(crate) fn font_character(text: &str) -> Option<char> {
    match text.strip_prefix('\\') {
        Some(hex) => char::from_u32(u32::from_str_radix(hex, 16).ok()?),
        None => text.chars().next(),
    }
}

/// An icon font glyph drawn where Chromium draws the `::before` text: on a baseline laid out in device px, at the
/// subpixel x of its LayoutUnit origin. Both depend on the window, so the SVG is made at paint.
struct Glyph {
    outline: String,
    scale: f32,
    glyph_size: f32,
    line_height: f32,
    width: f32,
    color: Rgba,
}

impl Element for Glyph {
    type RequestLayoutState = LayoutId;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, LayoutId) {
        let style = Style {
            position: Position::Absolute,
            inset: Edges { top: px(0.).into(), left: px(0.).into(), ..Default::default() },
            size: size(px(self.width).into(), px(self.line_height).into()),
            ..Default::default()
        };
        let layout_id = window.request_layout(style, [], cx);
        (layout_id, layout_id)
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut LayoutId, _: &mut Window, _: &mut App) {}

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, layout_id: &mut LayoutId, _: &mut (), window: &mut Window, cx: &mut App) {
        let Glyph { outline, scale, glyph_size, line_height, width, color } = &*self;
        let x = window.layout_subpixel_x(*layout_id).as_f32();
        // An icon font's ascent is 1em, its descent 0.
        let baseline = chromium_baseline(px(*line_height), px(*glyph_size), px(0.), window.scale_factor()).as_f32();
        let svg_text = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{line_height}" viewBox="0 0 {width} {line_height}"><path transform="translate({x} {baseline}) scale({scale} -{scale})" d="{outline}"/></svg>"#
        );
        let mut hasher = DefaultHasher::new();
        svg_text.hash(&mut hasher);
        let path = format!("__file_icon_glyph__{}", hasher.finish());
        if let Err(error) = window.paint_svg(bounds, path.into(), Some(svg_text.as_bytes()), TransformationMatrix::unit(), (*color).into(), cx) {
            eprintln!("file icon glyph: {error:#}");
        }
    }
}

pub(crate) fn glyph_outline(face: &ttf_parser::Face, character: char) -> Option<(String, f32)> {
    struct SvgPath(String);
    impl ttf_parser::OutlineBuilder for SvgPath {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0 += &format!("M{x} {y}");
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0 += &format!("L{x} {y}");
        }
        fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
            self.0 += &format!("Q{x1} {y1} {x} {y}");
        }
        fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
            self.0 += &format!("C{x1} {y1} {x2} {y2} {x} {y}");
        }
        fn close(&mut self) {
            self.0 += "Z";
        }
    }
    let mut path = SvgPath(String::new());
    face.outline_glyph(face.glyph_index(character)?, &mut path)?;
    Some((path.0, f32::from(face.units_per_em())))
}

#[cfg(test)]
mod tests {
    use exthost::scan::scan_extension;

    #[test]
    fn a_zed_icon_theme_matches_its_suffixes_against_whole_names_and_extensions() {
        let folder = std::env::temp_dir().join(format!("zed-icons-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("icon_themes")).unwrap();
        std::fs::write(folder.join("extension.toml"), "id = \"icons\"\nname = \"Icons\"\nversion = \"1.0.0\"\nschema_version = 1\n").unwrap();
        let suffixes = serde_json::json!({ ".alexrc": "alex", "CNAME": "http", "d.ts": "typescript-def", "Dockerfile": "docker", "json": "json", "package.json": "npm", "README": "readme", "ts": "typescript" });
        let icons: serde_json::Map<String, Value> = ["alex", "default", "docker", "http", "json", "license", "npm", "readme", "typescript", "typescript-def"].into_iter().map(|key| (key.to_owned(), serde_json::json!({ "path": format!("./icons/{key}.svg") }))).collect();
        let family = serde_json::json!({ "name": "Icons", "themes": [{ "name": "Icons", "appearance": "dark", "file_stems": { "LICENSE": "license", "README": "readme" }, "file_suffixes": suffixes, "file_icons": icons }] });
        std::fs::write(folder.join("icon_themes/icons.json"), family.to_string()).unwrap();
        let extension = scan_extension(&folder, false).unwrap();
        let theme = FileIconTheme::load(&[extension], "Icons").unwrap();
        let icon = |name: &str| theme.definition_id(&format!("/w/{}", name.to_lowercase()), "plaintext", ThemeKind::Dark).map(str::to_owned);
        for (name, expected) in [(".alexrc", "alex"), ("a.d.ts", "typescript-def"), ("a.ts", "typescript"), ("CNAME", "http"), ("Dockerfile", "docker"), ("LICENSE", "license"), ("notes", "default"), ("package.json", "npm"), ("README", "readme"), ("tsconfig.json", "json"), ("x.package.json", "npm")] {
            assert_eq!(icon(name), Some(expected.to_owned()), "{name}");
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    use super::*;

    fn seti() -> FileIconTheme {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let seti = scan_extension(&app_root.join("extensions/theme-seti"), true).unwrap();
        FileIconTheme::load(&[seti], DEFAULT_ICON_THEME).unwrap()
    }

    #[test]
    fn picks_the_definition_the_reference_css_picks() {
        let theme = seti();
        // Class lists and colors from the reference explorer (port/fixtures/workspace, Dark Modern and Light Modern).
        assert_eq!(theme.definition_id("notes.txt", "plaintext", ThemeKind::Dark), Some("_default"));
        assert_eq!(theme.definition_id("package.json", "json", ThemeKind::Dark), Some("_json"));
        assert_eq!(theme.definition_id("readme.md", "markdown", ThemeKind::Dark), Some("_info"));
        assert_eq!(theme.definition_id("readme.md", "markdown", ThemeKind::Light), Some("_info_light"));
        assert_eq!(theme.definition_id("main.ts", "typescript", ThemeKind::Dark), Some("_typescript"));
        assert_eq!(theme.definition_id("main.spec.ts", "typescript", ThemeKind::Dark), Some("_typescript_1"));
        assert_eq!(theme.definition_id("tsconfig.json", "jsonc", ThemeKind::Dark), Some("_tsconfig"));
        let color = |id: &str| theme.definitions[id].color.map(|color| [color.r, color.g, color.b].map(|c| (c * 255.).round() as u8));
        assert_eq!(color("_default"), Some([212, 215, 214]));
        assert_eq!(color("_json"), Some([203, 203, 65]));
        assert_eq!(color("_info_light"), Some([73, 139, 167]));
        assert!(theme.definitions["_default"].outline.is_some());
        assert!(!theme.has_folder_icons());
        assert!(!theme.hides_explorer_arrows);
    }

    /// The seti.json and explorer ui-pairs: a 19.5px Seti glyph's ink sits at the reference's device px only with
    /// the half leading floored in device px (rounding in px put it 1 device px low in 22px and 24px lines).
    #[test]
    fn a_glyph_s_baseline_is_laid_out_in_device_pixels() {
        let baseline = |line_height, scale_factor| chromium_baseline(px(line_height), px(19.5), px(0.), scale_factor);
        assert_eq!(baseline(22., 2.), px(20.5));
        assert_eq!(baseline(24., 2.), px(21.5));
        assert_eq!(baseline(22., 1.), px(21.));
    }

    #[test]
    fn a_theme_can_hide_explorer_arrows() {
        let document = serde_json::json!({ "hidesExplorerArrows": true });
        let theme = FileIconTheme::from_document("test", Path::new("."), document).unwrap();
        assert!(theme.hides_explorer_arrows && !theme.has_file_icons());

        let document = serde_json::json!({ "light": { "fileExtensions": { "ts": "_ts" } }, "iconDefinitions": { "_ts": {} } });
        let theme = FileIconTheme::from_document("partial", Path::new("."), document).unwrap();
        assert!(theme.has_file_icons());
        assert_eq!(theme.definition_id("a.js", "javascript", ThemeKind::Light), None);
    }

    #[test]
    fn a_language_the_theme_does_not_know_shows_the_icon_of_its_extension() {
        let extension = |id: &str, languages: Value| ScannedExtension { id: id.into(), location: PathBuf::from("/ext").join(id), description: std::sync::Arc::new(serde_json::json!({ "contributes": { "languages": languages } })) };
        let icon = serde_json::json!({ "light": "./light.svg", "dark": "./dark.svg" });
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let extensions = [
            scan_extension(&app_root.join("extensions/theme-seti"), true).unwrap(),
            scan_extension(&app_root.join("extensions/theme-modern-icons"), true).unwrap(),
            extension("first", serde_json::json!([{ "id": "mdx", "icon": icon }, { "id": "typescript", "icon": icon }, { "id": "test-only", "icon": icon }, { "id": "jsonc", "icon": icon }, { "id": "plain" }])),
            extension("second", serde_json::json!([{ "id": "mdx", "icon": icon }])),
        ];
        let mut theme = FileIconTheme::load(&extensions, DEFAULT_ICON_THEME).unwrap();
        // Upstream writes the language rules last, so they win over a high contrast `file` icon of the same specificity.
        theme.high_contrast.file = Some("_default".into());
        let image = |name: &str, language: &str, kind| theme.definitions[theme.definition_id(name, language, kind).unwrap()].image.clone();
        assert_eq!(image("a.mdx", "mdx", ThemeKind::Dark), Some("/ext/first/dark.svg".into()));
        assert_eq!(image("a.mdx", "mdx", ThemeKind::Light), Some("/ext/first/light.svg".into()));
        assert_eq!(image("a.mdx", "mdx", ThemeKind::HighContrastDark), Some("/ext/first/dark.svg".into()));
        assert_eq!(theme.definition_id("a", "jsonc", ThemeKind::Dark), Some("_json"));
        assert_eq!(theme.definition_id("a", "typescript", ThemeKind::Dark), Some("_typescript"));
        assert_eq!(theme.definition_id("a", "plain", ThemeKind::Dark), Some("_default"));
        // The modern themes set `showLanguageModeIcons` to false.
        let modern = FileIconTheme::load(&extensions, "vscode-modern-icons").unwrap();
        assert_eq!(modern.definition_id("a", "test-only", ThemeKind::Dark), Some("_file"));
        // Only the theme's own `json` icon counts for `jsonc`.
        let mut plain = FileIconTheme::from_document("plain", Path::new("/plain"), serde_json::json!({})).unwrap();
        plain.add_language_icons(&[extension("json", serde_json::json!([{ "id": "json", "icon": icon }, { "id": "jsonc", "icon": icon }]))]);
        assert_eq!(plain.definition_id("a", "jsonc", ThemeKind::Dark), Some("jsonc-lang-file-icon dark"));
    }

    #[test]
    fn image_themes_give_folders_their_icons() {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let modern = scan_extension(&app_root.join("extensions/theme-modern-icons"), true).unwrap();
        let theme = FileIconTheme::load(&[modern], "vscode-modern-icons").unwrap();
        assert!(theme.has_folder_icons() && theme.uses_current_color);
        let folder = |name, is_root, expanded| theme.folder_definition_id(FolderIcon { path: Path::new(name), is_root, expanded }, ThemeKind::Dark);
        assert_eq!(folder("src", false, false), Some("_folder"));
        assert_eq!(folder("src", false, true), Some("_folderOpen"));
        // rootFolder falls back to folder (fileIconThemeData.ts `associations.rootFolder || associations.folder`).
        assert_eq!(folder("workspace", true, true), Some("_folderOpen"));
        assert_eq!(theme.definition_id("main.ts", "typescript", ThemeKind::Dark), Some("_typescript"));
        assert!(theme.definitions["_folder"].image.as_ref().is_some_and(|image| image.ends_with("images/folder.svg") && image.exists()));
    }

    /// 1.150.0 `vscode-modern-color-icons` (#351622): color images, some with an `iconMaskPath` drawn in the label color.
    #[test]
    fn image_themes_read_the_icon_mask_of_the_modern_color_icons() {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let modern = scan_extension(&app_root.join("extensions/theme-modern-icons"), true).unwrap();
        let labels: Vec<String> = file_icon_themes(std::slice::from_ref(&modern)).into_iter().map(|theme| theme.label).collect();
        assert!(labels.contains(&"VS Code Modern Color Icons".to_owned()), "{labels:?}");
        let theme = FileIconTheme::load(&[modern], "vscode-modern-color-icons").unwrap();
        assert!(!theme.uses_current_color);
        let apple = &theme.definitions["_apple"];
        assert!(apple.image.as_ref().is_some_and(|image| image.ends_with("images-color/apple.svg") && image.exists()));
        assert!(apple.mask.as_ref().is_some_and(|mask| mask.ends_with("images-color-masks/apple.svg") && mask.exists()));
        assert!(theme.definitions["_c"].mask.is_none());
        let icon = |id: &str| theme.icon(id, 13., 22., gpui::rgba(0xffffffff));
        assert!(icon("_apple").is_some() && icon("_c").is_some());
        // 1.151.0 (#352486) gives the color folders a foreground mask. A checkout still on 1.150.0 has not.
        let folder = &theme.definitions["_folder"];
        if folder.mask.is_some() {
            assert!(folder.mask.as_ref().is_some_and(|mask| mask.ends_with("images-color-masks/folder.svg") && mask.exists()));
            assert!(theme.definitions["_folderOpen"].mask.as_ref().is_some_and(|mask| mask.ends_with("images-color-masks/folder-open.svg") && mask.exists()));
            assert!(icon("_folder").is_some() && icon("_typescript").is_some() && icon("_javascript").is_some());
        }
    }

    #[test]
    fn keys_with_a_parent_folder_match_inside_that_folder_only() {
        let map = |entries: &[(&str, &str)]| entries.iter().map(|(key, id)| (key.to_string(), id.to_string())).collect();
        let base = Associations {
            file_names: map(&[("package.json", "_json"), ("app/package.json", "_app_json")]),
            file_extensions: map(&[("ts", "_ts"), ("test/ts", "_test_ts")]),
            folder_names: map(&[("src", "_src"), ("packages/src", "_pkg_src")]),
            ..Default::default()
        };
        let definitions = ["_json", "_app_json", "_ts", "_test_ts", "_src", "_pkg_src"]
            .into_iter()
            .map(|id| (id.to_string(), IconDefinition { outline: None, image: None, mask: None, color: None }))
            .collect();
        let theme = FileIconTheme { id: String::new(), base, light: Associations::default(), high_contrast: Associations::default(), contributed: HashMap::new(), definitions, font_scale: 1.5, uses_current_color: false, hides_explorer_arrows: false };
        assert_eq!(theme.definition_id("/w/package.json", "json", ThemeKind::Dark), Some("_json"));
        assert_eq!(theme.definition_id("/w/app/package.json", "json", ThemeKind::Dark), Some("_app_json"));
        assert_eq!(theme.definition_id("/w/app/nested/package.json", "json", ThemeKind::Dark), Some("_json"));
        assert_eq!(theme.definition_id("/w/test/a.ts", "typescript", ThemeKind::Dark), Some("_test_ts"));
        assert_eq!(theme.definition_id("/w/a.ts", "typescript", ThemeKind::Dark), Some("_ts"));
        let folder = |path, is_root| theme.folder_definition_id(FolderIcon { path: Path::new(path), is_root, expanded: false }, ThemeKind::Dark);
        assert_eq!(folder("/w/packages/src", false), Some("_pkg_src"));
        assert_eq!(folder("/w/src", false), Some("_src"));
    }

    #[test]
    fn windows_backslash_paths_match_file_and_folder_icons() {
        let map = |entries: &[(&str, &str)]| entries.iter().map(|(key, id)| (key.to_string(), id.to_string())).collect();
        let base = Associations {
            file: Some("_default".into()),
            folder: Some("_folder".into()),
            folder_expanded: Some("_folder_open".into()),
            file_names: map(&[("package.json", "_json"), ("app/package.json", "_app_json")]),
            file_extensions: map(&[("ts", "_ts"), ("test/ts", "_test_ts")]),
            folder_names: map(&[("src", "_src"), ("packages/src", "_pkg_src")]),
            folder_names_expanded: map(&[("src", "_src_open")]),
            ..Default::default()
        };
        let ids = ["_default", "_folder", "_folder_open", "_json", "_app_json", "_ts", "_test_ts", "_src", "_pkg_src", "_src_open"];
        let definitions = ids.into_iter().map(|id| (id.to_string(), IconDefinition { outline: None, image: None, mask: None, color: None })).collect();
        let theme = FileIconTheme {
            id: String::new(),
            base,
            light: Associations::default(),
            high_contrast: Associations::default(),
            contributed: HashMap::new(),
            definitions,
            font_scale: 1.5,
            uses_current_color: false,
            hides_explorer_arrows: false,
        };
        let file = |path, language_id| theme.definition_id_for(path, language_id, ThemeKind::Dark, true);
        assert_eq!(file(r"C:\Users\a\project\package.json", "json"), Some("_json"));
        assert_eq!(file(r"C:\Users\a\project\app\package.json", "json"), Some("_app_json"));
        assert_eq!(file(r"C:\Users\a\project\app\nested\package.json", "json"), Some("_json"));
        assert_eq!(file(r"C:\Users\a\project\test\a.ts", "typescript"), Some("_test_ts"));
        assert_eq!(file(r"C:\Users\a\project\a.ts", "typescript"), Some("_ts"));
        assert_eq!(file(r"C:\Users\a\project\notes.unknown", "plaintext"), Some("_default"));
        let folder = |path, is_root, expanded| {
            theme.folder_definition_id_for(FolderIcon { path: Path::new(path), is_root, expanded }, ThemeKind::Dark, true)
        };
        assert_eq!(folder(r"C:\Users\a\project\packages\src", false, false), Some("_pkg_src"));
        assert_eq!(folder(r"C:\Users\a\project\src", false, false), Some("_src"));
        assert_eq!(folder(r"C:\Users\a\project\src", false, true), Some("_src_open"));
        assert_eq!(folder(r"C:\Users\a\project\src\nested", false, false), Some("_folder"));
        assert_eq!(folder(r"C:\Users\a\project\workspace", true, false), Some("_folder"));
        assert_eq!(folder(r"C:\Users\a\project\workspace", true, true), Some("_folder_open"));
        // On POSIX a backslash is a filename character, not a separator (getIconClasses.ts matches `/` only).
        assert_eq!(theme.definition_id_for(r"/w/dir/app\package.json", "json", ThemeKind::Dark, false), Some("_default"));
        assert_eq!(
            theme.folder_definition_id_for(FolderIcon { path: Path::new(r"/w/a\src"), is_root: false, expanded: false }, ThemeKind::Dark, false),
            Some("_folder")
        );
    }
}
