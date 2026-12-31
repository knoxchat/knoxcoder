//! extensionFeaturesTab.ts and the registered `IExtensionFeatureRenderer`s outside AI (menusExtensionPoint.ts,
//! configurationExtensionPoint.ts, languageService.ts, colorExtensionPoint.ts, themeExtensionPoints.ts and the
//! others): the features an extension's manifest contributes, each as a table or as markdown.

use crate::nls::localize_key;
use std::borrow::Cow;
use std::cmp::Ordering;

use gpui::{AnyElement, Context, Div, FontWeight, Rgba, Window, div, prelude::*, px};
use serde_json::Value;

use super::Workbench;
use super::markdown_view::MarkdownStyle;
use crate::command_palette::locale_compare;
use crate::notifications::Severity;

/// `runtimeStatusFeature`: listed first, before the sorted registered features.
const RUNTIME_STATUS: &str = "runtimeStatus";

/// The registered features' ids and labels; the chat, language model and MCP ones are removed with AI.
type Feature = (&'static str, fn() -> Cow<'static, str>);
const LANGUAGE_SERVERS: &str = "zedLanguageServers";
const FEATURES: [Feature; 18] = [
    ("jsonValidation", || localize_key(Some("vs/workbench/api/common/jsonValidationExtensionPoint#jsonValidation"), "JSON Validation")),
    ("debuggers", || localize_key(Some("vs/workbench/contrib/debug/common/debugSchemas#debuggers"), "Debuggers")),
    ("enabledApiProposals", || localize_key(Some("vs/workbench/services/extensions/common/extensionsProposedApi#enabledProposedAPIs"), "API Proposals")),
    ("activationEvents", || localize_key(Some("vs/workbench/services/extensions/common/abstractExtensionService#activation"), "Activation Events")),
    ("configuration", || localize_key(Some("vs/workbench/api/common/configurationExtensionPoint#settings"), "Settings")),
    ("configurationDefaults", || localize_key(Some("vs/workbench/api/common/configurationExtensionPoint#settings default overrides"), "Settings Default Overrides")),
    ("colors", || localize_key(Some("vs/workbench/services/themes/common/colorExtensionPoint#colors"), "Colors")),
    ("themes", || localize_key(Some("vs/workbench/services/themes/common/themeExtensionPoints#themes"), "Themes")),
    ("languages", || localize_key(Some("vs/workbench/services/language/common/languageService#languages"), "Programming Languages")),
    ("customEditors", || localize_key(Some("vs/workbench/contrib/customEditor/common/extensionPoint#customEditors"), "Custom Editors")),
    ("commands", || localize_key(Some("vs/workbench/services/actions/common/menusExtensionPoint#commands"), "Commands")),
    ("localizations", || localize_key(Some("vs/workbench/contrib/localization/common/localization.contribution#localizations"), "Language Packs")),
    ("viewsContainers", || localize_key(Some("vs/workbench/api/browser/viewsExtensionPoint#viewsContainers"), "View Containers")),
    ("views", || localize_key(Some("vs/workbench/api/browser/viewsExtensionPoint#views"), "Views")),
    ("authentication", || localize_key(Some("vs/workbench/contrib/authentication/browser/authentication.contribution#authentication"), "Authentication")),
    ("notebooks", || localize_key(Some("vs/workbench/contrib/notebook/browser/notebookExtensionPoint#notebooks"), "Notebooks")),
    (LANGUAGE_SERVERS, || "Language Servers".into()),
    ("notebookRenderer", || localize_key(Some("vs/workbench/contrib/notebook/browser/notebookExtensionPoint#notebookRenderer"), "Notebook Renderers")),
];

/// `IRowData`: a cell of a feature table.
#[derive(Debug, PartialEq)]
pub(super) enum Cell {
    Text(String),
    Markdown(String),
    /// Each resolved keybinding's chords, each chord's key caps.
    Keybindings(Vec<Vec<Vec<String>>>),
    Color(Rgba),
}

#[derive(Debug, PartialEq)]
pub(super) enum FeatureData {
    Table { headers: Vec<Cow<'static, str>>, rows: Vec<Vec<Cell>> },
    Markdown(String),
}

/// `getFeatures`: the features whose renderer `shouldRender` the manifest, by label, the runtime status first when
/// the extension runs and has code.
pub(super) fn features(manifest: &Value, running: bool) -> Vec<(&'static str, Cow<'static, str>)> {
    let mut features: Vec<_> = FEATURES.into_iter().filter(|(id, _)| should_render(manifest, id)).map(|(id, label)| (id, label())).collect();
    features.sort_by(|a, b| locale_compare(&a.1, &b.1));
    if running && (truthy(&manifest["main"]) || truthy(&manifest["browser"])) {
        features.insert(0, (RUNTIME_STATUS, localize_key(Some("vs/workbench/contrib/extensions/browser/extensionFeaturesTab#runtime"), "Runtime Status")));
    }
    features
}

fn should_render(manifest: &Value, feature: &str) -> bool {
    let contributes = &manifest["contributes"];
    match feature {
        "activationEvents" => truthy(&manifest["activationEvents"]),
        "enabledApiProposals" => [&manifest["originalEnabledApiProposals"], &manifest["enabledApiProposals"]].iter().any(|proposals| proposals.as_array().is_some_and(|proposals| !proposals.is_empty())),
        "themes" => ["themes", "iconThemes", "productIconThemes"].iter().any(|key| truthy(&contributes[key])),
        LANGUAGE_SERVERS => manifest[exthost::zed_manifest::MANIFEST_KEY]["language_servers"].as_object().is_some_and(|servers| !servers.is_empty()),
        _ => truthy(&contributes[feature]),
    }
}

/// JavaScript's `!!value`.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::String(text) => !text.is_empty(),
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0. && !number.is_nan()),
        _ => true,
    }
}

fn items(value: &Value) -> Vec<&Value> {
    value.as_array().map(|items| items.iter().collect()).unwrap_or_default()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn code(text: &str) -> Cell {
    Cell::Markdown(format!("`{text}`"))
}

/// `MarkdownString.appendCodeblock('json', JSON.stringify(value, null, 2))`.
fn json_code_block(value: &Value) -> Cell {
    Cell::Markdown(format!("\n```json\n{}\n```\n", serde_json::to_string_pretty(value).expect("JSON values serialize")))
}

fn table(headers: Vec<Cow<'static, str>>, rows: Vec<Vec<Cell>>) -> FeatureData {
    FeatureData::Table { headers, rows }
}

fn by_text(key: impl Fn(&Value) -> &str) -> impl FnMut(&&Value, &&Value) -> Ordering {
    move |a, b| locale_compare(key(a), key(b))
}

/// The registered feature's renderer `render(manifest)`; `runtimeStatus` is the workbench's.
pub(super) fn feature_data(manifest: &Value, feature: &str) -> FeatureData {
    let contributes = &manifest["contributes"];
    let field = |key: &'static str| -> Box<dyn Fn(&Value) -> String> { Box::new(move |item: &Value| item[key].as_str().unwrap_or_default().to_owned()) };
    // The renderers' `if (!contrib.length)`: an empty contribution has no headers either.
    let empty = |key: &str| items(&contributes[key]).is_empty();
    match feature {
        "commands" => commands_table(contributes),
        "configuration" => settings_table(&contributes["configuration"]),
        "configurationDefaults" => configuration_defaults_table(&contributes["configurationDefaults"]),
        "languages" => languages_table(contributes),
        "colors" => colors_table(&contributes["colors"]),
        "themes" => FeatureData::Markdown(themes_markdown(contributes)),
        "activationEvents" => FeatureData::Markdown(code_list(&manifest["activationEvents"])),
        "enabledApiProposals" => {
            let proposals = if manifest["originalEnabledApiProposals"].is_null() { &manifest["enabledApiProposals"] } else { &manifest["originalEnabledApiProposals"] };
            FeatureData::Markdown(code_list(proposals))
        }
        "jsonValidation" | "debuggers" | "customEditors" if empty(feature) => table(Vec::new(), Vec::new()),
        "jsonValidation" => {
            let rows = items(&contributes["jsonValidation"])
                .into_iter()
                .map(|item| {
                    let file_match = match &item["fileMatch"] {
                        Value::Array(patterns) => patterns.iter().map(|pattern| pattern.as_str().unwrap_or_default()).collect::<Vec<_>>().join(", "),
                        pattern => text(pattern),
                    };
                    vec![code(&file_match), Cell::Text(text(&item["url"]))]
                })
                .collect();
            table(vec![localize_key(Some("vs/workbench/api/common/jsonValidationExtensionPoint#fileMatch"), "File Match"), localize_key(Some("vs/workbench/api/common/jsonValidationExtensionPoint#schema"), "Schema")], rows)
        }
        "debuggers" => {
            let rows = items(&contributes["debuggers"]).into_iter().map(|item| vec![Cell::Text(text(&item["label"])), Cell::Text(text(&item["type"]))]).collect();
            table(vec![localize_key(Some("vs/workbench/contrib/debug/common/debugSchemas#debugger name"), "Name"), localize_key(Some("vs/workbench/contrib/debug/common/debugSchemas#debugger type"), "Type")], rows)
        }
        "customEditors" => {
            let rows = items(&contributes["customEditors"])
                .into_iter()
                .map(|item| {
                    let patterns: Vec<&str> = items(&item["selector"]).into_iter().filter_map(|selector| selector["filenamePattern"].as_str()).collect();
                    vec![Cell::Text(text(&item["viewType"])), Cell::Text(custom_editor_priority(&item["priority"])), Cell::Text(patterns.join(", "))]
                })
                .collect();
            table(vec![localize_key(Some("vs/workbench/contrib/customEditor/common/extensionPoint#customEditors view type"), "View Type"), localize_key(Some("vs/workbench/contrib/customEditor/common/extensionPoint#customEditors priority"), "Priority"), localize_key(Some("vs/workbench/contrib/customEditor/common/extensionPoint#customEditors filenamePattern"), "Filename Pattern")], rows)
        }
        "localizations" => sorted_table(&contributes["localizations"], "languageId", vec![localize_key(Some("vs/workbench/contrib/localization/common/localization.contribution#language id"), "Language ID"), localize_key(Some("vs/workbench/contrib/localization/common/localization.contribution#localizations language name"), "Language Name"), localize_key(Some("vs/workbench/contrib/localization/common/localization.contribution#localizations localized language name"), "Language Name (Localized)")], &[field("languageId"), field("languageName"), field("localizedLanguageName")]),
        "viewsContainers" => located_table(&contributes["viewsContainers"], vec![localize_key(Some("vs/workbench/api/browser/viewsExtensionPoint#view container id"), "ID"), localize_key(Some("vs/workbench/api/browser/viewsExtensionPoint#view container title"), "Title"), localize_key(Some("vs/workbench/api/browser/viewsExtensionPoint#view container location"), "Where")], "title"),
        "views" => located_table(&contributes["views"], vec![localize_key(Some("vs/workbench/api/browser/viewsExtensionPoint#view id"), "ID"), localize_key(Some("vs/workbench/api/browser/viewsExtensionPoint#view name title"), "Name"), localize_key(Some("vs/workbench/api/browser/viewsExtensionPoint#view container location"), "Where")], "name"),
        "authentication" => {
            let globs = |item: &Value| items(&item["authorizationServerGlobs"]).into_iter().map(|glob| glob.as_str().unwrap_or_default()).collect::<Vec<_>>().join(",\n");
            sorted_table(&contributes["authentication"], "label", vec![localize_key(Some("vs/workbench/contrib/authentication/browser/authentication.contribution#authenticationlabel"), "Label"), localize_key(Some("vs/workbench/contrib/authentication/browser/authentication.contribution#authenticationid"), "ID"), localize_key(Some("vs/workbench/contrib/authentication/browser/authentication.contribution#authenticationMcpAuthorizationServers"), "MCP Authorization Servers")], &[field("label"), field("id"), Box::new(globs)])
        }
        "notebooks" => sorted_table(&contributes["notebooks"], "type", vec![localize_key(Some("vs/workbench/contrib/notebook/browser/notebookExtensionPoint#Notebook id"), "ID"), localize_key(Some("vs/workbench/contrib/notebook/browser/notebookExtensionPoint#Notebook name"), "Name")], &[field("type"), field("displayName")]),
        "notebookRenderer" => {
            let mime_types = |item: &Value| items(&item["mimeTypes"]).into_iter().map(|mime| mime.as_str().unwrap_or_default()).collect::<Vec<_>>().join(",");
            sorted_table(&contributes["notebookRenderer"], "displayName", vec![localize_key(Some("vs/workbench/contrib/notebook/browser/notebookExtensionPoint#Notebook renderer name"), "Name"), localize_key(Some("vs/workbench/contrib/notebook/browser/notebookExtensionPoint#Notebook mimetypes"), "Mimetypes")], &[field("displayName"), Box::new(mime_types)])
        }
        LANGUAGE_SERVERS => {
            let servers = manifest[exthost::zed_manifest::MANIFEST_KEY]["language_servers"].as_object().cloned().unwrap_or_default();
            let rows = servers
                .iter()
                .map(|(id, server)| {
                    let mut languages: Vec<&str> = items(&server["languages"]).into_iter().filter_map(Value::as_str).collect();
                    if let Some(language) = server["language"].as_str().filter(|language| !languages.contains(language)) {
                        languages.insert(0, language);
                    }
                    vec![Cell::Text(id.clone()), Cell::Text(languages.join(", "))]
                })
                .collect();
            table(vec!["ID".into(), "Languages".into()], rows)
        }
        _ => table(Vec::new(), Vec::new()),
    }
}

/// A table of text columns sorted by `key`, empty without items.
fn sorted_table(value: &Value, key: &'static str, headers: Vec<Cow<'static, str>>, columns: &[Box<dyn Fn(&Value) -> String + '_>]) -> FeatureData {
    let mut entries = items(value);
    if entries.is_empty() {
        return table(Vec::new(), Vec::new());
    }
    entries.sort_by(by_text(|item| item[key].as_str().unwrap_or_default()));
    let rows = entries.into_iter().map(|item| columns.iter().map(|column| Cell::Text(column(item))).collect()).collect();
    table(headers, rows)
}

/// viewsExtensionPoint.ts: the views or view containers of every location, by id, with their location.
fn located_table(value: &Value, headers: Vec<Cow<'static, str>>, name: &str) -> FeatureData {
    let mut entries = Vec::new();
    for (location, items_at) in value.as_object().into_iter().flatten() {
        entries.extend(items(items_at).into_iter().map(|item| (item, location.as_str())));
    }
    if entries.is_empty() {
        return table(Vec::new(), Vec::new());
    }
    entries.sort_by(|a, b| locale_compare(a.0["id"].as_str().unwrap_or_default(), b.0["id"].as_str().unwrap_or_default()));
    let rows = entries.into_iter().map(|(item, location)| vec![Cell::Text(text(&item["id"])), Cell::Text(text(&item[name])), Cell::Text(location.to_owned())]).collect();
    table(headers, rows)
}

/// customEditor/common/extensionPoint.ts `renderPriority`.
fn custom_editor_priority(priority: &Value) -> String {
    match priority {
        Value::String(priority) => priority.clone(),
        Value::Object(_) => {
            let parts = [("textEditor", &priority["textEditor"]), ("diffEditor", &priority["diffEditor"])];
            parts.iter().filter(|(_, value)| truthy(value)).map(|(name, value)| format!("{name}: {}", value.as_str().unwrap_or_default())).collect::<Vec<_>>().join(", ")
        }
        _ => String::new(),
    }
}

fn code_list(values: &Value) -> String {
    items(values).into_iter().map(|value| format!("- `{}`\n", value.as_str().unwrap_or_default())).collect()
}

/// themeExtensionPoints.ts `ThemeDataRenderer`.
fn themes_markdown(contributes: &Value) -> String {
    let mut markdown = String::new();
    for (key, title) in [("themes", localize_key(Some("vs/workbench/services/themes/common/themeExtensionPoints#color themes"), "Color Themes")), ("iconThemes", localize_key(Some("vs/workbench/services/themes/common/themeExtensionPoints#file icon themes"), "File Icon Themes")), ("productIconThemes", localize_key(Some("vs/workbench/services/themes/common/themeExtensionPoints#product icon themes"), "Product Icon Themes"))] {
        if !truthy(&contributes[key]) {
            continue;
        }
        markdown.push_str(&format!("### {title}\n\n"));
        for theme in items(&contributes[key]) {
            markdown.push_str(&format!("- {}\n", theme["label"].as_str().unwrap_or_default()));
        }
    }
    markdown
}

/// menusExtensionPoint.ts `CommandsTableRenderer`: every command of the commands, menus and keybindings, with its
/// keybindings and the menus it is in, the command palette for one no `commandPalette` entry names.
fn commands_table(contributes: &Value) -> FeatureData {
    struct Command {
        id: String,
        title: String,
        keybindings: Vec<Vec<Vec<String>>>,
        menus: Vec<String>,
    }
    let mut commands: Vec<Command> = items(&contributes["commands"])
        .into_iter()
        .map(|command| {
            let title = match &command["title"] {
                Value::Object(title) => title.get("value").map(text).unwrap_or_default(),
                title => text(title),
            };
            Command { id: text(&command["command"]), title, keybindings: Vec::new(), menus: Vec::new() }
        })
        .collect();
    let menus = contributes["menus"].as_object().cloned().unwrap_or_default();
    let in_palette: Vec<&str> = items(&contributes["menus"]["commandPalette"]).into_iter().filter_map(|entry| entry["command"].as_str()).collect();
    let mut entries: Vec<(String, Value)> = menus.into_iter().collect();
    let implicit: Vec<Value> = commands.iter().filter(|command| !in_palette.contains(&command.id.as_str())).map(|command| serde_json::json!({ "command": command.id })).collect();
    if !implicit.is_empty() {
        match entries.iter_mut().find(|(context, _)| context == "commandPalette") {
            Some((_, Value::Array(palette))) => palette.extend(implicit),
            Some((_, palette)) => *palette = Value::Array(implicit),
            None => entries.push(("commandPalette".into(), Value::Array(implicit))),
        }
    }
    for (context, menu) in &entries {
        for item in items(menu) {
            // Typically a command hidden from the command palette.
            if item["when"] == "false" {
                continue;
            }
            let Some(id) = item["command"].as_str() else { continue };
            match commands.iter_mut().find(|command| command.id == id) {
                Some(command) if !command.menus.contains(context) => command.menus.push(context.clone()),
                Some(_) => {}
                None => commands.push(Command { id: id.to_owned(), title: String::new(), keybindings: Vec::new(), menus: vec![context.clone()] }),
            }
        }
    }
    let keybindings = match &contributes["keybindings"] {
        Value::Array(rules) => rules.iter().collect(),
        Value::Null => Vec::new(),
        rule => vec![rule],
    };
    for rule in keybindings {
        // menusExtensionPoint.ts `resolveKeybinding`: `resolveUserBinding(win, linux or mac ?? key)[0]`; a key that
        // does not parse resolves to nothing.
        let platform_key = match crate::keybindings::OS {
            crate::keybindings::Os::Macintosh => "mac",
            crate::keybindings::Os::Windows => "win",
            crate::keybindings::Os::Linux => "linux",
        };
        let key = rule.get(platform_key).and_then(Value::as_str).or_else(|| rule["key"].as_str()).unwrap_or_default();
        let chords = crate::keybindings::parse_keybinding(key);
        if chords.is_empty() {
            continue;
        }
        let keybinding = chords.iter().map(|chord| chord.key_caps()).collect();
        let id = text(&rule["command"]);
        match commands.iter_mut().find(|command| command.id == id) {
            Some(command) => command.keybindings.push(keybinding),
            None => commands.push(Command { id, title: String::new(), keybindings: vec![keybinding], menus: Vec::new() }),
        }
    }
    if commands.is_empty() {
        return table(Vec::new(), Vec::new());
    }
    commands.sort_by(|a, b| locale_compare(&a.id, &b.id));
    let rows = commands
        .into_iter()
        .map(|mut command| {
            command.menus.sort_by(|a, b| locale_compare(a, b));
            let menus = command.menus.iter().map(|menu| format!("`{menu}`")).collect::<Vec<_>>().join("&nbsp;");
            vec![code(&command.id), Cell::Text(command.title), Cell::Keybindings(command.keybindings), Cell::Markdown(menus)]
        })
        .collect();
    table(vec![localize_key(Some("vs/workbench/services/actions/common/menusExtensionPoint#command name"), "ID"), localize_key(Some("vs/workbench/services/actions/common/menusExtensionPoint#command title"), "Title"), localize_key(Some("vs/workbench/services/actions/common/menusExtensionPoint#keyboard shortcuts"), "Keyboard Shortcuts"), localize_key(Some("vs/workbench/services/actions/common/menusExtensionPoint#menuContexts"), "Menu Contexts")], rows)
}

/// configurationExtensionPoint.ts `SettingsTableRenderer`: the settings of every node and its `allOf`, by key.
fn settings_table(configuration: &Value) -> FeatureData {
    let nodes = match configuration {
        Value::Array(nodes) => nodes.iter().collect(),
        Value::Null => Vec::new(),
        node => vec![node],
    };
    let mut properties = serde_json::Map::new();
    collect_properties(&nodes, &mut properties);
    let mut keys: Vec<&String> = properties.keys().collect();
    keys.sort_by(|a, b| locale_compare(a, b));
    let rows = keys
        .into_iter()
        .map(|key| {
            let property = &properties[key];
            let description = match property["markdownDescription"].as_str().filter(|text| !text.is_empty()) {
                Some(markdown) => Cell::Markdown(markdown.to_owned()),
                None => Cell::Text(text(&property["description"])),
            };
            let default = property.get("default").cloned().unwrap_or_else(|| default_value(&property["type"]));
            vec![code(key), description, json_code_block(&default)]
        })
        .collect();
    table(vec![localize_key(Some("vs/workbench/api/common/configurationExtensionPoint#setting name"), "ID"), localize_key(Some("vs/workbench/api/common/configurationExtensionPoint#description"), "Description"), localize_key(Some("vs/workbench/api/common/configurationExtensionPoint#default"), "Default")], rows)
}

/// configurationRegistry.ts `getAllConfigurationProperties`.
fn collect_properties(nodes: &[&Value], properties: &mut serde_json::Map<String, Value>) {
    for node in nodes {
        if let Some(own) = node["properties"].as_object() {
            properties.extend(own.clone());
        }
        if let Some(all_of) = node["allOf"].as_array() {
            collect_properties(&all_of.iter().collect::<Vec<_>>(), properties);
        }
    }
}

/// configurationRegistry.ts `getDefaultValue`.
fn default_value(kind: &Value) -> Value {
    let kind = match kind {
        Value::Array(kinds) => kinds.first().and_then(Value::as_str),
        kind => kind.as_str(),
    };
    match kind {
        Some("boolean") => Value::Bool(false),
        Some("integer" | "number") => Value::from(0),
        Some("string") => Value::from(""),
        Some("array") => Value::Array(Vec::new()),
        Some("object") => Value::Object(serde_json::Map::new()),
        _ => Value::Null,
    }
}

/// configurationExtensionPoint.ts `ConfigurationDefaultsTableRenderer`: a row per overridden setting, a language
/// override's settings each with its languages.
fn configuration_defaults_table(defaults: &Value) -> FeatureData {
    let mut rows = Vec::new();
    let entries = defaults.as_object().cloned().unwrap_or_default();
    let mut keys: Vec<&String> = entries.keys().collect();
    keys.sort_by(|a, b| locale_compare(a, b));
    for key in keys {
        let value = &entries[key];
        if !config::model::is_override_key(key) {
            rows.push(vec![Cell::Text(String::new()), code(key), json_code_block(value)]);
            continue;
        }
        let languages = config::model::override_identifiers_from_key(key).join(", ");
        let settings = value.as_object().cloned().unwrap_or_default();
        let mut setting_keys: Vec<&String> = settings.keys().collect();
        setting_keys.sort_by(|a, b| locale_compare(a, b));
        for setting in setting_keys {
            rows.push(vec![Cell::Markdown(languages.clone()), code(setting), json_code_block(&settings[setting])]);
        }
    }
    table(vec![localize_key(Some("vs/workbench/api/common/configurationExtensionPoint#language"), "Languages"), localize_key(Some("vs/workbench/api/common/configurationExtensionPoint#setting"), "Setting"), localize_key(Some("vs/workbench/api/common/configurationExtensionPoint#default override value"), "Override Value")], rows)
}

/// languageService.ts `LanguageTableRenderer`: the valid languages, and those only a grammar or snippets name.
fn languages_table(contributes: &Value) -> FeatureData {
    struct Language {
        id: String,
        name: String,
        extensions: Vec<String>,
        grammar: bool,
        snippets: bool,
    }
    let mut languages: Vec<Language> = items(&contributes["languages"])
        .into_iter()
        .filter(|language| is_valid_language(language))
        .map(|language| Language {
            id: text(&language["id"]),
            name: language["aliases"].get(0).and_then(Value::as_str).filter(|alias| !alias.is_empty()).map_or_else(|| text(&language["id"]), str::to_owned),
            extensions: items(&language["extensions"]).into_iter().map(text).collect(),
            grammar: false,
            snippets: false,
        })
        .collect();
    for (key, grammar) in [("grammars", true), ("snippets", false)] {
        for item in items(&contributes[key]) {
            let Some(id) = item["language"].as_str() else { continue };
            let index = match languages.iter().position(|language| language.id == id) {
                Some(index) => index,
                None => {
                    languages.push(Language { id: id.to_owned(), name: id.to_owned(), extensions: Vec::new(), grammar: false, snippets: false });
                    languages.len() - 1
                }
            };
            if grammar {
                languages[index].grammar = true;
            } else {
                languages[index].snippets = true;
            }
        }
    }
    if languages.is_empty() {
        return table(Vec::new(), Vec::new());
    }
    languages.sort_by(|a, b| locale_compare(&a.id, &b.id));
    let check = |present: bool| Cell::Text(if present { "\u{2714}\u{fe0e}" } else { "\u{2014}" }.to_owned());
    let rows = languages
        .into_iter()
        .map(|language| {
            let extensions = language.extensions.iter().map(|extension| format!("`{extension}`")).collect::<Vec<_>>().join("&nbsp;");
            vec![Cell::Text(language.id), Cell::Text(language.name), Cell::Markdown(extensions), check(language.grammar), check(language.snippets)]
        })
        .collect();
    table(vec![localize_key(Some("vs/workbench/services/language/common/languageService#language id"), "ID"), localize_key(Some("vs/workbench/services/language/common/languageService#language name"), "Name"), localize_key(Some("vs/workbench/services/language/common/languageService#file extensions"), "File Extensions"), localize_key(Some("vs/workbench/services/language/common/languageService#grammar"), "Grammar"), localize_key(Some("vs/workbench/services/language/common/languageService#snippets"), "Snippets")], rows)
}

/// languageService.ts `isValidLanguageExtensionPoint`.
fn is_valid_language(language: &Value) -> bool {
    let string_array_or_absent = |key: &str| match &language[key] {
        Value::Null => language.get(key).is_none(),
        Value::Array(items) => items.iter().all(Value::is_string),
        _ => false,
    };
    let string_or_absent = |key: &str| language.get(key).is_none() || language[key].is_string();
    truthy(language)
        && language["id"].is_string()
        && ["extensions", "filenames", "aliases", "mimetypes"].iter().all(|key| string_array_or_absent(key))
        && ["firstLine", "configuration"].iter().all(|key| string_or_absent(key))
}

/// colorExtensionPoint.ts `ColorDataRenderer`: a default that is not a hex color is a color id.
fn colors_table(colors: &Value) -> FeatureData {
    let mut colors = items(colors);
    if colors.is_empty() {
        return table(Vec::new(), Vec::new());
    }
    colors.sort_by(by_text(|color| color["id"].as_str().unwrap_or_default()));
    let default = |reference: &Value| {
        let reference = reference.as_str().unwrap_or_default();
        match reference.starts_with('#') {
            // `Color.fromHex`: red for a hex it cannot parse.
            true => Cell::Color(crate::theme::parse_hex(reference).unwrap_or(Rgba { r: 1., g: 0., b: 0., a: 1. })),
            false => code(reference),
        }
    };
    let rows = colors
        .into_iter()
        .map(|color| {
            let defaults = &color["defaults"];
            vec![code(color["id"].as_str().unwrap_or_default()), Cell::Text(text(&color["description"])), default(&defaults["dark"]), default(&defaults["light"]), default(&defaults["highContrast"])]
        })
        .collect();
    table(vec![localize_key(Some("vs/workbench/services/themes/common/colorExtensionPoint#id"), "ID"), localize_key(Some("vs/workbench/services/themes/common/colorExtensionPoint#description"), "Description"), localize_key(Some("vs/workbench/services/themes/common/colorExtensionPoint#defaultDark"), "Dark Default"), localize_key(Some("vs/workbench/services/themes/common/colorExtensionPoint#defaultLight"), "Light Default"), localize_key(Some("vs/workbench/services/themes/common/colorExtensionPoint#defaultHC"), "High Contrast Default")], rows)
}

/// `RuntimeStatusMarkdownRenderer.createElement` without the feature access data, which only AI features record.
/// The extension's collector messages: those of the points the workbench handles, then the configuration
/// registry's.
pub(super) fn extension_messages(id: &str, registry: &config::registry::Registry) -> Vec<(Severity, String)> {
    let mut messages = crate::perf::messages(id);
    for (extension, message) in &registry.messages {
        match message {
            _ if !extension.eq_ignore_ascii_case(id) => {}
            config::registry::CollectorMessage::Warning(text) => messages.push((Severity::Warning, text.clone())),
            config::registry::CollectorMessage::Error(text) => messages.push((Severity::Error, text.clone())),
        }
    }
    messages
}

pub(super) fn runtime_status_markdown(activation: Option<crate::perf::Activation>, runtime_errors: &[String], messages: &[(Severity, String)]) -> String {
    let state = match activation {
        Some(activation) if activation.startup => format!("Activated on Startup: `{}ms`", activation.activate_call),
        Some(activation) => format!("Activated by `{}` event: `{}ms`", activation.event, activation.activate_call),
        None => "Not yet activated".to_owned(),
    };
    let mut markdown = format!("### {}\n\n{state}", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionFeaturesTab#activation"), "Activation"));
    if !runtime_errors.is_empty() {
        markdown += &format!("\n ### {}\n", crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensionFeaturesTab#uncaught errors", "Uncaught Errors ({0})", &[&runtime_errors.len().to_string()]));
        for error in runtime_errors {
            markdown += &format!("$(error)&nbsp;{error}\n\n");
        }
    }
    if !messages.is_empty() {
        markdown += &format!("\n ### {}\n", crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensionFeaturesTab#messaages", "Messages ({0})", &[&messages.len().to_string()]));
        for (severity, message) in messages {
            let icon = match severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Info => "info",
            };
            markdown += &format!("$({icon})&nbsp;{message}\n\n");
        }
    }
    markdown
}

/// `#RRGGBB` (`Color.Format.CSS.formatHex`).
fn format_hex(color: Rgba) -> String {
    let byte = |channel: f32| (channel * 255.).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(color.r), byte(color.g), byte(color.b))
}

const ROW_STRIPE: Rgba = Rgba { r: 130. / 255., g: 130. / 255., b: 130. / 255., a: 0.04 };
const ROW_HOVER: Rgba = Rgba { r: 128. / 255., g: 128. / 255., b: 128. / 255., a: 0.15 };
const CODE_BACKGROUND: Rgba = Rgba { r: 128. / 255., g: 128. / 255., b: 128. / 255., a: 0.17 };

impl Workbench {
    pub(super) fn feature_markdown(&self, id: &str, markdown: &str, cx: &mut Context<Self>) -> Div {
        let blocks = crate::markdown::parse(&crate::markdown::MarkdownString { value: markdown, is_trusted: &Value::Bool(false), support_theme_icons: true, support_html: false });
        let style = MarkdownStyle { font_size: 13., line_height: 19.5, foreground: self.foreground_or("foreground"), link_foreground: self.color("textLink.foreground"), action_handler: None, code_foreground: None, code_background: None, selectable: false, code_font: None };
        self.markdown_blocks(id, &blocks, style, "", cx)
    }

    /// extensionFeaturesTab.ts `renderTable` with extensionEditor.css `table`: the header row and every other row
    /// striped, the hovered data row highlighted, each column `widths` wide (`table_column_widths`).
    pub(super) fn feature_table(&self, path: &std::path::Path, hovered: Option<usize>, headers: &[Cow<'static, str>], rows: &[Vec<Cell>], widths: &[f32], cx: &mut Context<Self>) -> Div {
        let columns = headers.len();
        // `th, td { padding: 2px 16px 2px 4px }`, the last column's `2px 4px`.
        let right_padding = |column: usize| if column + 1 == columns { px(4.) } else { px(16.) };
        let cell = |column: usize| div().flex_none().w(px(widths[column])).pl(px(4.)).pr(right_padding(column)).py(px(2.));
        let mut table = div().flex().flex_col();
        let header_cells = headers.iter().enumerate().map(|(column, header)| cell(column).debug_selector(move || format!("feature-header-{column}")).bg(ROW_STRIPE).font_weight(FontWeight::BOLD).child(header.to_string()));
        table = table.child(div().flex().children(header_cells));
        for (index, row) in rows.iter().enumerate() {
            // `tr:nth-child(odd)` counts the header row first.
            let background = if hovered == Some(index) { Some(ROW_HOVER) } else if index % 2 == 1 { Some(ROW_STRIPE) } else { None };
            let mut table_row = div().flex();
            for (column, content) in row.iter().enumerate() {
                let path = path.to_owned();
                let content = self.feature_cell(&format!("feature-cell-{index}-{column}"), content, cx);
                table_row = table_row.child(
                    cell(column)
                        .id(("feature-cell", index * columns + column))
                        .when_some(background, |cell, background| cell.bg(background))
                        .child(content)
                        .on_hover(cx.listener(move |workbench, hovered: &bool, _, cx| {
                            let Some(editor) = workbench.extension_editors.iter_mut().find(|editor| editor.path == path) else { return };
                            if *hovered {
                                editor.hovered_feature_row = Some(index);
                            } else if editor.hovered_feature_row == Some(index) {
                                editor.hovered_feature_row = None;
                            }
                            cx.notify();
                        })),
                );
            }
            table = table.child(table_row);
        }
        table
    }

    fn feature_cell(&self, id: &str, cell: &Cell, cx: &mut Context<Self>) -> AnyElement {
        match cell {
            Cell::Text(text) => div().child(text.clone()).into_any_element(),
            Cell::Markdown(markdown) => self.feature_markdown(id, markdown, cx).into_any_element(),
            Cell::Keybindings(keybindings) => div()
                .flex()
                .flex_col()
                .children(keybindings.iter().map(|chords| div().flex().children(chords.iter().enumerate().map(|(index, caps)| div().flex().when(index > 0, |chord| chord.ml(px(5.))).children(caps.iter().map(|cap| self.key_cap(cap, false)))))))
                .into_any_element(),
            Cell::Color(color) => {
                // extensionEditor.css `.colorBox`: 0.8em with a 0.1em border, black, light in dark themes.
                let border = if self.theme.kind.is_light() { gpui::rgb(0x000000) } else { gpui::rgb(0xeeeeee) };
                div()
                    .flex()
                    .items_center()
                    .child(div().size(px(10.4)).mx(px(2.6)).border(px(1.3)).border_color(border).bg(*color))
                    .child(div().font_family("Menlo").text_size(px(11.7)).bg(CODE_BACKGROUND).rounded(px(4.)).px(px(4.)).py(px(1.)).child(format_hex(*color)))
                    .into_any_element()
            }
        }
    }
}

/// A table column's widths for CSS auto table layout: its widest unbreakable run and its widest cell on one line.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct ColumnWidths {
    pub min: f32,
    pub max: f32,
}

impl ColumnWidths {
    fn widest(self, other: ColumnWidths) -> ColumnWidths {
        ColumnWidths { min: self.min.max(other.min), max: self.max.max(other.max) }
    }

    fn padded(self, padding: f32) -> ColumnWidths {
        ColumnWidths { min: self.min + padding, max: self.max + padding }
    }
}

/// The widths auto table layout reads from each column of a feature table, the cells' padding included.
pub(super) fn feature_column_widths(headers: &[Cow<'static, str>], rows: &[Vec<Cell>], window: &Window) -> Vec<ColumnWidths> {
    let ui_font = window.text_style().font();
    let bold = gpui::Font { weight: FontWeight::BOLD, ..ui_font.clone() };
    let mut columns: Vec<_> = headers.iter().map(|header| lines_widths(header, &bold, 13., window)).collect();
    for row in rows {
        for (column, cell) in row.iter().enumerate() {
            columns[column] = columns[column].widest(cell_widths(cell, &ui_font, window));
        }
    }
    // `th, td { padding: 2px 16px 2px 4px }`, the last column's `2px 4px`.
    let count = columns.len();
    columns.into_iter().enumerate().map(|(column, widths)| widths.padded(if column + 1 == count { 8. } else { 20. })).collect()
}

/// extensionFeaturesTab.ts: the list keeps its default 200px unless its widest row, `.features-list-measure`'s 24px
/// padding and the item's 10px at each side, needs more (#351760).
pub(super) fn features_list_width<'a>(labels: impl IntoIterator<Item = &'a str>, window: &Window) -> f32 {
    let ui_font = window.text_style().font();
    let widest = labels.into_iter().map(|label| lines_widths(label, &ui_font, 13., window).max).fold(0., f32::max);
    (widest + 44.).ceil().max(200.)
}

fn cell_widths(cell: &Cell, ui_font: &gpui::Font, window: &Window) -> ColumnWidths {
    match cell {
        Cell::Text(text) => lines_widths(text, ui_font, 13., window),
        Cell::Markdown(markdown) => {
            let blocks = crate::markdown::parse(&crate::markdown::MarkdownString { value: markdown, is_trusted: &Value::Bool(false), support_theme_icons: true, support_html: false });
            blocks_widths(&blocks, ui_font, window)
        }
        // quick_input_view.rs `key_cap`: 2px margins, 5px padding and a 1px border around 11px text, at least 24px wide.
        Cell::Keybindings(keybindings) => {
            let cap = |label: &str| 4. + (12. + run_widths(label, &[text_run(label.len(), ui_font.clone())], 11., window).max).max(24.);
            let chords_width = |chords: &Vec<Vec<String>>| chords.iter().map(|caps| caps.iter().map(|label| cap(label)).sum::<f32>()).sum::<f32>() + 5. * chords.len().saturating_sub(1) as f32;
            let width = keybindings.iter().map(chords_width).fold(0., f32::max);
            ColumnWidths { min: width, max: width }
        }
        // The 10.4px swatch with its 2.6px margins, then the hex code with 4px of padding at each side.
        Cell::Color(color) => {
            let hex = format_hex(*color);
            let width = 15.6 + 8. + run_widths(&hex, &[text_run(hex.len(), gpui::font("Menlo"))], 11.7, window).max;
            ColumnWidths { min: width, max: width }
        }
    }
}

/// markdown_view.rs draws paragraphs in the UI font with `code` in Menlo and code blocks in Menlo 12px, unwrapped.
fn blocks_widths(blocks: &[crate::markdown::Block], ui_font: &gpui::Font, window: &Window) -> ColumnWidths {
    use crate::markdown::Block;
    let mut widths = ColumnWidths::default();
    for block in blocks {
        let block_widths = match block {
            Block::Paragraph(inline) | Block::Heading(_, inline) => inline_widths(inline, ui_font, window),
            Block::Code { text, .. } => {
                let width = text.lines().map(|line| run_widths(line, &[text_run(line.len(), gpui::font("Menlo"))], 12., window).max).fold(0., f32::max);
                ColumnWidths { min: width, max: width }
            }
            Block::List { items, .. } => items.iter().map(|item| blocks_widths(item, ui_font, window)).fold(ColumnWidths::default(), ColumnWidths::widest),
            Block::Quote(blocks) => blocks_widths(blocks, ui_font, window),
            Block::Rule => ColumnWidths::default(),
        };
        widths = widths.widest(block_widths);
    }
    widths
}

fn inline_widths(inline: &crate::markdown::Inline, ui_font: &gpui::Font, window: &Window) -> ColumnWidths {
    // A soft break draws as a space, and shaping takes one line.
    let text = inline.text.replace('\n', " ");
    let mut runs = Vec::new();
    let mut offset = 0;
    for span in &inline.spans {
        if span.range.start > offset {
            runs.push(text_run(span.range.start - offset, ui_font.clone()));
        }
        let mut font = if span.code { gpui::font("Menlo") } else { ui_font.clone() };
        if span.bold {
            font.weight = FontWeight::BOLD;
        }
        runs.push(text_run(span.range.len(), font));
        offset = span.range.end;
    }
    if text.len() > offset {
        runs.push(text_run(text.len() - offset, ui_font.clone()));
    }
    run_widths(&text, &runs, 13., window)
}

fn lines_widths(text: &str, font: &gpui::Font, size: f32, window: &Window) -> ColumnWidths {
    text.lines().map(|line| run_widths(line, &[text_run(line.len(), font.clone())], size, window)).fold(ColumnWidths::default(), ColumnWidths::widest)
}

/// One shaped line's width and its widest run between whitespace.
fn run_widths(text: &str, runs: &[gpui::TextRun], size: f32, window: &Window) -> ColumnWidths {
    if text.is_empty() {
        return ColumnWidths::default();
    }
    let line = window.text_system().shape_line(text.to_owned().into(), px(size), runs, None);
    let mut min = 0f32;
    let mut word_start = 0;
    for (index, character) in text.char_indices().chain([(text.len(), ' ')]) {
        if character.is_whitespace() {
            if index > word_start {
                min = min.max(f32::from(line.x_for_index(index) - line.x_for_index(word_start)));
            }
            word_start = index + character.len_utf8();
        }
    }
    ColumnWidths { min, max: f32::from(line.width) }
}

fn text_run(len: usize, font: gpui::Font) -> gpui::TextRun {
    gpui::TextRun { len, font, color: gpui::black(), background_color: None, underline: None, strikethrough: None }
}

/// The width of each column of a feature table in `width`: Chromium's auto layout of a `width: 100%` table, which
/// shares the room over the narrowest columns by how much more each wants, and the room past the widest by their
/// widths; extensionFeaturesTab.ts `fitTableToWidth` when even the narrowest columns are wider than `width`.
pub(super) fn table_column_widths(columns: &[ColumnWidths], width: f32) -> Vec<f32> {
    let min: f32 = columns.iter().map(|column| column.min).sum();
    let max: f32 = columns.iter().map(|column| column.max).sum();
    // Such as before the box is laid out: `fitTableToWidth` leaves the table to its natural layout.
    if width <= 0. {
        return columns.iter().map(|column| column.max).collect();
    }
    if min > width {
        let minimum: Vec<_> = columns.iter().map(|column| column.min).collect();
        return fit_columns_to_width(&minimum, width);
    }
    if max <= width {
        return columns.iter().map(|column| column.max + (width - max) * column.max / max).collect();
    }
    columns.iter().map(|column| column.min + (width - min) * (column.max - column.min) / (max - min)).collect()
}

/// `fitTableToWidth`: columns that need no more than an equal share of `width` keep what they need, and the others
/// share what remains equally, wrapping their long words.
fn fit_columns_to_width(minimum: &[f32], width: f32) -> Vec<f32> {
    let mut ascending = minimum.to_vec();
    ascending.sort_by(f32::total_cmp);
    let mut remaining = width;
    let mut maximum = 0.;
    for (index, column) in ascending.iter().enumerate() {
        maximum = (remaining / (ascending.len() - index) as f32).floor();
        if *column > maximum {
            break;
        }
        remaining -= column;
    }
    minimum.iter().map(|column| column.min(maximum)).collect()
}

#[cfg(test)]
mod tests;
