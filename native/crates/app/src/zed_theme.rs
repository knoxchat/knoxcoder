//! A Zed theme or icon theme family file read as the VS Code theme it stands for, when the theme loads: the colors
//! of a theme by `COLORS` (docs/extensions.md, "Zed extensions"), its `syntax` as token rules through the inverse of the
//! capture table (`treesitter::scope_keys`), an icon theme as a file icon theme document.

use std::path::Path;

use anyhow::Context as _;
use serde_json::{Map, Value, json};

/// Each Zed theme key with the VS Code color ids it sets. Every id whose VS Code default is one fixed color for
/// light and dark themes (white bar text, `#007ACC` bars) and that a Zed key fits is set, so a light Zed theme
/// keeps no white text on its light bars. Zed's `vim.*` colors and its players after the first have no counterpart.
const COLORS: [(&str, &[&str]); 77] = [
    ("background", &["editorPane.background"]),
    ("border", &["activityBar.border", "editorGroup.border", "panel.border", "sideBar.border", "statusBar.border", "tab.border", "titleBar.border"]),
    ("border.focused", &["focusBorder", "inputOption.activeBorder"]),
    ("border.variant", &["editorWidget.border", "menu.border"]),
    ("drop_target.background", &["editorGroup.dropBackground", "list.dropBackground"]),
    ("editor.active_line.background", &["editor.lineHighlightBackground"]),
    ("editor.active_line_number", &["editorLineNumber.activeForeground"]),
    ("editor.background", &["editor.background"]),
    ("editor.debugger_active_line.background", &["editor.stackFrameHighlightBackground"]),
    ("editor.document_highlight.bracket_background", &["editorBracketMatch.background"]),
    ("editor.document_highlight.read_background", &["editor.wordHighlightBackground"]),
    ("editor.document_highlight.write_background", &["editor.wordHighlightStrongBackground"]),
    ("editor.foreground", &["editor.foreground"]),
    ("editor.gutter.background", &["editorGutter.background"]),
    ("editor.highlighted_line.background", &["editor.rangeHighlightBackground"]),
    ("editor.indent_guide", &["editorIndentGuide.background1"]),
    ("editor.indent_guide_active", &["editorIndentGuide.activeBackground1"]),
    ("editor.invisible", &["editorWhitespace.foreground"]),
    ("editor.line_number", &["editorLineNumber.foreground"]),
    ("editor.subheader.background", &["multiDiffEditor.headerBackground"]),
    ("editor.wrap_guide", &["editorRuler.foreground"]),
    ("element.active", &["list.activeSelectionBackground"]),
    ("element.background", &["button.secondaryBackground", "dropdown.background", "input.background"]),
    ("element.hover", &["list.hoverBackground"]),
    ("element.selected", &["list.inactiveSelectionBackground"]),
    ("elevated_surface.background", &["editorHoverWidget.background", "editorSuggestWidget.background", "editorWidget.background", "menu.background", "notifications.background", "quickInput.background"]),
    ("error", &["editorError.foreground", "errorForeground", "list.errorForeground"]),
    ("error.background", &["inputValidation.errorBackground"]),
    ("error.border", &["inputValidation.errorBorder"]),
    ("ghost_element.active", &["statusBarItem.activeBackground", "toolbar.activeBackground"]),
    ("ghost_element.hover", &["statusBarItem.hoverBackground", "toolbar.hoverBackground"]),
    ("hint", &["editorHint.foreground"]),
    ("icon", &["icon.foreground"]),
    ("info", &["editorInfo.foreground"]),
    ("info.background", &["inputValidation.infoBackground"]),
    ("info.border", &["inputValidation.infoBorder"]),
    ("link_text.hover", &["textLink.activeForeground"]),
    ("minimap.thumb.active_background", &["minimapSlider.activeBackground"]),
    ("minimap.thumb.background", &["minimapSlider.background"]),
    ("minimap.thumb.hover_background", &["minimapSlider.hoverBackground"]),
    ("pane_group.border", &["editorGroup.border"]),
    ("panel.background", &["activityBar.background", "panel.background", "sideBar.background", "sideBarSectionHeader.background"]),
    ("panel.focused_border", &["list.focusOutline"]),
    ("panel.indent_guide", &["tree.inactiveIndentGuidesStroke"]),
    ("panel.indent_guide_active", &["tree.indentGuidesStroke"]),
    ("scrollbar.thumb.active_background", &["scrollbarSlider.activeBackground"]),
    ("scrollbar.thumb.background", &["scrollbarSlider.background"]),
    ("scrollbar.thumb.hover_background", &["scrollbarSlider.hoverBackground"]),
    ("scrollbar.track.border", &["editorOverviewRuler.border"]),
    ("search.active_match_background", &["editor.findMatchBackground"]),
    ("search.match_background", &["editor.findMatchHighlightBackground"]),
    ("status_bar.background", &["statusBar.background", "statusBar.noFolderBackground"]),
    ("surface.background", &["editorGroupHeader.noTabsBackground"]),
    ("tab.active_background", &["tab.activeBackground", "tab.unfocusedActiveBackground"]),
    ("tab.inactive_background", &["tab.inactiveBackground", "tab.unfocusedInactiveBackground"]),
    ("tab_bar.background", &["editorGroupHeader.tabsBackground"]),
    ("terminal.background", &["terminal.background"]),
    ("terminal.foreground", &["terminal.foreground"]),
    ("text", &["activityBar.foreground", "activityBarTop.foreground", "foreground", "list.activeSelectionForeground", "panelTitle.activeForeground", "statusBar.foreground", "tab.activeForeground", "titleBar.activeForeground"]),
    ("text.accent", &["textLink.foreground"]),
    ("text.disabled", &["disabledForeground"]),
    ("text.muted", &["activityBar.inactiveForeground", "activityBarTop.inactiveForeground", "descriptionForeground", "panelTitle.inactiveForeground", "tab.inactiveForeground", "titleBar.inactiveForeground"]),
    ("text.placeholder", &["input.placeholderForeground"]),
    ("title_bar.background", &["titleBar.activeBackground"]),
    ("title_bar.inactive_background", &["titleBar.inactiveBackground"]),
    ("toolbar.background", &["breadcrumb.background"]),
    ("version_control.added", &["editorGutter.addedBackground", "editorOverviewRuler.addedForeground", "gitDecoration.addedResourceForeground", "minimapGutter.addedBackground"]),
    ("version_control.conflict", &["gitDecoration.conflictingResourceForeground"]),
    ("version_control.deleted", &["editorGutter.deletedBackground", "editorOverviewRuler.deletedForeground", "gitDecoration.deletedResourceForeground", "minimapGutter.deletedBackground"]),
    ("version_control.ignored", &["gitDecoration.ignoredResourceForeground"]),
    ("version_control.modified", &["editorGutter.modifiedBackground", "editorOverviewRuler.modifiedForeground", "gitDecoration.modifiedResourceForeground", "minimapGutter.modifiedBackground"]),
    ("version_control.renamed", &["gitDecoration.renamedResourceForeground"]),
    ("version_control.word_added", &["diffEditor.insertedTextBackground"]),
    ("version_control.word_deleted", &["diffEditor.removedTextBackground"]),
    ("warning", &["editorWarning.foreground", "list.warningForeground"]),
    ("warning.background", &["inputValidation.warningBackground"]),
    ("warning.border", &["inputValidation.warningBorder"]),
];

/// The terminal's ANSI colors, `terminal.ansi.<color>` and `terminal.ansi.bright_<color>`.
const ANSI: [(&str, &str); 8] = [("black", "Black"), ("blue", "Blue"), ("cyan", "Cyan"), ("green", "Green"), ("magenta", "Magenta"), ("red", "Red"), ("white", "White"), ("yellow", "Yellow")];

/// The theme `name` of the family file at `path` as a VS Code color theme document: `{ colors, tokenColors }`.
pub fn color_theme(path: &Path, name: &str) -> anyhow::Result<Value> {
    let family = read_family(path)?;
    let theme = family_theme(&family, name, path)?;
    Ok(convert_theme(&theme["style"]))
}

/// A Zed theme's `style` as a VS Code color theme document.
pub fn convert_theme(style: &Value) -> Value {
    let mut colors = Map::new();
    let mut set = |ids: &[&str], color: &Value| {
        if let Some(color) = color.as_str().filter(|color| crate::theme::parse_hex(color).is_some()) {
            for id in ids {
                colors.insert((*id).to_owned(), json!(color));
            }
        }
    };
    for (key, ids) in COLORS {
        set(ids, &style[key]);
    }
    for (zed, vscode) in ANSI {
        set(&[format!("terminal.ansi{vscode}").as_str()], &style[format!("terminal.ansi.{zed}")]);
        set(&[format!("terminal.ansiBright{vscode}").as_str()], &style[format!("terminal.ansi.bright_{zed}")]);
    }
    let player = &style["players"][0];
    set(&["editorCursor.foreground", "terminalCursor.foreground"], &player["cursor"]);
    set(&["editor.selectionBackground", "terminal.selectionBackground"], &player["selection"]);
    for (index, accent) in style["accents"].as_array().into_iter().flatten().take(6).enumerate() {
        set(&[format!("editorBracketHighlight.foreground{}", index + 1).as_str()], accent);
    }
    let syntax = &style["syntax"];
    for (key, id) in treesitter::UI_COLORS {
        set(&[id], &syntax[key]["color"]);
    }
    let mut colors: Vec<(String, Value)> = colors.into_iter().collect();
    colors.sort_by(|a, b| a.0.cmp(&b.0));
    let token_colors: Vec<Value> = treesitter::scope_keys()
        .filter_map(|(scope, key)| {
            let entry = resolve_syntax_key(syntax, key)?;
            let mut settings = Map::new();
            if let Some(color) = entry["color"].as_str().filter(|color| crate::theme::parse_hex(color).is_some()) {
                settings.insert("foreground".into(), json!(color));
            }
            let mut font_style = Vec::new();
            if matches!(entry["font_style"].as_str(), Some("italic" | "oblique")) {
                font_style.push("italic");
            }
            if entry["font_weight"].as_f64().is_some_and(|weight| weight >= 700.) {
                font_style.push("bold");
            }
            settings.insert("fontStyle".into(), json!(font_style.join(" ")));
            Some(json!({ "scope": scope, "settings": settings }))
        })
        .collect();
    json!({ "colors": Map::from_iter(colors), "tokenColors": token_colors })
}

/// Zed's `SyntaxTheme::highlight_id`: the theme's entry of the key or of its longest dotted prefix.
fn resolve_syntax_key<'a>(syntax: &'a Value, key: &str) -> Option<&'a Value> {
    let mut key = key;
    loop {
        if let Some(entry) = syntax.get(key).filter(|entry| entry.is_object()) {
            return Some(entry);
        }
        key = &key[..key.rfind('.')?];
    }
}

/// The icon theme `name` of the family file at `path` as a VS Code file icon theme document, its icons' paths
/// resolved against the extension's folder `root`. A dark icon theme of a family with a light one takes the light
/// one's associations for light color themes (the `light` section).
pub fn icon_theme(path: &Path, name: &str, root: &Path) -> anyhow::Result<Value> {
    let family = read_family(path)?;
    let theme = family_theme(&family, name, path)?;
    let mut definitions = Map::new();
    let mut document = icon_associations(theme, root, "", &mut definitions);
    let light = family["themes"].as_array().into_iter().flatten().find(|other| other["appearance"] == "light");
    if let (Some(light), false) = (light, theme["appearance"] == "light") {
        document["light"] = icon_associations(light, root, "light:", &mut definitions);
    }
    document["iconDefinitions"] = Value::Object(definitions);
    Ok(document)
}

/// One Zed icon theme's associations, its icons added to `definitions` under ids starting with `prefix`. Zed tries a
/// file's whole name, then each dotted suffix of it, against `file_suffixes`: each suffix is a file name and, without
/// a leading dot, an extension; `file_stems` come after the suffixes, as Zed tries the stems first.
fn icon_associations(theme: &Value, root: &Path, prefix: &str, definitions: &mut Map<String, Value>) -> Value {
    let mut define = |id: String, icon: &str| {
        definitions.insert(id.clone(), json!({ "iconPath": root.join(icon).to_string_lossy() }));
        id
    };
    let mut keys = Map::new();
    for (key, icon) in theme["file_icons"].as_object().into_iter().flatten() {
        if let Some(icon) = icon["path"].as_str() {
            keys.insert(key.clone(), json!(define(format!("{prefix}{key}"), icon)));
        }
    }
    let associations = |map: &Value| -> Vec<(String, Value)> { map.as_object().into_iter().flatten().filter_map(|(name, key)| Some((name.clone(), keys.get(key.as_str()?)?.clone()))).collect() };
    let suffixes = associations(&theme["file_suffixes"]);
    let file_extensions: Map<String, Value> = suffixes.iter().map(|(suffix, id)| (suffix.strip_prefix('.').unwrap_or(suffix).to_owned(), id.clone())).collect();
    let file_names: Map<String, Value> = suffixes.into_iter().chain(associations(&theme["file_stems"])).collect();
    let mut section = json!({ "fileExtensions": file_extensions, "fileNames": file_names });
    if let Some(default) = keys.get("default") {
        section["file"] = default.clone();
    }
    for (state, key) in [("collapsed", "folder"), ("expanded", "folderExpanded")] {
        if let Some(icon) = theme["directory_icons"][state].as_str() {
            section[key] = json!(define(format!("{prefix}{icon}"), icon));
        }
    }
    let (mut names, mut names_expanded) = (Map::new(), Map::new());
    for (folder, icons) in theme["named_directory_icons"].as_object().into_iter().flatten() {
        if let Some(icon) = icons["collapsed"].as_str() {
            names.insert(folder.clone(), json!(define(format!("{prefix}{icon}"), icon)));
        }
        if let Some(icon) = icons["expanded"].as_str() {
            names_expanded.insert(folder.clone(), json!(define(format!("{prefix}{icon}"), icon)));
        }
    }
    section["folderNames"] = Value::Object(names);
    section["folderNamesExpanded"] = Value::Object(names_expanded);
    section
}

fn read_family(path: &Path) -> anyhow::Result<Value> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&crate::theme::strip_jsonc(&text)).with_context(|| format!("parsing {}", path.display()))
}

fn family_theme<'a>(family: &'a Value, name: &str, path: &Path) -> anyhow::Result<&'a Value> {
    family["themes"].as_array().into_iter().flatten().find(|theme| theme["name"] == name).with_context(|| format!("{} has no theme named '{name}'", path.display()))
}

#[cfg(test)]
mod tests;
