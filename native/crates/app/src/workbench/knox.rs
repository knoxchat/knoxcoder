// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox in the workbench (`contrib/knox/browser` of KnoxCoder 2.x): the pages that open as editor tabs, the chat view of
//! the secondary side bar, and the title bar's buttons. Ids, URIs and storage keys are the ones 2.x used, so stored
//! layouts, tabs and keybindings keep working.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::channel::{mpsc, oneshot};
use gpui::{AnyElement, Context, Div, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Rgba, Styled, WeakFocusHandle, Window, div};
use knox_host::editor::{Sign, StatusItem};
use knox_host::ide::COPY_BUFFER_KEY;
use knox_host::{Features, PromptLogger, Shared, language};
use knox_util::i18n::Language;
use knox_util::links::{self, Link};
use knox_view::Scope;
use exthost::scan::ScannedExtension;
use serde_json::{Value, json};

use super::Workbench;
use super::editor_groups::DraggedTab;
use super::explorer_actions::DraggedItems;
use super::layout::Part;
use super::localization::{SWITCH_LANGUAGE, next_language};
use super::panel::{NumberBadge, PanelView};
use super::themes::SettingTarget;
use crate::commands::Outcome;
use crate::contextkey::{Expr, KeyContext};
use crate::editor::{ContentChanged, OpenEditor, TextDocument};
use crate::main_thread_status_bar::StatusEntry;
use crate::menus::{CommandIcon, MenuId, MenuItem};
use crate::theme::ThemeKind;

mod api;
mod checkpoints;
mod editor;
mod gui;
mod inline_diff;
mod output;
pub(super) mod proxy;
mod services;
#[cfg(test)]
mod tests;
mod tips;
mod views;

pub(super) use editor::{EXTENSION_ID, VIRTUAL_SCHEME};
use views::{Stores, Views};

/// The scheme of a page's resource, `knox:/memory`.
pub const KNOX_SCHEME: &str = "knox";
/// common/knox.ts: `KNOX_VIEW_CONTAINER_ID` and `KNOX_VIEW_ID`.
pub(super) const KNOX_CONTAINER: &str = "workbench.view.extension.knoxchat";
pub(super) const KNOX_VIEW: &str = "knoxchat.knoxGUIView";
/// gui/controller/helpers.ts `LANGUAGE_KEY`, in profile storage.
const LANGUAGE_KEY: &str = "knox.gui.language";
const TOGGLE_LANGUAGE: &str = "workbench.action.knox.toggleGuiLanguage";
pub const TOGGLE_COLOR_THEME: &str = "workbench.action.knox.toggleColorTheme";
/// workbenchThemeService.ts `ThemeSettingDefaults`: the themes of extensions/builtin/knoxcoder-theme.
pub(super) const DARK_THEME: &str = "Dark";
pub(super) const LIGHT_THEME: &str = "Light";
/// knoxStatusBar.ts and knoxGuiActions.ts: the chat's commands.
const OPEN_CHAT: &str = "workbench.action.knox.openChat";
const TOGGLE_CHAT: &str = "workbench.action.knox.toggleChat";
const FOCUS_INPUT: &str = "workbench.action.knox.focusInput";
const FIND_IN_CHAT: &str = "workbench.action.knox.findInChat";
const IMPORT_SESSION: &str = "knox.session.importTranscript";
/// The commands the Command Palette lists (`f1: true`): category and title, which `text` translates. The rest are contributed by
/// extensions/builtin/knox, the manifest of Knox's commands, settings, keybindings and menus.
pub const PALETTE_COMMANDS: [(&str, Option<&str>, &str); 15] = [
    (TOGGLE_LANGUAGE, None, "Toggle Chat Language"),
    (TOGGLE_COLOR_THEME, None, "Toggle Light/Dark Theme"),
    (OPEN_CHAT, Some("Knox"), "Open Knox"),
    (TOGGLE_CHAT, Some("Knox"), "Toggle Knox"),
    (FOCUS_INPUT, Some("Knox"), "Focus Knox Input"),
    (FIND_IN_CHAT, Some("Knox"), "Find in Chat"),
    ("workbench.action.knox.newSession", Some("Knox"), "New Session"),
    ("workbench.action.knox.nativeNewSession", Some("Knox"), "New Chat Session"),
    ("workbench.action.knox.applyCodeFromChat", Some("Knox"), "Apply Code From Chat"),
    ("workbench.action.knox.openMemory", Some("Knox"), "Open Memory"),
    ("workbench.action.knox.openCheckpointGraph", Some("Knox"), "Open Checkpoint Graph"),
    ("workbench.action.knox.openHistory", Some("Knox"), "Open History"),
    ("workbench.action.knox.openSettings", Some("Knox"), "Open Settings"),
    ("workbench.action.knox.openConfigPage", Some("Knox"), "Open Config"),
    ("workbench.action.knox.openDepartment", Some("Knox"), "Open Department"),
];
/// The workbench's names for commands of the chat.
const CHAT_COMMANDS: [(&str, &str); 3] = [
    ("workbench.action.knox.newSession", "knox.newSession"),
    ("workbench.action.knox.nativeNewSession", "knox.newSession"),
    ("workbench.action.knox.applyCodeFromChat", "knoxchat.applyCodeFromChat"),
];
/// The commands that open a page, besides the title bar's.
const PAGE_COMMANDS: [(&str, Page); 10] = [
    ("workbench.action.knox.openMemory", Page::Memory),
    ("workbench.action.knox.openCheckpointGraph", Page::CheckpointGraph),
    ("workbench.action.knox.openHistory", Page::History),
    ("workbench.action.knox.openSettings", Page::Settings),
    ("workbench.action.knox.openConfigPage", Page::Settings),
    ("workbench.action.knox.openDepartment", Page::Department),
    ("knoxchat.viewMemory", Page::Memory),
    ("knoxchat.viewRestore", Page::CheckpointGraph),
    ("knoxchat.viewHistory", Page::History),
    ("knoxchat.openConfigPage", Page::Settings),
];

/// A Knox page (knoxGuiEditors.ts).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Page {
    Memory,
    CheckpointGraph,
    History,
    Settings,
    Department,
}

struct PageInfo {
    page: Page,
    path: &'static str,
    name: &'static str,
    icon: &'static str,
    /// `EditorInput.typeId`, which the stored grid names.
    input: &'static str,
    /// `EditorPane.ID`, the `activeEditor` context key.
    pane: &'static str,
    /// The title bar command, for the pages with a button.
    command: Option<&'static str>,
}

const PAGES: [PageInfo; 5] = [
    PageInfo {
        page: Page::Memory,
        path: "/memory",
        name: "Memory",
        icon: "knox-memory",
        input: "workbench.input.knoxMemory",
        pane: "workbench.editor.knoxMemory",
        command: Some("workbench.action.knox.titlebar.openMemory"),
    },
    PageInfo {
        page: Page::CheckpointGraph,
        path: "/checkpoint-graph",
        name: "Checkpoint Graph",
        icon: "knox-checkpoint-graph",
        input: "workbench.input.knoxCheckpointGraph",
        pane: "workbench.editor.knoxCheckpointGraph",
        command: Some("workbench.action.knox.titlebar.openCheckpointGraph"),
    },
    PageInfo {
        page: Page::History,
        path: "/history",
        name: "History",
        icon: "knox-history",
        input: "workbench.input.knoxHistory",
        pane: "workbench.editor.knoxHistory",
        command: Some("workbench.action.knox.titlebar.openHistory"),
    },
    PageInfo {
        page: Page::Settings,
        path: "/config",
        name: "Settings",
        icon: "knox-settings",
        input: "workbench.input.knoxSettings",
        pane: "workbench.editor.knoxSettings",
        command: Some("workbench.action.knox.titlebar.openSettings"),
    },
    PageInfo { page: Page::Department, path: "/department", name: "Department", icon: "organization", input: "workbench.input.knoxDepartment", pane: "workbench.editor.knoxDepartment", command: None },
];

impl PageInfo {
    fn title(&self) -> Cow<'static, str> {
        text(self.path, self.name)
    }
}

impl Page {
    fn info(self) -> &'static PageInfo {
        PAGES.iter().find(|info| info.page == self).expect("every page is in PAGES")
    }

    /// The page an editor shows, `None` for any other editor.
    pub(super) fn of(editor: &OpenEditor) -> Option<Page> {
        let document = editor.document();
        PAGES.iter().find(|info| document.is(KNOX_SCHEME, Path::new(info.path))).map(|info| info.page)
    }

    /// The page a stored editor's `typeId` names.
    pub(super) fn of_input(input: &str) -> Option<Page> {
        PAGES.iter().find(|info| info.input == input).map(|info| info.page)
    }

    /// The name of its tab.
    pub(super) fn name(self) -> Cow<'static, str> {
        self.info().title()
    }

    pub(super) fn icon(self) -> &'static str {
        self.info().icon
    }

    pub(super) fn input_id(self) -> &'static str {
        self.info().input
    }

    pub(super) fn pane_id(self) -> &'static str {
        self.info().pane
    }
}

/// Whether this is the extension that holds the commands, settings and menus of Knox. Disabling it turns Knox off.
pub fn is_extension(id: &str) -> bool {
    id.eq_ignore_ascii_case(editor::EXTENSION_ID)
}

/// Whether the window has Knox, which follows the extension with its commands, settings and menus.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    On,
    /// The extension cannot run here, most often because the user has disabled it. A reload of the window applies a change.
    Disabled,
    /// The user has not trusted the folder. Knox starts when they do.
    Untrusted,
}

/// What Knox keeps in a window.
pub struct Knox {
    pub(super) chat_focus: FocusHandle,
    page_focus: FocusHandle,
    /// What had the focus in the chat when somebody last looked, for those who ask without an `App`.
    focused_in_chat: RefCell<Option<WeakFocusHandle>>,
    /// How many items of the Department wait for the user.
    inbox: usize,
    /// knoxAuxiliaryBar.ts: the chat is locked to the secondary side bar and alone there. Set at start by `pin_knox`.
    pub(super) pinned: bool,
    pub(super) state: State,
    /// Who hears of another active text editor.
    active_file: Arc<editor::ActiveFile>,
    setting_listeners: editor::SettingListeners,
    /// The views of the window for the core, which sends them its news.
    views: Arc<Views>,
    drawn: gui::Drawn,
    /// The pages that are in front in a group.
    shown: Vec<Page>,
    /// `None` until `start_knox`.
    window: Option<Arc<knox_host::Window>>,
    /// The extension host has the exports for other extensions, so it wants to hear of news.
    has_exports: bool,
    diffs: inline_diff::InlineDiffs,
    /// What Knox wants done in the window.
    jobs: Option<mpsc::UnboundedSender<editor::Job>>,
    /// Who hears of the folders, files and documents.
    events: Arc<checkpoints::WindowEvents>,
    /// Who hears of the problems and of the commands in terminals.
    reports: Arc<services::Reports>,
    /// The signs in the margin, by the kind of the marks they belong to.
    signs: HashMap<&'static str, Sign>,
    /// Its entry at the right of the status bar.
    judgments: Option<StatusItem>,
    tips: tips::Tips,
    /// The handles of its language providers in this window.
    providers: Vec<u64>,
    /// Those whose code lenses follow the problems of a document.
    problem_lenses: Vec<u64>,
}

impl Drop for Knox {
    fn drop(&mut self) {
        for handle in &self.providers {
            crate::native_providers::remove(*handle);
        }
    }
}

impl Knox {
    pub fn new(cx: &mut gpui::App) -> Self {
        Knox { chat_focus: cx.focus_handle(), page_focus: cx.focus_handle(), focused_in_chat: Default::default(), inbox: 0, pinned: false, state: State::On, active_file: Default::default(), setting_listeners: Default::default(), views: Default::default(), drawn: Default::default(), shown: Vec::new(), window: None, has_exports: false, diffs: Default::default(), jobs: None, events: Default::default(), reports: Default::default(), signs: HashMap::new(), judgments: None, tips: Default::default(), providers: Vec::new(), problem_lenses: Vec::new() }
    }

    fn do_later(&self, job: impl FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>) + Send + 'static) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.unbounded_send(Box::new(job));
        }
    }

    /// `rejectAddedViews` of the chat's container, which its own view does not leave either.
    pub(super) fn keeps_view(&self, view: &str, container: &str) -> bool {
        self.pinned && (view == KNOX_VIEW) != (container == KNOX_CONTAINER)
    }

    /// `lockToDefaultLocation` and `exclusiveAtLocation` of the chat's container.
    pub(super) fn keeps_container(&self, container: &str, part: Part) -> bool {
        self.pinned && (container == KNOX_CONTAINER) != (part == Part::AuxiliaryBar)
    }
}

/// The Knox icons (`contributes.icons` of the Knox extension of 2.x), by their id.
pub(super) fn icon_svg(id: &str) -> Option<&'static [u8]> {
    Some(match id {
        "knox-memory" => include_bytes!("knox/icons/memory.svg"),
        "knox-checkpoint-graph" => include_bytes!("knox/icons/checkpoint-graph.svg"),
        "knox-history" => include_bytes!("knox/icons/history.svg"),
        "knox-settings" => include_bytes!("knox/icons/settings.svg"),
        _ => return None,
    })
}

/// The title bar's buttons: Memory, Checkpoint Graph, History, then Settings, left of the layout toggles.
pub fn menus() -> Vec<MenuItem> {
    let commands = PAGES.iter().filter_map(|info| Some((info.command?, info.pane, format!("Knox {}", info.title()))));
    commands
        .enumerate()
        .map(|(order, (id, pane, title))| {
            let toggled = crate::menus::Toggled::when(Expr::deserialize(&format!("activeEditor == '{pane}'")));
            let entry = crate::menus::Entry::Command { id: id.into(), precondition: None, toggled, alt: None };
            MenuItem { menu: MenuId::TitleBar, entry, title, group: super::title_bar_actions::TITLE_BAR_LEADING_GROUP.into(), order: order as f64, when: Expr::deserialize("knoxEnabled && !isAuxiliaryWindow") }
        })
        .collect()
}

/// knoxTitlebarActions.ts: what the buttons say under the pointer.
pub(super) fn title_bar_tooltip(command: &str) -> Option<String> {
    let english = match command.strip_prefix("workbench.action.knox.titlebar.")? {
        "openMemory" => "Knox memory — click to open Memory",
        "openCheckpointGraph" => "Knox checkpoint graph — click to open",
        "openHistory" => "Knox history — click to open conversation history",
        "openSettings" => "Knox settings — General, Models, Tools, Prompts, and Rules",
        _ => return None,
    };
    Some(text(command, english).into_owned())
}

/// A text of the workbench about Knox in the display language, from nls/own-texts.json.
pub fn text<'a>(key: &str, english: &'a str) -> Cow<'a, str> {
    crate::nls::localize_key(Some(&format!("knox#{key}")), english)
}

pub fn command_icons() -> impl Iterator<Item = (String, CommandIcon)> {
    PAGES.iter().filter_map(|info| Some((info.command?.to_owned(), CommandIcon::Codicon(info.icon.into()))))
}

/// `knoxGuiResolveLanguage`: the chosen language, else Chinese when the app runs in Chinese.
fn resolve_language(stored: Option<&str>, locale: &str) -> &'static str {
    match stored {
        Some("en") => "en",
        Some("zh") => "zh",
        _ if locale.to_lowercase().starts_with("zh") => "zh",
        _ => "en",
    }
}

impl Workbench {
    pub(super) fn register_knox(&mut self) {
        self.register_inline_diffs();
        self.register_knox_host_commands();
        self.register_knox_api();
        let titlebar = PAGES.iter().filter_map(|info| Some((info.command?, info.page)));
        for (command, page) in titlebar.chain(PAGE_COMMANDS) {
            self.commands.register(command, move |workbench, args, window, cx| {
                workbench.open_knox_page(page, window, cx);
                let (ticket, checkpoint) = (args.first().and_then(Value::as_str), args.first().and_then(|args| args["checkpointId"].as_str()));
                if let Some(view) = workbench.knox.views.get(Some(page.route())) {
                    match (page, ticket, checkpoint) {
                        (Page::Department, Some(ticket), _) => view.open_org_artifact(ticket),
                        (Page::CheckpointGraph, _, Some(checkpoint)) => view.select_checkpoint(checkpoint),
                        _ => {}
                    }
                }
                Outcome::done()
            });
        }
        // The chat hears of these even when it is hidden, so it is shown first.
        for (command, own) in CHAT_COMMANDS {
            self.commands.register(command, move |workbench, _, window, cx| {
                workbench.open_knox_chat(window, cx);
                workbench.execute_command(own, Vec::new(), window, cx)
            });
        }
        self.commands.register(OPEN_CHAT, |workbench, _, window, cx| {
            workbench.open_knox_chat(window, cx);
            Outcome::done()
        });
        self.commands.register(FOCUS_INPUT, |workbench, _, window, cx| {
            workbench.open_knox_chat(window, cx);
            if let Some(chat) = workbench.knox.drawn.get(None).cloned() {
                chat.update(cx, |chat, cx| chat.show_composer(window, cx));
            }
            Outcome::done()
        });
        self.commands.register(FIND_IN_CHAT, |workbench, _, window, cx| {
            workbench.open_knox_chat(window, cx);
            if let Some(chat) = workbench.knox.views.get(None) {
                chat.open_find();
            }
            Outcome::done()
        });
        // The status bar's entry works as the secondary side bar's toggle.
        self.commands.register(TOGGLE_CHAT, |workbench, _, window, cx| {
            if workbench.is_part_visible(Part::AuxiliaryBar) && workbench.active_container_in(Part::AuxiliaryBar) == Some(KNOX_CONTAINER) {
                workbench.set_part_hidden(Part::AuxiliaryBar, true, cx);
            } else {
                workbench.open_knox_chat(window, cx);
            }
            Outcome::done()
        });
        self.commands.register(TOGGLE_LANGUAGE, |workbench, _, _, cx| {
            workbench.set_knox_language(if workbench.knox_language() == "zh" { "en" } else { "zh" });
            cx.notify();
            Outcome::done()
        });
        self.commands.register(TOGGLE_COLOR_THEME, |workbench, _, _, cx| {
            let next = if matches!(workbench.theme.kind, ThemeKind::Dark | ThemeKind::HighContrastDark) { LIGHT_THEME } else { DARK_THEME };
            workbench.set_color_theme(next, SettingTarget::Auto, cx);
            Outcome::done()
        });
        self.register_panel_view(PanelView {
            id: KNOX_CONTAINER,
            view_id: KNOX_VIEW,
            title: "Knox",
            location: Part::AuxiliaryBar,
            open: |workbench, window, cx| workbench.open_knox_chat(window, cx),
            render: |workbench, _, cx| workbench.knox_chat_body(cx),
            actions: |_, _, _| div().into_any_element(),
            visible: |workbench| workbench.knox_is_on(),
            badge: |workbench| workbench.knox_inbox_badge(),
        });
    }

    /// knoxUriHandler.ts: a link to Knox, which the user has allowed.
    pub(super) fn open_knox_link(&mut self, link: &str, window: &mut Window, cx: &mut Context<Self>) {
        match links::parse(link) {
            Some(Link::OpenChat) => self.open_knox_chat(window, cx),
            Some(Link::ImportSession { path }) => {
                let args = path.map(|path| json!(path.to_string_lossy())).into_iter().collect();
                self.run_code_lens_command(IMPORT_SESSION, args, window, cx);
            }
            Some(Link::SignIn { query }) => drop(knox_host::runtime().spawn(knox_host::sign_in::forward_callback(query))),
            None => {}
        }
    }

    /// The text of a model changed.
    pub(super) fn knox_model_changed(&mut self, event: &ContentChanged, cx: &mut Context<Self>) {
        self.follow_change(event);
        self.follow_empty_file(event, cx);
        self.tell_of_edit(event);
        // promptFileCompletions.ts: a new line in the header of a prompt offers its keys.
        let model = event.model.borrow();
        let Some(change) = event.changes.first().filter(|_| model.document.language_id == language::PROMPT_LANGUAGE) else { return };
        let (line, column) = match change.text.rsplit_once('\n') {
            Some((above, last)) => (change.start_line + above.matches('\n').count(), last.chars().count()),
            None => (change.start_line - 1, change.start_column - 1 + change.text.chars().count()),
        };
        let shown = self.editors.active().is_some_and(|editor| Rc::ptr_eq(&editor.model, &event.model));
        if shown && language::starts_prompt_key(&model.document.lines.join("\n"), line, column) {
            cx.spawn(async move |workbench, cx| {
                cx.background_executor().timer(Duration::from_millis(50)).await;
                let _ = workbench.update(cx, |workbench, _| workbench.knox.do_later(|workbench, window, cx| drop(workbench.execute_command("editor.action.triggerSuggest", Vec::new(), window, cx))));
            })
            .detach();
        }
    }

    /// `IKnoxService.openChat`: shows the chat and puts the focus in it.
    fn open_knox_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.knox_is_on() {
            return;
        }
        self.open_panel_view(KNOX_CONTAINER, cx);
        self.sync_knox_views(window, cx);
        self.focus_knox_view(None, window, cx);
    }

    /// knoxStatusBar.ts `KnoxStatusBarContribution`: the entry that shows and hides the chat.
    pub(super) fn knox_status_entry(&self) -> Option<StatusEntry> {
        self.knox_is_on().then(|| StatusEntry {
            entry_id: "status.knox".into(),
            extension_id: None,
            id: "status.knox".into(),
            name: "Knox".into(),
            text: "$(comment-discussion) Knox".into(),
            tooltip: Some(json!("Toggle Knox")),
            command: Some(json!(TOGGLE_CHAT)),
            color: None,
            background_color: None,
            kind: None,
            align_left: true,
            priority: 0.,
            secondary: 0,
            show_progress: false,
        })
    }

    pub(super) fn knox_is_on(&self) -> bool {
        self.knox.state == State::On
    }

    pub(super) fn knox_has_started(&self) -> bool {
        self.knox.window.is_some()
    }

    /// The user has turned Knox on or off since the window opened.
    pub(super) fn knox_waits_for_reload(&self, is_enabled: bool) -> bool {
        match self.knox.state {
            State::On => !is_enabled,
            State::Disabled => is_enabled,
            State::Untrusted => false,
        }
    }

    /// Before the window's state is restored: `extensions` are those of `installed` that run in it.
    pub fn decide_on_knox(&mut self, installed: &[ScannedExtension], extensions: &[ScannedExtension], is_trusted: bool) {
        let has_knox = |extensions: &[ScannedExtension]| extensions.iter().any(|extension| is_extension(&extension.id));
        self.knox.state = match () {
            () if has_knox(extensions) || !has_knox(installed) => State::On,
            () if is_trusted => State::Disabled,
            () => State::Untrusted,
        };
    }

    /// Knox starts with the window, unless it is off there.
    pub fn open_knox(&mut self, user_data: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if !self.knox_is_on() {
            self.apply_knox_language();
            self.hide_place_of_knox(cx);
            return;
        }
        self.start_knox(user_data, window, cx);
        self.load_knox_config();
        self.start_knox_services(user_data, window, cx);
    }

    /// The user has trusted the folder, and the extensions which that enables run.
    pub(super) fn open_trusted_knox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.knox.state != State::Untrusted || !self.workspace_trust.is_trusted() {
            return;
        }
        // An extension that uses Knox can start before the host has answered, when `extensions` does not name Knox yet.
        let runs = self.extensions.iter().any(|extension| is_extension(&extension.id)) || self.extensions_to_run().iter().any(|extension| is_extension(&extension.id));
        self.knox.state = if runs { State::On } else { State::Disabled };
        if runs {
            let user_data = self.workspace_trust.user_data().to_owned();
            self.open_knox(&user_data, window, cx);
            self.give_knox_to_extensions();
        }
    }

    /// Nothing else is in the place of the chat, where it was open the last time.
    fn hide_place_of_knox(&mut self, cx: &mut Context<Self>) {
        if self.active_container_in(Part::AuxiliaryBar).is_none_or(|container| container == KNOX_CONTAINER) {
            self.set_part_hidden(Part::AuxiliaryBar, true, cx);
        }
    }

    /// Knox runs in this window, with its data in its extension's global storage.
    pub fn start_knox(&mut self, user_data: &Path, window: &Window, cx: &mut Context<Self>) {
        let (editor, jobs) = editor::WorkbenchEditor::new(self, user_data.to_owned());
        self.knox.jobs = Some(editor.jobs());
        self.serve_knox(jobs, window, cx);
        self.apply_knox_language();
        let jobs = editor.jobs();
        self.knox_stores().listen(Arc::new(move |_, key| {
            let apply: editor::Job = Box::new(|workbench, _, cx| {
                workbench.apply_knox_language();
                workbench.knox_look_changed();
                cx.notify();
            });
            if key == LANGUAGE_KEY { jobs.unbounded_send(apply).is_ok() } else { !jobs.is_closed() }
        }));
        proxy::connect(editor.jobs());
        let jobs = editor.jobs();
        let apply = move || drop(jobs.unbounded_send(Box::new(|workbench, _, cx| workbench.tip_setting_changed(cx))));
        self.knox.setting_listeners.lock().unwrap().push((knox_host::tips::SETTING, Arc::new(apply)));
        self.tip_setting_changed(cx);
        let editor: Arc<dyn knox_host::Editor> = Arc::new(editor);
        let shared = Shared::of_storage(user_data.join("User/globalStorage").join(editor::EXTENSION_ID), &editor);
        let prompts = editor.clone();
        let prompts: PromptLogger = Arc::new(move |entry| prompts.append_output(knox_host::PROMPT_CHANNEL, entry.to_owned()));
        let features = Features { ripgrep: search::ripgrep::rg_path(&self.app_root), ..Features::default() };
        self.knox.window = Some(knox_host::Window::open(shared, editor, self.knox.views.clone(), features, Some(prompts)));
        for setting in ["editor.fontFamily", "editor.fontSize", "editor.fontWeight", "workbench.reduceMotion"] {
            let jobs = self.knox.jobs.clone();
            let apply: Arc<dyn Fn() + Send + Sync> = Arc::new(move || drop(jobs.as_ref().map(|jobs| jobs.unbounded_send(Box::new(|workbench, _, _| workbench.knox_look_changed())))));
            self.knox.setting_listeners.lock().unwrap().push((setting, apply));
        }
        self.knox.do_later(|workbench, window, cx| workbench.sync_knox_views(window, cx));
        self.pin_knox(cx);
        self.tell_of_tools();
        self.follow_models_of_knox();
    }

    /// Reads the user's profiles, which tests do not.
    fn load_knox_config(&self) {
        let Some(window) = self.knox.window.clone() else { return };
        knox_host::runtime().spawn(async move {
            let loaded = window.config.reload_profiles().await;
            loaded.inspect_err(|error| knox_util::log::Logger("Knox").error(format!("The config did not load: {error:#}")))
        });
    }

    /// Knox's log, the stores of the checkpoints and the notice about a second Knox. Tests do without them.
    fn start_knox_services(&mut self, user_data: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let channels = output::Channels::new(user_data);
        channels.log_here();
        if let Some(channel) = channels.add(knox_host::output::LOG_CHANNEL) {
            self.add_output_channel(channel, window, cx);
        }
        let Some(knox) = self.knox.window.clone() else { return };
        let checkpoints = knox.clone();
        knox_host::runtime().spawn(async move { checkpoints.open_checkpoints().await });
        knox_host::runtime().spawn(async move {
            let told = knox.tell_of_marketplace_knox().await;
            told.inspect_err(|error| knox_util::log::Logger("Knox").warn(format!("Cannot tell of the marketplace's Knox: {error:#}")))
        });
    }

    fn knox_stores(&self) -> Stores {
        Stores { profile: self.profile_storage.clone(), workspace: self.workspace_storage.clone() }
    }

    /// `registerAllCommands`: the commands that only need the editor are in `knox_host`.
    fn register_knox_host_commands(&mut self) {
        for id in knox_host::commands::ids() {
            let selected = match id {
                "knox.batch.acceptSelected" => Some(true),
                "knox.batch.rejectSelected" => Some(false),
                _ => None,
            };
            self.commands.register(id, move |workbench, args, _, cx| {
                let Some(window) = workbench.knox.window.clone() else { return Outcome::done() };
                // From the palette it is about the files that are selected on the page. 2.x did nothing then.
                if let (Some(accept), true, Some(chat)) = (selected, args.is_empty(), workbench.knox.drawn.get(None).cloned()) {
                    chat.update(cx, |chat, cx| chat.settle_selected_files(accept, cx));
                    return Outcome::done();
                }
                let (sender, receiver) = oneshot::channel();
                knox_host::runtime().spawn(async move {
                    // Nobody may wait for the result.
                    let _ = sender.send(Ok(window.run(id, args).await));
                });
                Outcome::Pending(receiver)
            });
        }
    }

    pub(super) fn knox_problems_changed(&mut self, resources: &[String], cx: &mut Context<Self>) {
        self.tell_of_problems(resources);
        let is_shown = |editor: &OpenEditor| resources.contains(&editor.document().uri_string());
        if !self.knox.problem_lenses.is_empty() && self.editors.active().is_some_and(is_shown) {
            for handle in self.knox.problem_lenses.clone() {
                self.code_lens_provider_changed(handle, cx);
            }
        }
    }

    /// The first start after an update from KnoxCoder 2.x copies its secrets.
    pub fn import_electron_secrets(&self, user_data: PathBuf, cx: &mut Context<Self>) {
        let imported = knox_host::runtime().spawn_blocking(move || exthost::electron_secrets::import_once(&user_data));
        cx.spawn(async move |workbench, cx| {
            let Ok(imported) = imported.await else { return };
            if imported.failed > 0 {
                let _ = workbench.update(cx, |workbench, cx| {
                    workbench.notify_warning(workbench.knox_text("secrets.notImported", &[("count", &imported.failed)]));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn knox_settings_changed(&self, affects: impl Fn(&str) -> bool) {
        let listeners = self.knox.setting_listeners.lock().unwrap().clone();
        listeners.iter().filter(|(key, _)| affects(key)).for_each(|(_, listener)| listener());
    }

    /// The text of the last copy in an editor, for the `@clipboard` context.
    pub(crate) fn knox_command_executed(&mut self, id: &str, cx: &mut Context<Self>) {
        if id != "editor.action.clipboardCopyAction" {
            return;
        }
        let text = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
        let state = json!({ "text": text, "copiedAt": knox_util::clock::now_iso() });
        self.workspace_storage.lock().unwrap().set(COPY_BUFFER_KEY, state.to_string());
        if let Some(knox) = &self.knox.window {
            knox.text_copied(text);
        }
    }

    /// knoxAuxiliaryBar.ts `KnoxAuxiliaryBarContribution`: every start opens the chat in the secondary side bar, which
    /// other containers leave for their default place.
    fn pin_knox(&mut self, cx: &mut Context<Self>) {
        self.knox.pinned = true;
        self.show_view_container(KNOX_CONTAINER, cx);
    }

    /// The `knoxGuiLanguage` context key.
    pub(super) fn knox_language(&self) -> &'static str {
        resolve_language(self.profile_storage.lock().unwrap().get(LANGUAGE_KEY), &exthost::language_packs::nls().user_locale)
    }

    fn set_knox_language(&self, language: &str) {
        self.knox_stores().set(Scope::Profile, LANGUAGE_KEY, Some(language));
        // Without Knox nobody hears of it.
        self.apply_knox_language();
    }

    /// Knox goes along when the user chooses another display language, if it speaks that one.
    pub(super) fn follow_display_language(&self, locale: &str) {
        if let Some(language) = locale.split('-').next().and_then(Language::from_code) {
            self.set_knox_language(language.code());
        }
    }

    /// Knox's core writes its texts in the language of the UI.
    fn apply_knox_language(&self) {
        // The tests of the workbench run side by side in one process, and one of them speaks Chinese.
        if !cfg!(test) {
            knox_util::i18n::set_language(Language::from_code(self.knox_language()).unwrap_or_default());
        }
    }

    /// A text of Knox in the language of this window.
    fn knox_text(&self, key: &str, args: knox_util::i18n::Args) -> String {
        knox_host::TEXTS.translate(Language::from_code(self.knox_language()).unwrap_or_default(), key, args)
    }

    pub(super) fn knox_context(&self, window: &Window, context: &mut KeyContext) {
        context.insert("knoxEnabled".into(), json!(self.knox_is_on()));
        context.insert("knoxGuiLanguage".into(), json!(self.knox_language()));
        if knox_gui::field::has_focus(window) {
            context.insert("inputFocus".into(), json!(true));
        }
    }

    /// `openEditor(new Knox…EditorInput(), { pinned: true })`: the page's tab in the active group, or the one there.
    pub(super) fn open_knox_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if !self.knox_is_on() {
            return;
        }
        let path = PathBuf::from(page.info().path);
        self.leave_locked_group(KNOX_SCHEME, &path);
        match self.editors.editors.iter().position(|editor| editor.document().is(KNOX_SCHEME, &path)) {
            Some(index) => self.editors.activate(index),
            None => {
                let document = self.new_knox_document(page);
                self.editors.open(document, false);
            }
        }
        self.editors_changed(cx);
        self.sync_knox_views(window, cx);
        self.focus_knox_view(Some(page), window, cx);
        cx.notify();
    }

    pub(super) fn new_knox_document(&self, page: Page) -> TextDocument {
        TextDocument::from_text(KNOX_SCHEME, Path::new(page.info().path), "", "utf8".into(), None, &self.languages, &self.settings.lock().unwrap())
    }

    /// `IEditorSerializer` of the pages: the input's id alone names its page.
    pub(super) fn serialized_knox_page(&self, page: Page) -> Value {
        json!({ "id": page.input_id(), "value": "{}" })
    }

    pub(super) fn knox_page_body(&self, page: Page) -> Div {
        div()
            .debug_selector(move || format!("knox-page-{}", page.info().name))
            .track_focus(&self.knox.page_focus)
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .text_color(self.color("foreground"))
            .children(self.knox.drawn.get(Some(page)).cloned())
    }

    /// The view has the focus, or its place while it is not there yet.
    fn focus_knox_view(&self, page: Option<Page>, window: &mut Window, cx: &mut Context<Self>) {
        let place = if page.is_some() { &self.knox.page_focus } else { &self.knox.chat_focus };
        match (page, self.knox.drawn.get(page).cloned()) {
            (None, Some(chat)) => chat.update(cx, |chat, cx| chat.focus_input(window, cx)),
            (_, Some(view)) => window.focus(&view.focus_handle(cx), cx),
            (_, None) => window.focus(place, cx),
        }
    }

    fn knox_chat_body(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .debug_selector(|| "knox-chat".into())
            .track_focus(&self.knox.chat_focus)
            .on_drop(cx.listener(|workbench, items: &DraggedItems, window, cx| {
                cx.stop_propagation();
                workbench.drop_on_knox_chat(&items.paths, window, cx);
            }))
            .on_drop(cx.listener(|workbench, tab: &DraggedTab, window, cx| {
                cx.stop_propagation();
                let file = workbench.file_of_dropped_tab(tab);
                workbench.drop_on_knox_chat(file.as_slice(), window, cx);
            }))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .text_color(self.color("sideBar.foreground"))
            .children(self.knox.drawn.get(None).cloned())
            .into_any_element()
    }

    /// Files of the Explorer and of tabs go along with the next message.
    fn drop_on_knox_chat(&mut self, files: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.knox.drawn.get(None).cloned() else { return };
        chat.update(cx, |chat, cx| {
            chat.drop_uris(files.iter().map(|file| knox_util::uri::editor_uri(file)).collect());
            chat.focus_input(window, cx);
        });
    }

    /// Notes what has the focus in the chat, for [`Self::knox_chat_has_focus`].
    pub(super) fn note_knox_focus(&self, window: &Window, cx: &gpui::App) {
        if self.knox.chat_focus.contains_focused(window, cx) {
            *self.knox.focused_in_chat.borrow_mut() = window.focused(cx).map(|focus| focus.downgrade());
        }
    }

    pub(super) fn knox_chat_has_focus(&self, window: &Window) -> bool {
        let noted = self.knox.focused_in_chat.borrow().as_ref().and_then(WeakFocusHandle::upgrade);
        self.knox.chat_focus.is_focused(window) || noted.is_some_and(|focus| focus.is_focused(window))
    }

    fn knox_inbox_badge(&self) -> Option<NumberBadge> {
        let number = self.knox.inbox;
        (number > 0).then(|| NumberBadge { number, description: self.knox_text("ext.orgInboxBadge", &[("count", &number.to_string())]) })
    }

    /// titlebarPart.ts `createLeftActionToolBar`: Toggle Primary Side Bar, then the display language, then the light and dark
    /// theme toggle. Named layouts take the place of the first. A button that is on has the color of one: with the side bar
    /// shown, another language than English and the dark theme.
    pub(super) fn title_bar_left_buttons(&self, side_bar: Option<super::LayoutAction>, foreground: Rgba, cx: &mut Context<Self>) -> Vec<(&'static str, gpui::Stateful<Div>)> {
        let mut buttons = Vec::with_capacity(3);
        buttons.extend(side_bar.map(|toggle| (toggle.command, toggle.icon, toggle.title.to_owned(), toggle.on)));
        // `titlebarToggleWhen`
        if self.shows_layout_toggles() {
            let language = crate::nls::language();
            let title = crate::nls::localize_args(&format!("knox#{SWITCH_LANGUAGE}"), "Switch Display Language to {0}", &[next_language(language).1]);
            buttons.push((SWITCH_LANGUAGE, "globe", title, language != "en"));
            let dark = self.theme.settings_id == DARK_THEME;
            let title = if dark { text("dark", "Dark") } else { text(TOGGLE_COLOR_THEME, "Toggle Light/Dark Theme") };
            buttons.push((TOGGLE_COLOR_THEME, "color-mode", title.into_owned(), dark));
        }
        let button = |(id, icon, title, on): (&'static str, &str, String, bool)| {
            let icon = CommandIcon::Codicon(icon.into());
            (id, self.bare_command_button(id, Some(&icon), title, Vec::new(), super::title_bar_action_color(on, foreground), cx).debug_selector(move || id.into()))
        };
        buttons.into_iter().map(button).collect()
    }
}
