// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the views keep between starts, in the keys and JSON of 2.x.

use indexmap::IndexMap;
use knox_types::{ModelRole, PermissionMode, ToolSetting};
use knox_util::i18n::Language;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::state::models::{CatalogProvider, ROLES};
use crate::state::{ChatMode, CodeToEdit, History, HistoryItem, HistorySession, Overlay, SessionTab, SettingsTab, State, Tabs};
use crate::tools::permission::{builds, runs_programs};

/// The storage keys. The first group belongs to the profile, the second to the open folder.
pub mod keys {
    pub const LANGUAGE: &str = "knox.gui.language";
    pub const UI_STATE: &str = "knox.gui.uiState";
    pub const PROFILE_PREFERENCES: &str = "knox.gui.profilePreferences";
    pub const PINNED_SESSIONS: &str = "knox.gui.pinnedSessions";
    pub const INPUT_HISTORY_CHAT: &str = "knox.gui.inputHistory.chat";
    pub const INPUT_HISTORY_EDIT: &str = "knox.gui.inputHistory.edit";
    pub const GIT_DIFF_EXPANDED: &str = "knox.gui.gitDiffPanelExpanded";
    pub const ACTIVITY_EXPANDED: &str = "knox.gui.activityPanelExpanded";
    pub const JOBS_EXPANDED: &str = "knox.gui.jobsPanelExpanded";
    pub const COMPOSER_COLLAPSED: &str = "knox.gui.composerCollapsed";
    /// Bookmarks before each profile had its own.
    pub const OLD_BOOKMARKS: &str = "knox.gui.bookmarkedSlash";

    pub const WORKSPACE_PERMISSION: &str = "knox.gui.workspacePermissionMode";
    pub const TABS: &str = "knox.gui.tabs";
    pub const QUEUE: &str = "knox.gui.messageQueue";
    pub const LAST_ACTIVE_SESSION: &str = "knox.gui.lastActiveSession";
    pub const DRAFT_SESSION: &str = "knox.gui.draftSession";
}

fn object(raw: Option<&str>) -> Option<Map<String, Value>> {
    serde_json::from_str(raw?).ok()
}

fn read<T: DeserializeOwned>(value: Option<&Value>) -> Option<T> {
    T::deserialize(value?).ok()
}

/// The entries of a list that are well formed.
fn read_list<T: DeserializeOwned>(value: Option<&Value>) -> Option<Vec<T>> {
    Some(value?.as_array()?.iter().filter_map(|entry| T::deserialize(entry).ok()).collect())
}

/// 2.x wrote none. It saved every tool as allowed, also those that run programs, so what it says of these is not the user's choice. Version 3
/// did so with the builds.
const TOOL_SETTINGS_VERSION: u32 = 4;

/// `knox.gui.uiState`. A field is `None` when it was not saved or is damaged.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SavedUi {
    pub tool_settings: Option<IndexMap<String, ToolSetting>>,
    pub excluded_groups: Option<Vec<String>>,
    pub web_search: Option<bool>,
    pub permission_mode: Option<PermissionMode>,
    pub permission_notice_dismissed: Option<bool>,
    pub memory_notice_dismissed: Option<bool>,
    /// Edit mode too, in case the window closes in the middle of an edit (NP-11).
    pub mode: Option<ChatMode>,
    pub code_to_edit: Option<Vec<CodeToEdit>>,
    pub overlay: Option<Option<Overlay>>,
    pub add_model_provider: Option<CatalogProvider>,
    pub settings_tab: Option<SettingsTab>,
    /// `Some(None)` clears the role that another view chose.
    pub add_model_role: Option<Option<ModelRole>>,
    pub add_model_bulk: Option<bool>,
}

impl SavedUi {
    pub fn from_storage(raw: Option<&str>) -> Self {
        let Some(saved) = object(raw) else { return Self::default() };
        let get = |key: &str| saved.get(key);
        let version = get("toolSettingsVersion").and_then(Value::as_u64).unwrap_or(2);
        let since = |name: &str| match name {
            _ if builds(name) => 4,
            _ if runs_programs(name) => 3,
            _ => 0,
        };
        let is_chosen = |name: &str, setting: ToolSetting| setting != ToolSetting::AllowedWithoutPermission || version >= since(name);
        let settings = |value: &Value| {
            let settings = value.as_object()?.iter().filter_map(|(name, value)| Some((name.clone(), read(Some(value))?)));
            Some(settings.filter(|(name, setting)| is_chosen(name, *setting)).collect())
        };
        let overlay = get("overlay").and_then(|overlay| if overlay.is_null() { Some(None) } else { read(Some(overlay)).map(Some) });
        Self {
            tool_settings: get("toolSettings").and_then(settings),
            excluded_groups: read_list(get("toolGroupExcluded")),
            web_search: read(get("webSearchEnabled")),
            permission_mode: saved_permission(get("permissionMode").and_then(Value::as_str)),
            permission_notice_dismissed: read(get("permissionNoticeDismissed")),
            memory_notice_dismissed: read(get("memoryNoticeDismissed")),
            mode: read(get("mode")),
            code_to_edit: read_list(get("codeToEdit")).map(|code: Vec<CodeToEdit>| code.into_iter().filter(|code| !code.filepath.is_empty()).collect()),
            overlay,
            add_model_provider: read(get("addModelModalProvider")),
            settings_tab: read(get("settingsTab")),
            add_model_role: get("addModelRole").map(|role| read(Some(role)).filter(|role| ROLES.contains(role))),
            add_model_bulk: read(get("addModelBulk")),
        }
    }

    /// Everything, at the start of a view.
    pub fn restore(self, state: &mut State) {
        fn set<T>(field: &mut T, value: Option<T>) {
            if let Some(value) = value {
                *field = value;
            }
        }
        set(&mut state.models.web_search_enabled, self.web_search);
        set(&mut state.chat.permission_mode, self.permission_mode);
        set(&mut state.chat.permission_notice_dismissed, self.permission_notice_dismissed);
        set(&mut state.chat.memory_notice_dismissed, self.memory_notice_dismissed);
        set(&mut state.chat.mode, self.mode);
        set(&mut state.edit.code, self.code_to_edit.clone());
        set(&mut state.overlay, self.overlay);
        set(&mut state.settings.tab, self.settings_tab);
        self.share(state);
    }

    /// What the chat and Settings share while both are open. `false` = nothing changed.
    pub fn share(self, state: &mut State) -> bool {
        let mut changed = false;
        let mut note = |is_new: bool| {
            changed |= is_new;
            is_new
        };
        if let Some(settings) = self.tool_settings.filter(|settings| note(*settings != state.tools.settings)) {
            state.tools.settings = settings;
        }
        if let Some(groups) = self.excluded_groups.filter(|groups| note(*groups != state.tools.excluded_groups)) {
            state.tools.excluded_groups = groups;
        }
        if let Some(provider) = self.add_model_provider.filter(|provider| note(*provider != state.models.add.provider)) {
            state.models.add.provider = provider;
        }
        let (role, bulk) = (self.add_model_role.flatten(), self.add_model_bulk == Some(true));
        let is_saved = self.add_model_role.is_some() || self.add_model_bulk.is_some();
        if is_saved && note((role, bulk) != (state.models.add.role, state.models.add.bulk)) {
            (state.models.add.role, state.models.add.bulk) = (role, bulk);
        }
        changed
    }
}

pub fn ui_to_storage(state: &State) -> String {
    json!({
        "toolSettings": state.tools.settings,
        "toolSettingsVersion": TOOL_SETTINGS_VERSION,
        "toolGroupExcluded": state.tools.excluded_groups,
        "webSearchEnabled": state.models.web_search_enabled,
        "permissionMode": state.chat.permission_mode,
        "permissionNoticeDismissed": state.chat.permission_notice_dismissed,
        "memoryNoticeDismissed": state.chat.memory_notice_dismissed,
        "mode": state.chat.mode,
        "codeToEdit": state.edit.code,
        "overlay": state.overlay,
        "addModelModalProvider": state.models.add.provider,
        "settingsTab": state.settings.tab,
        "addModelRole": state.models.add.role,
        "addModelBulk": state.models.add.bulk,
    })
    .to_string()
}

/// Settings writes only what it changes, so that it does not undo the chat's mode or panel.
pub fn settings_to_storage(raw: Option<&str>, state: &State) -> String {
    let mut saved = object(raw).unwrap_or_default();
    saved.extend([
        ("toolSettings".to_string(), json!(state.tools.settings)),
        ("toolSettingsVersion".into(), json!(TOOL_SETTINGS_VERSION)),
        ("toolGroupExcluded".into(), json!(state.tools.excluded_groups)),
        ("settingsTab".into(), json!(state.settings.tab)),
        ("addModelModalProvider".into(), json!(state.models.add.provider)),
        ("addModelRole".into(), json!(state.models.add.role)),
        ("addModelBulk".into(), json!(state.models.add.bulk)),
    ]);
    Value::Object(saved).to_string()
}

/// `default` is the Ask mode of 1.x, which became Auto.
pub fn saved_permission(raw: Option<&str>) -> Option<PermissionMode> {
    raw.filter(|raw| ["acceptEdits", "fullAuto", "default"].contains(raw)).map(|raw| PermissionMode::parse(Some(raw)))
}

/// The slash commands a profile marked or used.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfilePreferences {
    #[serde(rename = "bookmarkedSlashCommands")]
    pub bookmarked: Vec<String>,
    #[serde(rename = "recentSlashCommands")]
    pub recent: Vec<String>,
}

/// By the id of the profile.
pub fn profile_preferences(raw: Option<&str>) -> IndexMap<String, ProfilePreferences> {
    let parse = |(id, value): (String, Value)| {
        let commands = |key: &str| read_list(value.get(key)).unwrap_or_default();
        let preferences = ProfilePreferences { bookmarked: commands("bookmarkedSlashCommands"), recent: commands("recentSlashCommands") };
        value.is_object().then_some((id, preferences))
    };
    object(raw).unwrap_or_default().into_iter().filter_map(parse).collect()
}

/// The open chat as it was last seen, so that a crash loses at most two seconds of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub session_id: String,
    pub title: String,
    pub history: Vec<HistoryItem>,
}

impl Draft {
    /// Without the prompt logs, which hold whole prompts. A thought that was cut off is over.
    pub fn to_storage(session_id: &str, title: &str, history: &History) -> String {
        let item = |item: &HistoryItem| {
            let mut value = json!(item);
            if item.thinking_active {
                value["thinkingActive"] = json!(false);
            }
            value
        };
        json!({ "sessionId": session_id, "title": title, "history": history.iter().map(|it| item(it)).collect::<Vec<_>>() }).to_string()
    }

    pub fn from_storage(raw: Option<&str>) -> Option<Self> {
        let saved = object(raw)?;
        let session_id: String = read(saved.get("sessionId")).filter(|id: &String| !id.is_empty())?;
        Some(Self { session_id, title: read(saved.get("title")).unwrap_or_default(), history: read_list(saved.get("history"))? })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastActive {
    pub session_id: String,
    /// The user left an empty New Chat open.
    pub is_empty: bool,
}

impl LastActive {
    pub fn from_storage(raw: Option<&str>) -> Option<Self> {
        serde_json::from_str(raw?).ok()
    }
}

pub fn tabs_from_storage(raw: Option<&str>) -> Option<Tabs> {
    let saved = object(raw)?;
    let tabs: Vec<SessionTab> = read_list(saved.get("tabs")).filter(|tabs: &Vec<_>| !tabs.is_empty())?;
    let active = saved.get("activeTabId").and_then(Value::as_str).filter(|id| tabs.iter().any(|tab| tab.id == *id)).unwrap_or(&tabs[0].id).to_string();
    Some(Tabs { tabs, active })
}

/// The session to open at the start: none if the user left an empty chat, else the last one, else this folder's newest.
/// Without a folder only the last one opens again.
pub fn startup_session<'a>(workspace: &str, last: Option<&LastActive>, sessions: &'a [HistorySession]) -> Option<&'a str> {
    if last.is_some_and(|last| last.is_empty) {
        return None;
    }
    let is_last = |session: &&HistorySession| last.is_some_and(|last| !last.session_id.is_empty() && last.session_id == session.id);
    let newest = || sessions.first().filter(|_| !workspace.is_empty());
    sessions.iter().find(is_last).or_else(newest).map(|session| session.id.as_str())
}

/// The profile to use: the one that was asked for, or the first.
pub fn resolve_profile<'a>(available: &'a [String], requested: Option<&str>) -> Option<&'a str> {
    available.iter().find(|id| requested == Some(id)).or(available.first()).map(String::as_str)
}

/// The language the user chose, else that of the editor.
pub fn resolve_language(stored: Option<&str>, locale: &str) -> Language {
    match stored {
        Some("en") => Language::English,
        Some("zh") => Language::Chinese,
        _ if locale.to_lowercase().starts_with("zh") => Language::Chinese,
        _ => Language::English,
    }
}

pub fn next_language(language: Language) -> Language {
    if language == Language::Chinese { Language::English } else { Language::Chinese }
}

#[cfg(test)]
mod tests {
    use knox_types::ChatRole;

    use super::*;
    use crate::state::ChatState;

    fn state() -> State {
        let mut state = State::default();
        state.tools.settings.insert("builtin_run_terminal_command".into(), ToolSetting::Disabled);
        state.tools.excluded_groups = vec!["web".into()];
        state.models.web_search_enabled = true;
        state.chat.permission_mode = PermissionMode::AcceptEdits;
        state
    }

    fn parse(value: Value) -> SavedUi {
        SavedUi::from_storage(Some(&value.to_string()))
    }

    #[test]
    fn the_ui_comes_back() {
        let raw = ui_to_storage(&state());
        let expected = json!({
            "toolSettings": {"builtin_run_terminal_command": "disabled"}, "toolSettingsVersion": 4, "toolGroupExcluded": ["web"],
            "webSearchEnabled": true, "permissionMode": "acceptEdits", "permissionNoticeDismissed": false, "memoryNoticeDismissed": false, "mode": "agent", "codeToEdit": [],
            "overlay": null, "addModelModalProvider": "knoxchat", "settingsTab": "general", "addModelRole": null, "addModelBulk": false,
        });
        assert_eq!(raw, expected.to_string());
        let mut restored = State::default();
        SavedUi::from_storage(Some(&raw)).restore(&mut restored);
        assert_eq!(ui_to_storage(&restored), raw);

        let mut editing = state();
        editing.chat.mode = ChatMode::Edit;
        editing.edit.code = vec![CodeToEdit { filepath: "file:///a.ts".into(), contents: Some("x".into()), range: None }];
        editing.overlay = Some(Overlay::Tools);
        let saved = SavedUi::from_storage(Some(&ui_to_storage(&editing)));
        assert_eq!((saved.mode, saved.code_to_edit, saved.overlay), (Some(ChatMode::Edit), Some(editing.edit.code), Some(Some(Overlay::Tools))));
    }

    #[test]
    fn what_2x_allowed_by_itself_asks_again() {
        use ToolSetting::{AllowedWithPermission as Asks, AllowedWithoutPermission as Runs, Disabled};
        let mut saved = json!({"toolSettings": {
            "builtin_run_terminal_command": "allowedWithoutPermission", "builtin_pty_start": "disabled",
            "builtin_git_commit": "allowedWithPermission", "builtin_read_file": "allowedWithoutPermission",
        }});
        let of_2x = parse(saved.clone()).tool_settings.unwrap();
        assert_eq!(
            of_2x,
            [("builtin_pty_start", Disabled), ("builtin_git_commit", Asks), ("builtin_read_file", Runs)].map(|(name, setting)| (name.into(), setting)).into()
        );
        saved["toolSettings"]["builtin_build"] = json!("allowedWithoutPermission");
        saved["toolSettingsVersion"] = json!(3);
        let of_3 = parse(saved.clone()).tool_settings.unwrap();
        assert_eq!((of_3["builtin_run_terminal_command"], of_3.get("builtin_build")), (Runs, None));
        saved["toolSettingsVersion"] = json!(4);
        assert_eq!(parse(saved).tool_settings.unwrap()["builtin_build"], Runs);
    }

    #[test]
    fn damaged_fields_are_left_out() {
        let nothing = SavedUi::default;
        assert_eq!(
            parse(json!({"mode": "bogus", "codeToEdit": [{"filepath": 3}, null, {"filepath": ""}]})),
            SavedUi { code_to_edit: Some(vec![]), ..nothing() }
        );
        let bad = json!({"toolSettings": {"a": "maybe"}, "permissionMode": "yolo", "mode": "nope", "webSearchEnabled": "yes", "overlay": "nope"});
        assert_eq!(parse(bad), SavedUi { tool_settings: Some(IndexMap::new()), ..nothing() });
        assert_eq!(parse(json!({"addModelModalProvider": "openrouter"})).add_model_provider, Some(CatalogProvider::OpenRouter));
        assert_eq!(parse(json!({"addModelModalProvider": "nope", "settingsTab": "nope"})), nothing());
        assert_eq!(parse(json!({"settingsTab": "models"})).settings_tab, Some(SettingsTab::Models));
        assert_eq!(parse(json!({"addModelRole": "edit"})).add_model_role, Some(Some(ModelRole::Edit)));
        assert_eq!(parse(json!({"addModelRole": null})).add_model_role, Some(None));
        assert_eq!([SavedUi::from_storage(Some("{not json")), SavedUi::from_storage(None)], [nothing(), nothing()]);
        // The Ask and Chat modes of 1.x.
        for (saved, mode) in [("fullAuto", PermissionMode::FullAuto), ("default", PermissionMode::FullAuto), ("acceptEdits", PermissionMode::AcceptEdits)] {
            assert_eq!(parse(json!({"permissionMode": saved})).permission_mode, Some(mode));
        }
        assert_eq!(parse(json!({"mode": "chat"})).mode, Some(ChatMode::Agent));
    }

    #[test]
    fn settings_keep_the_chats_fields() {
        let mut chat = state();
        chat.overlay = Some(Overlay::Models);
        let mut settings = State::default();
        settings.tools.settings.insert("builtin_edit_file".into(), ToolSetting::Disabled);
        settings.tools.excluded_groups = vec!["search".into()];
        settings.settings.tab = SettingsTab::Models;
        settings.models.add =
            crate::state::models::AddModel { provider: CatalogProvider::OpenRouter, role: Some(ModelRole::Edit), bulk: true, ..Default::default() };
        let saved = SavedUi::from_storage(Some(&settings_to_storage(Some(&ui_to_storage(&chat)), &settings)));
        assert_eq!((saved.overlay, saved.mode, saved.permission_mode), (Some(Some(Overlay::Models)), Some(ChatMode::Agent), Some(PermissionMode::AcceptEdits)));
        assert_eq!((saved.settings_tab, saved.add_model_role, saved.add_model_bulk), (Some(SettingsTab::Models), Some(Some(ModelRole::Edit)), Some(true)));
        assert!(saved.clone().share(&mut chat) && !saved.share(&mut chat));
        assert_eq!((&chat.tools.settings, &chat.tools.excluded_groups), (&settings.tools.settings, &settings.tools.excluded_groups));
        assert_eq!((chat.models.add.provider, chat.settings.tab), (CatalogProvider::OpenRouter, SettingsTab::General));
    }

    #[test]
    fn drafts() {
        let mut chat = ChatState { session_id: "s1".into(), title: "T".into(), ..ChatState::default() };
        chat.history.push(HistoryItem { id: "u".into(), ..HistoryItem::new(ChatRole::User, "hi") });
        chat.history.push(HistoryItem {
            id: "a".into(),
            thinking_active: true,
            prompt_logs: vec![
                serde_json::from_value(json!({"modelTitle": "m", "completionOptions": {"model": "m"}, "prompt": "p", "completion": ""})).unwrap(),
            ],
            ..HistoryItem::new(ChatRole::Assistant, "yo")
        });
        let raw = Draft::to_storage(&chat.session_id, &chat.title, &chat.history);
        let expected = json!({"sessionId": "s1", "title": "T", "history": [
            {"id": "u", "role": "user", "content": "hi"}, {"id": "a", "role": "assistant", "content": "yo", "thinkingActive": false},
        ]});
        assert_eq!(raw, expected.to_string());
        let draft = Draft::from_storage(Some(&raw)).unwrap();
        assert_eq!((draft.session_id.as_str(), draft.title.as_str(), draft.history.len()), ("s1", "T", 2));
        let damaged = json!({"sessionId": "s", "history": [{"id": 1}, {"id": "x", "role": "bot", "content": ""}]}).to_string();
        assert_eq!(Draft::from_storage(Some(&damaged)).unwrap().history, []);
        assert_eq!(Draft::from_storage(Some(r#"{"sessionId": "", "history": []}"#)), None);
    }

    #[test]
    fn preferences_tabs_and_the_last_session() {
        let raw = json!({"local": {"bookmarkedSlashCommands": ["commit", 3], "recentSlashCommands": ["review"]}, "bad": "x"}).to_string();
        let local = ProfilePreferences { bookmarked: vec!["commit".into()], recent: vec!["review".into()] };
        assert_eq!(profile_preferences(Some(&raw)), IndexMap::from([("local".to_string(), local)]));
        let raw = json!({"tabs": [{"id": "t1", "title": "Chat 1", "sessionId": "s1"}, {"id": 5}], "activeTabId": "gone"}).to_string();
        let tab = SessionTab { id: "t1".into(), title: "Chat 1".into(), session_id: Some("s1".into()) };
        assert_eq!(tabs_from_storage(Some(&raw)), Some(Tabs { tabs: vec![tab], active: "t1".into() }));
        assert_eq!(tabs_from_storage(Some(r#"{"tabs": []}"#)), None);
        assert_eq!(LastActive::from_storage(Some(r#"{"sessionId": "s1", "isEmpty": false}"#)), Some(LastActive { session_id: "s1".into(), is_empty: false }));
        assert_eq!(LastActive::from_storage(Some(r#"{"sessionId": "s1"}"#)), None);
    }

    #[test]
    fn the_session_at_the_start() {
        let sessions = |ids: &[&str]| ids.iter().map(|id| HistorySession { id: id.to_string(), ..Default::default() }).collect::<Vec<_>>();
        let last = |id: &str, is_empty| Some(LastActive { session_id: id.into(), is_empty });
        for (workspace, last, ids, expected) in [
            ("file:///repo", last("x", true), &["newest", "older"][..], None),
            ("file:///repo", last("older", false), &["newest", "older"], Some("older")),
            ("file:///repo", last("other-workspace", false), &["newest", "older"], Some("newest")),
            ("file:///repo", None, &[], None),
            ("", None, &["newest", "older"], None),
            ("", last("older", false), &["newest", "older"], Some("older")),
        ] {
            assert_eq!(startup_session(workspace, last.as_ref(), &sessions(ids)), expected);
        }
    }

    #[test]
    fn languages_and_profiles() {
        for (stored, locale, expected) in
            [(Some("en"), "zh-cn", Language::English), (None, "zh-TW", Language::Chinese), (Some("fr"), "en-us", Language::English)]
        {
            assert_eq!(resolve_language(stored, locale), expected);
        }
        assert_eq!([Language::English, Language::Chinese].map(next_language), [Language::Chinese, Language::English]);
        let profiles = ["a".to_string(), "b".into()];
        assert_eq!([Some("b"), Some("x"), None].map(|id| resolve_profile(&profiles, id)), [Some("b"), Some("a"), Some("a")]);
        assert_eq!(resolve_profile(&[], Some("a")), None);
    }
}
