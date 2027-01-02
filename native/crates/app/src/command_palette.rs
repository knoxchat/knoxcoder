//! The picks of the Command Palette (`AbstractCommandsQuickAccessProvider._getPicks` of
//! platform/quickinput/browser/commandsQuickAccess.ts): commands whose label matches the filter by words, by
//! accent-insensitive substring or by exact id, then "similar commands" by TF-IDF; recently used first.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::LazyLock;

use exthost::scan::ScannedExtension;
use serde_json::Value;

use crate::commands::Commands;
use crate::contextkey::{Context, Expr};
use crate::editor::BLOCK_COMMENT_LINES;
use crate::filters::{Matches, matches_base_contiguous_sub_string, matches_words, try_normalize_to_base};
use crate::keybindings::ExtensionSource;
use crate::notifications::Severity;
use crate::tf_idf::{Document, TfIdfCalculator, normalize_scores};

const TFIDF_THRESHOLD: f64 = 0.5;
const TFIDF_MAX_RESULTS: usize = 5;
/// `CommandsHistory.DEFAULT_COMMANDS_HISTORY_LENGTH`.
pub const DEFAULT_HISTORY_LENGTH: usize = 50;

/// An enabled command of `MenuId.CommandPalette`.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandPick {
    pub id: String,
    /// "Category: Title", or the title alone.
    pub label: String,
    /// `commandAlias`, the label in English. `None` where it is the label itself.
    pub alias: Option<Box<str>>,
    pub category: Option<String>,
    /// `metadata.description`, which the TF-IDF match reads with the label.
    pub description: Option<CommandDescription>,
}

/// commandsQuickAccess.ts shows the translated description and indexes both languages.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandDescription {
    pub value: std::borrow::Cow<'static, str>,
    original: &'static str,
}

#[derive(Debug, PartialEq)]
pub enum PaletteEntry {
    Separator(String),
    Pick(Pick),
}

#[derive(Debug, PartialEq)]
pub struct Pick {
    pub id: String,
    pub label: String,
    /// The command id, when another pick has the same label.
    pub description: Option<String>,
    pub label_highlights: Matches,
    /// The alias, which upstream shows below the label in every language but English (`showAlias`).
    pub detail: Option<String>,
    pub detail_highlights: Matches,
    pub recently_used: bool,
    /// commandsQuickAccess.ts `toCommandPick`: `commandDescription.value` as the row's hover.
    pub tooltip: Option<String>,
}

/// `CommandsHistory`: an LRU of command ids, each with the counter value of its last run.
pub struct CommandsHistory {
    /// Least recently used first.
    entries: Vec<(String, u64)>,
    counter: u64,
    limit: usize,
}

impl CommandsHistory {
    pub fn new(limit: usize) -> CommandsHistory {
        CommandsHistory { entries: Vec::new(), counter: 1, limit }
    }

    pub fn push(&mut self, id: &str) {
        self.entries.retain(|(entry, _)| entry != id);
        self.entries.push((id.to_owned(), self.counter));
        self.counter += 1;
        if self.entries.len() > self.limit {
            self.entries.drain(..self.entries.len() - self.limit);
        }
    }

    pub fn peek(&self, id: &str) -> Option<u64> {
        self.entries.iter().find(|(entry, _)| entry == id).map(|(_, counter)| *counter)
    }

    pub fn remove(&mut self, id: &str) {
        self.entries.retain(|(entry, _)| entry != id);
    }

    /// `CommandsHistory.clearHistory`.
    pub fn clear(&mut self) {
        *self = CommandsHistory::new(self.limit);
    }

    /// The LRU's `limit` setter: the oldest entries past the new limit go.
    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit;
        if self.entries.len() > limit {
            self.entries.drain(..self.entries.len() - limit);
        }
    }

    /// `CommandsHistory.load`: the `commandPalette.mru.cache` and `commandPalette.mru.counter` storage values.
    /// A cache written before `usesLRU` lists its entries in any order, so they are sorted by counter.
    pub fn load(cache: Option<&str>, counter: Option<&str>, limit: usize) -> CommandsHistory {
        let mut history = CommandsHistory::new(limit);
        let serialized = cache.and_then(|raw| match serde_json::from_str::<Value>(raw) {
            Ok(value) => Some(value),
            Err(error) => {
                eprintln!("[CommandsHistory] invalid data: {error}");
                None
            }
        });
        if let Some(serialized) = serialized {
            let mut entries: Vec<(String, u64)> = serialized["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|entry| Some((entry["key"].as_str()?.to_owned(), entry["value"].as_u64()?)))
                .collect();
            if serialized["usesLRU"] != true {
                entries.sort_by_key(|(_, counter)| *counter);
            }
            for (id, counter) in entries {
                history.entries.retain(|(entry, _)| *entry != id);
                history.entries.push((id, counter));
            }
            history.set_limit(limit);
        }
        if let Some(counter) = counter.and_then(|raw| raw.parse().ok()) {
            history.counter = counter;
        }
        history
    }

    /// `CommandsHistory.saveState`: the cache and the counter as `load` reads them.
    pub fn serialize(&self) -> (String, String) {
        let entries: Vec<Value> = self.entries.iter().map(|(key, value)| serde_json::json!({ "key": key, "value": value })).collect();
        (serde_json::json!({ "usesLRU": true, "entries": entries }).to_string(), self.counter.to_string())
    }
}

struct Candidate<'a> {
    command: &'a CommandPick,
    label_highlights: Matches,
    alias_highlights: Matches,
    tf_idf_score: Option<f64>,
}

pub fn command_picks(commands: &[CommandPick], filter: &str, history: &CommandsHistory, tf_idf: &mut CommandsTfIdf) -> Vec<PaletteEntry> {
    let mut tf_idf_scores = None;
    let mut candidates = Vec::new();
    for command in commands {
        let label_highlights = word_filter(filter, &command.label);
        let alias_highlights = command.alias.as_ref().and_then(|alias| word_filter(filter, alias));
        if label_highlights.is_some() || alias_highlights.is_some() {
            candidates.push(Candidate { command, label_highlights: label_highlights.unwrap_or_default(), alias_highlights: alias_highlights.unwrap_or_default(), tf_idf_score: None });
        } else if filter == command.id {
            candidates.push(Candidate { command, label_highlights: Vec::new(), alias_highlights: Vec::new(), tf_idf_score: None });
        } else if filter.encode_utf16().count() >= 3 {
            let scores = tf_idf_scores.get_or_insert_with(|| tf_idf.scores(commands, filter));
            if let Some(score) = scores.iter().find(|score| score.key == command.id) {
                candidates.push(Candidate { command, label_highlights: Vec::new(), alias_highlights: Vec::new(), tf_idf_score: Some(score.score) });
            }
        }
    }
    let developer = crate::nls::localize_key(Some("vs/platform/action/common/actionCommonCategories#developer"), "Developer");
    candidates.sort_by(|a, b| compare(a, b, history, &developer));

    let mut entries = Vec::new();
    let mut add_other_separator = false;
    let mut add_suggested_separator = true;
    for (index, candidate) in candidates.iter().enumerate() {
        let recently_used = history.peek(&candidate.command.id).is_some();
        if index == 0 && recently_used {
            entries.push(PaletteEntry::Separator(crate::nls::localize_key(Some("vs/platform/quickinput/browser/commandsQuickAccess#recentlyUsed"), "recently used").into_owned()));
            add_other_separator = true;
        }
        if add_suggested_separator && candidate.tf_idf_score.is_some() {
            entries.push(PaletteEntry::Separator(crate::nls::localize_key(Some("vs/platform/quickinput/browser/commandsQuickAccess#suggested"), "similar commands").into_owned()));
            add_suggested_separator = false;
        }
        if add_other_separator && candidate.tf_idf_score.is_none() && !recently_used {
            entries.push(PaletteEntry::Separator(crate::nls::localize_key(Some("vs/platform/quickinput/browser/commandsQuickAccess#morecCommands"), "other commands").into_owned()));
            add_other_separator = false;
        }
        let label = &candidate.command.label;
        let duplicate = candidates.iter().filter(|other| other.command.label == *label).count() > 1;
        entries.push(PaletteEntry::Pick(Pick {
            id: candidate.command.id.clone(),
            label: label.clone(),
            description: duplicate.then(|| candidate.command.id.clone()),
            label_highlights: candidate.label_highlights.clone(),
            detail: candidate.command.alias.as_deref().map(str::to_owned),
            detail_highlights: candidate.alias_highlights.clone(),
            recently_used,
            tooltip: candidate.command.description.as_ref().map(|description| description.value.to_string()),
        }));
    }
    entries
}

/// An item of `MenuId.CommandPalette`: shown while `when` holds, enabled while `precondition` holds.
#[derive(Clone, Debug)]
pub struct MenuItem {
    pub id: String,
    pub title: String,
    pub category: Option<String>,
    /// The label in English, where the title or the category is translated (`named_in_english`).
    pub alias: Option<Box<str>>,
    /// `metadata.description`: the localized value and its English original for TF-IDF.
    pub description: Option<CommandDescription>,
    pub when: Option<Expr>,
    pub precondition: Option<Expr>,
    /// The extension that contributed the command (`ICommandAction.source`).
    pub source: Option<ExtensionSource>,
}

/// The reference's command titles and `MenuId.CommandPalette` items without the extensions' ones, dumped from
/// 1.147.0 by port/tools/reference/ref-commands. `labels` is what the Keyboard Shortcuts editor shows for each command id.
/// The dump's `productService.nameShort` (the update commands' category) and `applicationName` (the Shell Command
/// titles) become the port's, and so does the "VS Code" of the descriptions.
pub(crate) static REFERENCE: LazyLock<Value> = LazyLock::new(|| {
    let application_name = format!("'{}'", crate::product::get("applicationName").as_str().expect("product.json has applicationName"));
    let reference = include_str!("command_palette/reference-commands.json").replace("Code - OSS Dev", crate::product::name_short()).replace("'code-oss'", &application_name).replace("VS Code", crate::product::name_long());
    serde_json::from_str(&reference).expect("valid JSON")
});

impl MenuItem {
    /// "Category: Title"; upstream tests the category for truthiness, so emmet's `"category": ""` shows the title alone.
    pub fn label(&self) -> String {
        match &self.category {
            Some(category) if !category.is_empty() => crate::nls::localize_args("vs/workbench/contrib/quickaccess/browser/commandsQuickAccess#commandWithCategory", "{0}: {1}", &[category, &self.title]),
            _ => self.title.clone(),
        }
    }

    /// `getGlobalCommandPicks`: the alias of `ILocalizedString.original`, the English title and category.
    pub fn named_in_english(mut self, title: &str, category: Option<&str>) -> MenuItem {
        if self.title != title || self.category.as_deref() != category {
            self.alias = Some(match category {
                Some(category) if !category.is_empty() => format!("{category}: {title}").into(),
                _ => title.into(),
            });
        }
        self
    }
}

/// The reference's label of a workbench or editor command: `MenuRegistry.getCommand`'s title, else the command
/// palette item's, else the editor action's (keybindingsEditor.ts `getActionsLabels`).
pub fn reference_label(id: &str) -> Option<&'static str> {
    REFERENCE["labels"][id]
        .as_str()
        .or_else(|| (id == BLOCK_COMMENT_LINES).then_some("Toggle Block Comment Around Lines"))
        .or_else(|| (cfg!(target_os = "linux") && id == PASTE_SELECTION).then_some("Terminal: Paste Selection into Active Terminal"))
        .or_else(|| (cfg!(not(target_os = "macos")) && id == crate::menus::TOGGLE_MENU_BAR).then_some("View: Toggle Menu Bar"))
}

/// terminal.clipboard.contribution.ts registers `pasteSelection` (f1) only on Linux, so the reference's dump, made on
/// macOS, has neither its label nor its item.
const PASTE_SELECTION: &str = "workbench.action.terminal.pasteSelection";

/// Whether the reference registers `id` with `metadata.args` (`ICommandMetadata`).
pub fn has_args_metadata(id: &str) -> bool {
    REFERENCE["commandsWithArgs"].as_array().expect("an array").iter().any(|with_args| with_args == id)
}

/// viewsService.ts registerFocusViewAction formats the translated view name. The
/// reference dump may have only the already formatted title and no template key.
fn palette_text<'a>(id: &str, key: Option<&str>, english: &'a str) -> std::borrow::Cow<'a, str> {
    const FOCUS: &str = "vs/workbench/services/views/browser/viewsService#focus view";
    let view = if let Some(view) = id.strip_suffix(".focus")
        && key.is_none_or(|key| key == FOCUS)
        && let Some(name) = english.strip_prefix("Focus on ").and_then(|title| title.strip_suffix(" View"))
    {
        Some((view, name, FOCUS, "Focus on {0} View"))
    } else if key.is_none() && let Some(name) = english.strip_prefix("Show ") && REFERENCE["nlsKeys"][id][name].is_string() {
        Some((id, name, "vs/workbench/services/views/browser/viewsService#show view", "Show {0}"))
    } else if key.is_none() && let Some(name) = english.strip_prefix("Toggle ") && REFERENCE["nlsKeys"][id][name].is_string() {
        Some((id, name, "vs/workbench/services/views/browser/viewsService#toggle view", "Toggle {0}"))
    } else {
        None
    };
    if let Some((view, name, template_key, default)) = view {
        let template = crate::nls::localize_key(Some(template_key), default);
        if template.contains("{0}") {
            return std::borrow::Cow::Owned(template.replace("{0}", &crate::nls::localize_in(view, name)));
        }
        return std::borrow::Cow::Borrowed(english);
    }
    crate::nls::localize_formatted(key, english)
}

/// `MenuRegistry.getMenuItems(MenuId.CommandPalette)`: the workbench's items, the extensions'
/// `contributes.menus.commandPalette` entries, then every other contributed command (`_appendImplicitItems`).
/// The workbench's items are the reference's; `enabled_commands` leaves out those the port does not register.
pub fn menu(extensions: &[ScannedExtension]) -> Vec<MenuItem> {
    let text = |value: &Value| value.as_str().map(str::to_string);
    let mut items: Vec<MenuItem> = REFERENCE["commandPalette"]
        .as_array()
        .expect("an array")
        .iter()
        .map(|item| {
            let command = MenuItem {
                id: text(&item["id"]).expect("an id"),
                title: item["title"].as_str().map(|title| palette_text(item["id"].as_str().unwrap_or_default(), item["titleKey"].as_str(), title).into_owned()).unwrap_or_default(),
                category: text(&item["category"]).map(|category| crate::nls::localize_key(item["categoryKey"].as_str(), &category).into_owned()),
                description: item["description"].as_str().map(|original| CommandDescription {
                    value: palette_text(item["id"].as_str().unwrap_or_default(), item["descriptionKey"].as_str(), original),
                    original,
                }),
                when: item["when"].as_str().and_then(Expr::deserialize),
                precondition: item["precondition"].as_str().and_then(Expr::deserialize),
                source: None,
                alias: None,
            };
            command.named_in_english(item["title"].as_str().unwrap_or_default(), item["category"].as_str())
        })
        .collect();
    // update.contribution.ts `ShowReleaseNotesAction` (f1), registered only with product.json `releaseNotesUrl`, which the reference has not.
    if crate::product::get("releaseNotesUrl").is_string() {
        let category = Some(crate::product::name_short().to_owned());
        items.push(MenuItem { id: "update.showCurrentReleaseNotes".into(), title: crate::nls::localize_key(Some("vs/workbench/contrib/update/browser/update.contribution#showReleaseNotes"), "Show Release Notes").into_owned(), category: category.clone(), alias: None, description: None, when: None, precondition: None, source: None }.named_in_english("Show Release Notes", category.as_deref()));
    }
    // KnoxCoder's updateModal.ts.
    let category = Some(crate::product::name_short().to_owned());
    items.push(MenuItem { id: crate::workbench::update_modal::SHOW_UPDATE_MODAL.into(), title: crate::workbench::update_modal::command_title(), category: category.clone(), alias: None, description: None, when: None, precondition: None, source: None }.named_in_english(crate::workbench::update_modal::COMMAND_TITLE, category.as_deref()));
    for (id, category, title) in crate::workbench::knox::PALETTE_COMMANDS {
        let when = if id == crate::workbench::knox::TOGGLE_COLOR_THEME { None } else { Expr::deserialize("knoxEnabled") };
        items.push(MenuItem { id: id.into(), title: crate::workbench::knox::text(id, title).into_owned(), category: category.map(str::to_owned), alias: None, description: None, when, precondition: None, source: None }.named_in_english(title, category));
    }
    // chatLanguageModelActions.ts: upstream has it only with its chat.
    let category = Some(crate::nls::localize_key(Some("vs/workbench/contrib/chat/browser/actions/chatActions#chat.category"), "Chat").into_owned());
    items.push(MenuItem { id: crate::workbench::language_models::access::MANAGE_ACCESS.into(), title: crate::workbench::language_models::access::command_title(), category, alias: None, description: None, when: None, precondition: None, source: None }.named_in_english(crate::workbench::language_models::access::COMMAND_TITLE, Some("Chat")));
    items.extend(crate::workbench::authentication::palette_commands());
    items.push(MenuItem { id: crate::workbench::manage_stores::MANAGE_STORES.into(), title: "Manage Stores...".into(), category: Some(crate::nls::localize_key(Some("vs/workbench/contrib/extensions/common/extensions#extensions"), "Extensions").into_owned()), alias: None, description: None, when: None, precondition: None, source: None }.named_in_english("Manage Stores...", Some("Extensions")));
    // layoutActions.ts `ToggleMenubarAction` (f1), registered on Windows and Linux only, so the reference's dump, made on
    // macOS, has no item for it.
    #[cfg(not(target_os = "macos"))]
    items.push(MenuItem {
        id: crate::menus::TOGGLE_MENU_BAR.into(),
        title: crate::nls::localize_key(Some("vs/workbench/browser/actions/layoutActions#toggleMenuBar"), "Toggle Menu Bar").into_owned(),
        category: Some(crate::nls::localize_key(Some("vs/platform/action/common/actionCommonCategories#view"), "View").into_owned()),
        alias: None,
        description: None,
        when: Expr::deserialize("!isSessionsWindow"),
        precondition: Expr::deserialize("!isSessionsWindow"),
        source: None,
    }.named_in_english("Toggle Menu Bar", Some("View")));
    items.push(MenuItem { id: crate::workbench::add_gitignore::ADD_GITIGNORE.into(), title: "Add Gitignore".into(), category: None, alias: None, description: None, when: None, precondition: None, source: None });
    // terminal.clipboard.contribution.ts `terminalAvailableWhenClause`, the precondition and so the f1 item's `when`.
    #[cfg(target_os = "linux")]
    let available = "terminalHasBeenCreated || terminalProcessSupported";
    #[cfg(target_os = "linux")]
    items.push(MenuItem {
        id: PASTE_SELECTION.into(),
        title: crate::nls::localize_key(Some("vs/workbench/contrib/terminalContrib/clipboard/browser/terminal.clipboard.contribution#workbench.action.terminal.pasteSelection"), "Paste Selection into Active Terminal").into_owned(),
        category: Some(crate::nls::localize_key(Some("vs/workbench/contrib/terminal/common/terminalStrings#terminalCategory"), "Terminal").into_owned()),
        alias: None,
        description: None,
        when: Expr::deserialize(available),
        precondition: Expr::deserialize(available),
        source: None,
    }.named_in_english("Paste Selection into Active Terminal", Some("Terminal")));
    append_extensions(&mut items, extensions);
    items
}

/// Add explicit menu entries first, then commands without an entry, in registration order.
pub fn append_extensions(items: &mut Vec<MenuItem>, extensions: &[ScannedExtension]) {
    let mut commands: Vec<MenuItem> = Vec::new();
    for extension in extensions {
        for command in contributed_commands(extension) {
            // menusExtensionPoint.ts `handleCommand`: an id `MenuRegistry.getCommand` already knows.
            let owner = commands.iter().rev().find(|known| known.id == command.id).and_then(|known| known.source.as_ref()).and_then(|source| extensions.iter().find(|owner| owner.id == source.id));
            let message = match owner {
                Some(owner) => Some(crate::nls::localize_args("vs/workbench/services/actions/common/menusExtensionPoint#dup1", "Command `{0}` already registered by {1} ({2})", &[&command.id, owner.description["displayName"].as_str().or(owner.description["name"].as_str()).unwrap_or_default(), &owner.id])),
                None if REFERENCE["menuCommands"].as_array().expect("an array").iter().any(|id| *id == command.id) => Some(crate::nls::localize_args("vs/workbench/services/actions/common/menusExtensionPoint#dup0", "Command `{0}` already registered", &[&command.id])),
                None => None,
            };
            if let Some(message) = message {
                crate::perf::extension_point_message(&extension.id, Severity::Info, message);
            }
            commands.push(command);
        }
    }
    for extension in extensions {
        for entry in extension.description["contributes"]["menus"]["commandPalette"].as_array().into_iter().flatten() {
            // menusExtensionPoint.ts skips entries of commands nobody contributes.
            let Some(command) = entry["command"].as_str().and_then(|id| commands.iter().find(|command| command.id == id)) else { continue };
            let when = entry["when"].as_str().and_then(Expr::deserialize);
            items.push(MenuItem { when, ..command.clone() });
        }
    }
    for command in commands {
        if !items.iter().any(|item| item.id == command.id) {
            items.push(command);
        }
    }
}

/// `contributes.commands` as `MenuRegistry.addCommand` gets them: the `enablement` is the precondition.
pub fn contributed_commands(extension: &ScannedExtension) -> Vec<MenuItem> {
    let commands = match &extension.description["contributes"]["commands"] {
        Value::Array(commands) => commands.iter().collect(),
        Value::Null => Vec::new(),
        command => vec![command],
    };
    let localized = |value: &Value| value.as_str().or_else(|| value["value"].as_str()).map(str::to_string);
    let mut items = Vec::new();
    for command in commands {
        if let Err(message) = validate_command(command) {
            crate::perf::extension_point_message(&extension.id, Severity::Error, message);
            continue;
        }
        let (Some(id), Some(title)) = (command["command"].as_str(), localized(&command["title"])) else { unreachable!("validate_command checked both") };
        let item = MenuItem {
            id: id.to_string(),
            title,
            category: localized(&command["category"]),
            alias: None,
            description: None,
            when: None,
            precondition: command["enablement"].as_str().and_then(Expr::deserialize),
            source: Some(ExtensionSource::of(extension)),
        };
        // A title that is a string has no alias, also where its category has one.
        items.push(match command["title"]["original"].as_str() {
            Some(title) => {
                let category = command["category"]["original"].as_str().map(str::to_owned).or_else(|| item.category.clone());
                item.named_in_english(title, category.as_deref())
            }
            None => item,
        });
    }
    items
}

/// menusExtensionPoint.ts `isValidCommand`; JSON null stands for undefined.
fn validate_command(command: &Value) -> Result<(), String> {
    let falsy_or_whitespace = |value: &Value| value.as_str().is_none_or(|text| text.trim().is_empty());
    let truthy = |value: &Value| match value {
        Value::Null | Value::Bool(false) => false,
        Value::Number(number) => number.as_f64() != Some(0.),
        Value::String(text) => !text.is_empty(),
        _ => true,
    };
    let localized_string = |value: &Value, property: &str| match value {
        Value::Null => Err(crate::nls::localize_args("vs/workbench/services/actions/common/menusExtensionPoint#requireStringOrObject", "property `{0}` is mandatory and must be of type `string` or `object`", &[property])),
        Value::String(_) if falsy_or_whitespace(value) => Err(crate::nls::localize_args("vs/workbench/services/actions/common/menusExtensionPoint#requirestring", "property `{0}` is mandatory and must be of type `string`", &[property])),
        Value::String(_) => Ok(()),
        _ if falsy_or_whitespace(&value["original"]) || falsy_or_whitespace(&value["value"]) => Err(crate::nls::localize_args("vs/workbench/services/actions/common/menusExtensionPoint#requirestrings", "properties `{0}` and `{1}` are mandatory and must be of type `string`", &[&format!("{property}.value"), &format!("{property}.original")])),
        _ => Ok(()),
    };
    if !truthy(command) {
        return Err(crate::nls::localize_key(Some("vs/workbench/services/actions/common/menusExtensionPoint#nonempty"), "expected non-empty value.").into_owned());
    }
    if falsy_or_whitespace(&command["command"]) {
        return Err(crate::nls::localize_args("vs/workbench/services/actions/common/menusExtensionPoint#requirestring", "property `{0}` is mandatory and must be of type `string`", &["command"]));
    }
    localized_string(&command["title"], "title")?;
    if truthy(&command["shortTitle"]) {
        localized_string(&command["shortTitle"], "shortTitle")?;
    }
    if truthy(&command["enablement"]) && !command["enablement"].is_string() {
        return Err(crate::nls::localize_args("vs/workbench/services/actions/common/menusExtensionPoint#optstring", "property `{0}` can be omitted or must be of type `string`", &["precondition"]));
    }
    if truthy(&command["category"]) {
        localized_string(&command["category"], "category")?;
    }
    let icon = &command["icon"];
    if !icon.is_null() && !icon.is_string() && !(icon["dark"].is_string() && icon["light"].is_string()) {
        return Err(crate::nls::localize_key(Some("vs/workbench/services/actions/common/menusExtensionPoint#opticon"), "property `icon` can be omitted or must be either a string or a literal like `{dark, light}`").into_owned());
    }
    Ok(())
}

/// `getGlobalCommandPicks`: the items whose `when` holds and that are enabled, labelled "Category: Title".
/// A workbench item shows only when the port registers its command.
pub fn enabled_commands(menu: &[MenuItem], context: &dyn Context, commands: &Commands) -> Vec<CommandPick> {
    let holds = |expr: &Option<Expr>| expr.as_ref().is_none_or(|expr| expr.evaluate(context));
    let mut picks = Vec::new();
    for item in menu {
        if (item.source.is_none() && commands.get(&item.id).is_none()) || !holds(&item.when) || !holds(&item.precondition) {
            continue;
        }
        picks.push(CommandPick { id: item.id.clone(), label: strip_icons(&item.label()), alias: item.alias.clone(), category: item.category.clone(), description: item.description.clone() });
    }
    picks
}

/// The `EditorAction`s of the active editor this port runs, by id, label, upstream localization key and precondition (findController.ts,
/// folding.ts, multicursor.ts, linesOperations.ts, indentation.ts, comment.ts).
pub const EDITOR_ACTIONS: &[(&str, &str, &str, Option<&str>)] = &[
    ("editor.unfold", "Unfold", "vs/editor/contrib/folding/browser/folding#unfoldAction.label", Some("foldingEnabled")),
    ("editor.unfoldRecursively", "Unfold Recursively", "vs/editor/contrib/folding/browser/folding#unFoldRecursivelyAction.label", Some("foldingEnabled")),
    ("editor.fold", "Fold", "vs/editor/contrib/folding/browser/folding#foldAction.label", Some("foldingEnabled")),
    ("editor.toggleFold", "Toggle Fold", "vs/editor/contrib/folding/browser/folding#toggleFoldAction.label", Some("foldingEnabled")),
    ("editor.foldRecursively", "Fold Recursively", "vs/editor/contrib/folding/browser/folding#foldRecursivelyAction.label", Some("foldingEnabled")),
    ("editor.toggleFoldRecursively", "Toggle Fold Recursively", "vs/editor/contrib/folding/browser/folding#toggleFoldRecursivelyAction.label", Some("foldingEnabled")),
    ("editor.foldAllBlockComments", "Fold All Block Comments", "vs/editor/contrib/folding/browser/folding#foldAllBlockComments.label", Some("foldingEnabled")),
    ("editor.foldAllMarkerRegions", "Fold All Regions", "vs/editor/contrib/folding/browser/folding#foldAllMarkerRegions.label", Some("foldingEnabled")),
    ("editor.unfoldAllMarkerRegions", "Unfold All Regions", "vs/editor/contrib/folding/browser/folding#unfoldAllMarkerRegions.label", Some("foldingEnabled")),
    ("editor.foldAllExcept", "Fold All Except Selected", "vs/editor/contrib/folding/browser/folding#foldAllExcept.label", Some("foldingEnabled")),
    ("editor.unfoldAllExcept", "Unfold All Except Selected", "vs/editor/contrib/folding/browser/folding#unfoldAllExcept.label", Some("foldingEnabled")),
    ("editor.foldAll", "Fold All", "vs/editor/contrib/folding/browser/folding#foldAllAction.label", Some("foldingEnabled")),
    ("editor.unfoldAll", "Unfold All", "vs/editor/contrib/folding/browser/folding#unfoldAllAction.label", Some("foldingEnabled")),
    ("editor.gotoParentFold", "Go to Parent Fold", "vs/editor/contrib/folding/browser/folding#gotoParentFold.label", Some("foldingEnabled")),
    ("editor.gotoPreviousFold", "Go to Previous Folding Range", "vs/editor/contrib/folding/browser/folding#gotoPreviousFold.label", Some("foldingEnabled")),
    ("editor.gotoNextFold", "Go to Next Folding Range", "vs/editor/contrib/folding/browser/folding#gotoNextFold.label", Some("foldingEnabled")),
    ("editor.createFoldingRangeFromSelection", "Create Folding Range from Selection", "vs/editor/contrib/folding/browser/folding#createManualFoldRange.label", Some("foldingEnabled")),
    ("editor.removeManualFoldingRanges", "Remove Manual Folding Ranges", "vs/editor/contrib/folding/browser/folding#removeManualFoldingRanges.label", Some("foldingEnabled")),
    ("editor.toggleImportFold", "Toggle Import Fold", "vs/editor/contrib/folding/browser/folding#toggleImportFold.label", Some("foldingEnabled")),
    ("editor.foldLevel1", "Fold Level 1", "vs/editor/contrib/folding/browser/folding#foldLevelAction.label", Some("foldingEnabled")),
    ("editor.foldLevel2", "Fold Level 2", "vs/editor/contrib/folding/browser/folding#foldLevelAction.label", Some("foldingEnabled")),
    ("editor.foldLevel3", "Fold Level 3", "vs/editor/contrib/folding/browser/folding#foldLevelAction.label", Some("foldingEnabled")),
    ("editor.foldLevel4", "Fold Level 4", "vs/editor/contrib/folding/browser/folding#foldLevelAction.label", Some("foldingEnabled")),
    ("editor.foldLevel5", "Fold Level 5", "vs/editor/contrib/folding/browser/folding#foldLevelAction.label", Some("foldingEnabled")),
    ("editor.foldLevel6", "Fold Level 6", "vs/editor/contrib/folding/browser/folding#foldLevelAction.label", Some("foldingEnabled")),
    ("editor.foldLevel7", "Fold Level 7", "vs/editor/contrib/folding/browser/folding#foldLevelAction.label", Some("foldingEnabled")),
    ("editor.action.insertCursorAbove", "Add Cursor Above", "vs/editor/contrib/multicursor/browser/multicursor#mutlicursor.insertAbove", None),
    ("editor.action.insertCursorBelow", "Add Cursor Below", "vs/editor/contrib/multicursor/browser/multicursor#mutlicursor.insertBelow", None),
    ("editor.action.insertCursorAtEndOfEachLineSelected", "Add Cursors to Line Ends", "vs/editor/contrib/multicursor/browser/multicursor#mutlicursor.insertAtEndOfEachLineSelected", None),
    ("editor.action.addCursorsToBottom", "Add Cursors to Bottom", "vs/editor/contrib/multicursor/browser/multicursor#mutlicursor.addCursorsToBottom", None),
    ("editor.action.addCursorsToTop", "Add Cursors to Top", "vs/editor/contrib/multicursor/browser/multicursor#mutlicursor.addCursorsToTop", None),
    ("editor.action.focusNextCursor", "Focus Next Cursor", "vs/editor/contrib/multicursor/browser/multicursor#mutlicursor.focusNextCursor", None),
    ("editor.action.focusPreviousCursor", "Focus Previous Cursor", "vs/editor/contrib/multicursor/browser/multicursor#mutlicursor.focusPreviousCursor", None),
    ("editor.action.addSelectionToNextFindMatch", "Add Selection to Next Find Match", "vs/editor/contrib/multicursor/browser/multicursor#addSelectionToNextFindMatch", None),
    ("editor.action.addSelectionToPreviousFindMatch", "Add Selection to Previous Find Match", "vs/editor/contrib/multicursor/browser/multicursor#addSelectionToPreviousFindMatch", None),
    ("editor.action.moveSelectionToNextFindMatch", "Move Last Selection to Next Find Match", "vs/editor/contrib/multicursor/browser/multicursor#moveSelectionToNextFindMatch", None),
    ("editor.action.moveSelectionToPreviousFindMatch", "Move Last Selection to Previous Find Match", "vs/editor/contrib/multicursor/browser/multicursor#moveSelectionToPreviousFindMatch", None),
    ("editor.action.selectHighlights", "Select All Occurrences of Find Match", "vs/editor/contrib/multicursor/browser/multicursor#selectAllOccurrencesOfFindMatch", None),
    ("editor.action.resetSuggestSize", "Reset Suggest Widget Size", "vs/editor/contrib/suggest/browser/suggestController#suggest.reset.label", None),
    ("editor.action.changeAll", "Change All Occurrences", "vs/editor/contrib/multicursor/browser/multicursor#changeAll.label", Some("!editorReadonly && editorTextFocus")),
    ("editor.action.rename", "Rename Symbol", "vs/editor/contrib/rename/browser/rename#rename.label", Some("!editorReadonly && editorHasRenameProvider")),
    ("editor.action.linkedEditing", "Start Linked Editing", "vs/editor/contrib/linkedEditing/browser/linkedEditing#linkedEditing.label", Some("!editorReadonly && editorHasRenameProvider")),
    ("editor.inlayHints.Reset", "Reset Language Status Interaction Counter", "vs/workbench/contrib/languageStatus/browser/languageStatus#reset", None),
    ("editor.action.formatDocument", "Format Document", "vs/editor/contrib/format/browser/formatActions#formatDocument.label", Some("!inCompositeEditor && !editorReadonly && editorHasDocumentFormattingProvider")),
    ("editor.action.formatSelection", "Format Selection", "vs/editor/contrib/format/browser/formatActions#formatSelection.label", Some("!editorReadonly && editorHasDocumentSelectionFormattingProvider")),
    ("editor.action.formatDocument.multiple", "Format Document With...", "vs/workbench/contrib/format/browser/formatActionsMultiple#formatDocument.label.multiple", Some("!editorReadonly && editorHasMultipleDocumentFormattingProvider")),
    ("editor.action.formatSelection.multiple", "Format Selection With...", "vs/workbench/contrib/format/browser/formatActionsMultiple#formatSelection.label.multiple", Some("!editorReadonly && editorHasMultipleDocumentSelectionFormattingProvider")),
    ("editor.action.formatDocument.none", "Format Document", "vs/workbench/contrib/format/browser/formatActionsNone#formatDocument.label.multiple", Some("!editorReadonly && !editorHasDocumentFormattingProvider")),
    ("editor.action.formatChanges", "Format Modified Lines", "vs/workbench/contrib/format/browser/formatModified#formatChanges", Some("!editorReadonly && editorHasDocumentSelectionFormattingProvider")),
    ("editor.action.indentationToSpaces", "Convert Indentation to Spaces", "vs/editor/contrib/indentation/browser/indentation#indentationToSpaces", Some("!editorReadonly")),
    ("editor.action.indentationToTabs", "Convert Indentation to Tabs", "vs/editor/contrib/indentation/browser/indentation#indentationToTabs", Some("!editorReadonly")),
    ("editor.action.indentUsingTabs", "Indent Using Tabs", "vs/editor/contrib/indentation/browser/indentation#indentUsingTabs", None),
    ("editor.action.indentUsingSpaces", "Indent Using Spaces", "vs/editor/contrib/indentation/browser/indentation#indentUsingSpaces", None),
    ("editor.action.changeTabDisplaySize", "Change Tab Display Size", "vs/editor/contrib/indentation/browser/indentation#changeTabDisplaySize", None),
    ("editor.action.detectIndentation", "Detect Indentation from Content", "vs/editor/contrib/indentation/browser/indentation#detectIndentation", None),
    ("editor.action.reindentlines", "Reindent Lines", "vs/editor/contrib/indentation/browser/indentation#editor.reindentlines", Some("!editorReadonly")),
    ("editor.action.smartSelect.expand", "Expand Selection", "vs/editor/contrib/smartSelect/browser/smartSelect#smartSelect.expand", None),
    ("editor.action.smartSelect.shrink", "Shrink Selection", "vs/editor/contrib/smartSelect/browser/smartSelect#smartSelect.shrink", None),
    // copyPasteContribution.ts
    ("editor.action.pasteAs", "Paste As...", "vs/editor/contrib/dropOrPasteInto/browser/copyPasteContribution#pasteAs", Some("!editorReadonly")),
    ("editor.action.pasteAsText", "Paste as Text", "vs/editor/contrib/dropOrPasteInto/browser/copyPasteContribution#pasteAsText", Some("!editorReadonly")),
    ("cursorUndo", "Cursor Undo", "vs/editor/contrib/cursorUndo/browser/cursorUndo#cursor.undo", None),
    ("cursorRedo", "Cursor Redo", "vs/editor/contrib/cursorUndo/browser/cursorUndo#cursor.redo", None),
    ("editor.action.reindentselectedlines", "Reindent Selected Lines", "vs/editor/contrib/indentation/browser/indentation#editor.reindentselectedlines", Some("!editorReadonly")),
    ("editor.action.trimTrailingWhitespace", "Trim Trailing Whitespace", "vs/editor/contrib/linesOperations/browser/linesOperations#lines.trimTrailingWhitespace", Some("!editorReadonly")),
    ("editor.action.insertFinalNewLine", "Insert Final New Line", "vs/editor/contrib/insertFinalNewLine/browser/insertFinalNewLine#insertFinalNewLine", Some("!editorReadonly")),
    ("deleteAllLeft", "Delete All Left", "vs/editor/contrib/linesOperations/browser/linesOperations#lines.deleteAllLeft", Some("!editorReadonly")),
    ("deleteAllRight", "Delete All Right", "vs/editor/contrib/linesOperations/browser/linesOperations#lines.deleteAllRight", Some("!editorReadonly")),
    ("editor.action.copyLinesUpAction", "Copy Line Up", "vs/editor/contrib/linesOperations/browser/linesOperations#lines.copyUp", Some("!editorReadonly")),
    ("editor.action.copyLinesDownAction", "Copy Line Down", "vs/editor/contrib/linesOperations/browser/linesOperations#lines.copyDown", Some("!editorReadonly")),
    ("editor.action.duplicateSelection", "Duplicate Selection", "vs/editor/contrib/linesOperations/browser/linesOperations#duplicateSelection", Some("!editorReadonly")),
    ("editor.action.moveLinesUpAction", "Move Line Up", "vs/editor/contrib/linesOperations/browser/linesOperations#lines.moveUp", Some("!editorReadonly")),
    ("editor.action.moveLinesDownAction", "Move Line Down", "vs/editor/contrib/linesOperations/browser/linesOperations#lines.moveDown", Some("!editorReadonly")),
    ("editor.action.sortLinesAscending", "Sort Lines Ascending", "vs/editor/contrib/linesOperations/browser/linesOperations#lines.sortAscending", Some("!editorReadonly")),
    ("editor.action.sortLinesDescending", "Sort Lines Descending", "vs/editor/contrib/linesOperations/browser/linesOperations#lines.sortDescending", Some("!editorReadonly")),
    ("editor.action.removeDuplicateLines", "Delete Duplicate Lines", "vs/editor/contrib/linesOperations/browser/linesOperations#lines.deleteDuplicates", Some("!editorReadonly")),
    ("editor.action.reverseLines", "Reverse lines", "vs/editor/contrib/linesOperations/browser/linesOperations#lines.reverseLines", Some("!editorReadonly")),
    ("editor.action.deleteLines", "Delete Line", "vs/editor/contrib/linesOperations/browser/linesOperations#lines.delete", Some("!editorReadonly")),
    ("editor.action.indentLines", "Indent Line", "vs/editor/contrib/linesOperations/browser/linesOperations#lines.indent", Some("!editorReadonly")),
    ("editor.action.outdentLines", "Outdent Line", "vs/editor/contrib/linesOperations/browser/linesOperations#lines.outdent", Some("!editorReadonly")),
    ("editor.action.insertLineBefore", "Insert Line Above", "vs/editor/contrib/linesOperations/browser/linesOperations#lines.insertBefore", Some("!editorReadonly")),
    ("editor.action.insertLineAfter", "Insert Line Below", "vs/editor/contrib/linesOperations/browser/linesOperations#lines.insertAfter", Some("!editorReadonly")),
    ("editor.action.joinLines", "Join Lines", "vs/editor/contrib/linesOperations/browser/linesOperations#lines.joinLines", Some("!editorReadonly")),
    ("editor.action.transpose", "Transpose Characters around the Cursor", "vs/editor/contrib/linesOperations/browser/linesOperations#editor.transpose", Some("!editorReadonly")),
    ("expandLineSelection", "Expand Line Selection", "vs/editor/contrib/lineSelection/browser/lineSelection#expandLineSelection", None),
    ("editor.action.inPlaceReplace.up", "Replace with Previous Value", "vs/editor/contrib/inPlaceReplace/browser/inPlaceReplace#InPlaceReplaceAction.previous.label", Some("!editorReadonly")),
    ("editor.action.inPlaceReplace.down", "Replace with Next Value", "vs/editor/contrib/inPlaceReplace/browser/inPlaceReplace#InPlaceReplaceAction.next.label", Some("!editorReadonly")),
    ("editor.action.moveCarretLeftAction", "Move Selected Text Left", "vs/editor/contrib/caretOperations/browser/caretOperations#caret.moveLeft", Some("!editorReadonly")),
    ("editor.action.moveCarretRightAction", "Move Selected Text Right", "vs/editor/contrib/caretOperations/browser/caretOperations#caret.moveRight", Some("!editorReadonly")),
    ("editor.action.transposeLetters", "Transpose Letters", "vs/editor/contrib/caretOperations/browser/transpose#transposeLetters.label", Some("!editorReadonly")),
    ("editor.action.setSelectionAnchor", "Set Selection Anchor", "vs/editor/contrib/anchorSelect/browser/anchorSelect#setSelectionAnchor", None),
    ("editor.action.goToSelectionAnchor", "Go to Selection Anchor", "vs/editor/contrib/anchorSelect/browser/anchorSelect#goToSelectionAnchor", Some("selectionAnchorSet")),
    ("editor.action.selectFromAnchorToCursor", "Select from Anchor to Cursor", "vs/editor/contrib/anchorSelect/browser/anchorSelect#selectFromAnchorToCursor", Some("selectionAnchorSet")),
    ("editor.action.cancelSelectionAnchor", "Cancel Selection Anchor", "vs/editor/contrib/anchorSelect/browser/anchorSelect#cancelSelectionAnchor", Some("selectionAnchorSet")),
    ("editor.action.fontZoomIn", "Increase Editor Font Size", "vs/editor/contrib/fontZoom/browser/fontZoom#EditorFontZoomIn.label", None),
    ("editor.action.toggleTabFocusMode", "Toggle Tab Key Moves Focus", "vs/editor/contrib/toggleTabFocusMode/browser/toggleTabFocusMode#toggle.tabMovesFocus", None),
    ("editor.action.fontZoomOut", "Decrease Editor Font Size", "vs/editor/contrib/fontZoom/browser/fontZoom#EditorFontZoomOut.label", None),
    ("editor.action.fontZoomReset", "Reset Editor Font Size", "vs/editor/contrib/fontZoom/browser/fontZoom#EditorFontZoomReset.label", None),
    ("editor.action.transformToUppercase", "Transform to Uppercase", "vs/editor/contrib/linesOperations/browser/linesOperations#editor.transformToUppercase", Some("!editorReadonly")),
    ("editor.action.transformToLowercase", "Transform to Lowercase", "vs/editor/contrib/linesOperations/browser/linesOperations#editor.transformToLowercase", Some("!editorReadonly")),
    ("editor.action.transformToTitlecase", "Transform to Title Case", "vs/editor/contrib/linesOperations/browser/linesOperations#editor.transformToTitlecase", Some("!editorReadonly")),
    ("editor.action.transformToSnakecase", "Transform to Snake Case", "vs/editor/contrib/linesOperations/browser/linesOperations#editor.transformToSnakecase", Some("!editorReadonly")),
    ("editor.action.transformToCamelcase", "Transform to Camel Case", "vs/editor/contrib/linesOperations/browser/linesOperations#editor.transformToCamelcase", Some("!editorReadonly")),
    ("editor.action.transformToPascalcase", "Transform to Pascal Case", "vs/editor/contrib/linesOperations/browser/linesOperations#editor.transformToPascalcase", Some("!editorReadonly")),
    ("editor.action.transformToKebabcase", "Transform to Kebab Case", "vs/editor/contrib/linesOperations/browser/linesOperations#editor.transformToKebabcase", Some("!editorReadonly")),
    ("actions.find", "Find", "vs/editor/contrib/find/browser/findController#startFindAction", Some("editorFocus || editorIsOpen")),
    ("editor.actions.findWithArgs", "Find with Arguments", "vs/editor/contrib/find/browser/findController#startFindWithArgsAction", None),
    ("actions.findWithSelection", "Find with Selection", "vs/editor/contrib/find/browser/findController#startFindWithSelectionAction", None),
    ("editor.action.nextMatchFindAction", "Find Next", "vs/editor/contrib/find/browser/findController#findNextMatchAction", None),
    ("editor.action.previousMatchFindAction", "Find Previous", "vs/editor/contrib/find/browser/findController#findPreviousMatchAction", None),
    ("editor.action.goToMatchFindAction", "Go to Match...", "vs/editor/contrib/find/browser/findController#findMatchAction.goToMatch", Some("findWidgetVisible")),
    ("editor.action.nextSelectionMatchFindAction", "Find Next Selection", "vs/editor/contrib/find/browser/findController#nextSelectionMatchFindAction", None),
    ("editor.action.previousSelectionMatchFindAction", "Find Previous Selection", "vs/editor/contrib/find/browser/findController#previousSelectionMatchFindAction", None),
    ("editor.action.startFindReplaceAction", "Replace", "vs/editor/contrib/find/browser/findController#startReplace", Some("editorFocus || editorIsOpen")),
    ("editor.action.commentLine", "Toggle Line Comment", "vs/editor/contrib/comment/browser/comment#comment.line", Some("!editorReadonly")),
    ("editor.action.addCommentLine", "Add Line Comment", "vs/editor/contrib/comment/browser/comment#comment.line.add", Some("!editorReadonly")),
    ("editor.action.removeCommentLine", "Remove Line Comment", "vs/editor/contrib/comment/browser/comment#comment.line.remove", Some("!editorReadonly")),
    ("editor.action.blockComment", "Toggle Block Comment", "vs/editor/contrib/comment/browser/comment#comment.block", Some("!editorReadonly")),
    (BLOCK_COMMENT_LINES, "Toggle Block Comment Around Lines", "rscode/editor/comment#blockCommentLines", Some("!editorReadonly")),
    ("editor.action.revealDefinition", "Go to Definition", "vs/editor/contrib/gotoSymbol/browser/goToCommands#actions.goToDecl.label", Some("editorHasDefinitionProvider")),
    ("editor.action.revealDefinitionAside", "Open Definition to the Side", "vs/editor/contrib/gotoSymbol/browser/goToCommands#actions.goToDeclToSide.label", Some("editorHasDefinitionProvider && !isInEmbeddedEditor")),
    ("editor.action.peekDefinition", "Peek Definition", "vs/editor/contrib/gotoSymbol/browser/goToCommands#actions.previewDecl.label", Some("editorHasDefinitionProvider && !inReferenceSearchEditor && !isInEmbeddedEditor")),
    ("editor.action.revealDeclaration", "Go to Declaration", "vs/editor/contrib/gotoSymbol/browser/goToCommands#actions.goToDeclaration.label", Some("editorHasDeclarationProvider && !isInEmbeddedEditor")),
    ("editor.action.peekDeclaration", "Peek Declaration", "vs/editor/contrib/gotoSymbol/browser/goToCommands#actions.peekDecl.label", Some("editorHasDeclarationProvider && !inReferenceSearchEditor && !isInEmbeddedEditor")),
    ("editor.action.goToTypeDefinition", "Go to Type Definition", "vs/editor/contrib/gotoSymbol/browser/goToCommands#actions.goToTypeDefinition.label", Some("editorHasTypeDefinitionProvider")),
    ("editor.action.peekTypeDefinition", "Peek Type Definition", "vs/editor/contrib/gotoSymbol/browser/goToCommands#actions.peekTypeDefinition.label", Some("editorHasTypeDefinitionProvider && !inReferenceSearchEditor && !isInEmbeddedEditor")),
    ("editor.action.goToImplementation", "Go to Implementations", "vs/editor/contrib/gotoSymbol/browser/goToCommands#actions.goToImplementation.label", Some("editorHasImplementationProvider")),
    ("editor.action.peekImplementation", "Peek Implementations", "vs/editor/contrib/gotoSymbol/browser/goToCommands#actions.peekImplementation.label", Some("editorHasImplementationProvider && !inReferenceSearchEditor && !isInEmbeddedEditor")),
    ("editor.action.goToReferences", "Go to References", "vs/editor/contrib/gotoSymbol/browser/goToCommands#goToReferences.label", Some("editorHasReferenceProvider && !inReferenceSearchEditor && !isInEmbeddedEditor")),
    ("editor.action.referenceSearch.trigger", "Peek References", "vs/editor/contrib/gotoSymbol/browser/goToCommands#references.action.label", Some("editorHasReferenceProvider && !inReferenceSearchEditor && !isInEmbeddedEditor")),
    ("editor.action.showDefinitionPreviewHover", "Show Definition Preview Hover", "vs/editor/contrib/hover/browser/hoverActions#showDefinitionPreviewHover", None),
    ("editor.action.marker.next", "Go to Next Problem (Error, Warning, Info)", "vs/editor/contrib/gotoError/browser/gotoError#markerAction.next.label", None),
    ("editor.action.marker.prev", "Go to Previous Problem (Error, Warning, Info)", "vs/editor/contrib/gotoError/browser/gotoError#markerAction.previous.label", None),
    ("editor.action.marker.nextInFiles", "Go to Next Problem in Files (Error, Warning, Info)", "vs/editor/contrib/gotoError/browser/gotoError#markerAction.nextInFiles.label", None),
    ("editor.action.marker.prevInFiles", "Go to Previous Problem in Files (Error, Warning, Info)", "vs/editor/contrib/gotoError/browser/gotoError#markerAction.previousInFiles.label", None),
    ("editor.action.inspectTMScopes", "Developer: Inspect Editor Tokens and Scopes", "vs/workbench/contrib/codeEditor/browser/inspectEditorTokens/inspectEditorTokens#inspectEditorTokens", None),
];

/// `getCodeEditorCommandPicks`: the active editor's supported actions, those whose precondition holds.
pub fn editor_action_picks(context: &dyn Context) -> Vec<CommandPick> {
    let mut picks = Vec::new();
    for (id, label, key, precondition) in EDITOR_ACTIONS {
        if precondition.and_then(Expr::deserialize).is_none_or(|expr| expr.evaluate(context)) {
            let alias = label;
            let label = crate::nls::localize_formatted(Some(key), label).into_owned();
            picks.push(CommandPick { id: id.to_string(), alias: (label != *alias).then(|| (*alias).into()), label, category: None, description: None });
        }
    }
    picks
}

/// `stripIcons`: replaces each `(\s)?(\\)?$(name~modifier)(\s)?` by the whitespace before it, else the one
/// after it; an escaped `\$(name)` stays.
pub fn strip_icons(label: &str) -> String {
    let mut stripped = String::new();
    let mut rest = label;
    while let Some(start) = rest.find("$(") {
        let Some(length) = icon_length(&rest[start..]) else {
            stripped.push_str(&rest[..start + 2]);
            rest = &rest[start + 2..];
            continue;
        };
        if rest[..start].ends_with('\\') {
            stripped.push_str(&rest[..start + length]);
            rest = &rest[start + length..];
            continue;
        }
        let before = rest[..start].chars().next_back().filter(|c| c.is_whitespace());
        stripped.push_str(&rest[..start - before.map_or(0, char::len_utf8)]);
        rest = &rest[start + length..];
        let after = rest.chars().next().filter(|c| c.is_whitespace());
        rest = &rest[after.map_or(0, char::len_utf8)..];
        if let Some(whitespace) = before.or(after) {
            stripped.push(whitespace);
        }
    }
    stripped.push_str(rest);
    stripped
}

/// Length of the `$([A-Za-z0-9-]+(~[A-Za-z]+)?)` at the start of `text`.
fn icon_length(text: &str) -> Option<usize> {
    let inner = &text[2..];
    let end = inner.find(')')?;
    let (name, modifier) = inner[..end].split_once('~').map_or((&inner[..end], None), |(name, modifier)| (name, Some(modifier)));
    let name_ok = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    let modifier_ok = modifier.is_none_or(|modifier| !modifier.is_empty() && modifier.chars().all(|c| c.is_ascii_alphabetic()));
    (name_ok && modifier_ok).then_some(2 + end + 1)
}

/// `or(matchesBaseContiguousSubString, matchesWords)`.
pub fn word_filter(filter: &str, label: &str) -> Option<Matches> {
    matches_base_contiguous_sub_string(filter, label).or_else(|| matches_words(filter, label))
}

/// The palette's TF-IDF index, kept between queries: `computeTfIdfScores` indexes only new or changed commands (#350404).
#[derive(Default)]
pub struct CommandsTfIdf {
    calculator: TfIdfCalculator,
    chunks: HashMap<String, String>,
}

impl CommandsTfIdf {
    fn scores(&mut self, commands: &[CommandPick], filter: &str) -> Vec<crate::tf_idf::Score> {
        // Upstream's `Map`: a duplicate id keeps its first place and the last pick's chunk.
        let mut order: HashMap<String, usize> = HashMap::new();
        let mut chunks: Vec<(String, String)> = Vec::new();
        for command in commands {
            let chunk = tf_idf_chunk(command);
            match order.get(&command.id) {
                Some(&index) => chunks[index].1 = chunk,
                None => {
                    order.insert(command.id.clone(), chunks.len());
                    chunks.push((command.id.clone(), chunk));
                }
            }
        }
        for key in self.chunks.keys() {
            if !order.contains_key(key) {
                self.calculator.delete_document(key);
            }
        }
        let changed = chunks.iter().filter(|(key, chunk)| self.chunks.get(key) != Some(chunk)).map(|(key, chunk)| Document { key: key.clone(), text_chunks: vec![chunk.clone()] }).collect();
        self.calculator.update_documents(changed);
        self.chunks = chunks.into_iter().collect();

        let mut scores = self.calculator.calculate_scores(filter);
        if scores.len() > TFIDF_MAX_RESULTS {
            // The index keeps the order it was built in: cut equal scores in the commands' order, as a fresh index would.
            scores.sort_by_key(|score| order[&score.key]);
        }
        let mut scores = normalize_scores(scores);
        scores.retain(|score| score.score > TFIDF_THRESHOLD);
        scores.truncate(TFIDF_MAX_RESULTS);
        scores
    }
}

/// `getTfIdfChunk`: the label, its alias, then the description when it is not the label.
fn tf_idf_chunk(command: &CommandPick) -> String {
    let mut chunk = command.label.clone();
    if let Some(alias) = &command.alias {
        chunk += &format!(" - {alias}");
    }
    if let Some(CommandDescription { value, original }) = command.description.as_ref().filter(|description| description.value != command.label) {
        chunk += &if value == original { format!(" - {value}") } else { format!(" - {value} ({original})") };
    }
    chunk
}

/// TF-IDF matches last, then most recently used, then not Developer commands, then by label.
fn compare(a: &Candidate, b: &Candidate, history: &CommandsHistory, developer: &str) -> Ordering {
    match (a.tf_idf_score, b.tf_idf_score) {
        (Some(a_score), Some(b_score)) if a_score == b_score => return locale_compare(&a.command.label, &b.command.label),
        (Some(a_score), Some(b_score)) => return b_score.total_cmp(&a_score),
        (Some(_), None) => return Ordering::Greater,
        (None, Some(_)) => return Ordering::Less,
        (None, None) => {}
    }
    match (history.peek(&a.command.id), history.peek(&b.command.id)) {
        (Some(a_counter), Some(b_counter)) => return b_counter.cmp(&a_counter),
        (Some(_), None) => return Ordering::Less,
        (None, Some(_)) => return Ordering::Greater,
        (None, None) => {}
    }
    let is_developer = |candidate: &Candidate| candidate.command.category.as_deref() == Some(developer);
    match (is_developer(a), is_developer(b)) {
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        _ => locale_compare(&a.command.label, &b.command.label),
    }
}

/// `String.prototype.localeCompare` in English: accents and case only break ties, lower case first, and
/// whitespace, punctuation and symbols sort before digits and letters.
/// A few rules of the ICU root collation, which Rust std lacks.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    // ICU root collation order of ASCII punctuation and symbols (node: `.sort((a, b) => a.localeCompare(b))`).
    const ASCII_SYMBOLS: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    let primary = |text: &str| -> Vec<(u8, u32)> {
        try_normalize_to_base(text)
            .chars()
            .map(|c| {
                if let Some(rank) = ASCII_SYMBOLS.find(c) {
                    return (1, rank as u32);
                }
                let class = if c.is_whitespace() {
                    0
                } else if c.is_numeric() {
                    3
                } else if c.is_alphabetic() {
                    4
                } else {
                    2
                };
                (class, c as u32)
            })
            .collect()
    };
    let case = |text: &str| -> Vec<bool> { text.chars().map(char::is_uppercase).collect() };
    primary(a).cmp(&primary(b)).then_with(|| case(a).cmp(&case(b))).then_with(|| a.cmp(b))
}

#[cfg(test)]
mod tests;
