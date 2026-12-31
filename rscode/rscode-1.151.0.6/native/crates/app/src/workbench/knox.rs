// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox in the workbench (`contrib/knox/browser` of KnoxCoder 2.x): the pages that open as editor tabs, the chat view of
//! the secondary side bar, and the title bar's buttons. Ids, URIs and storage keys are the ones 2.x used, so stored
//! layouts, tabs and keybindings keep working.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{AnyElement, Context, Div, FocusHandle, InteractiveElement, IntoElement, ParentElement, Rgba, Styled, Window, div, px};
use knox_host::EditorIde;
use knox_host::ide::COPY_BUFFER_KEY;
use knox_util::i18n::Language;
use serde_json::{Value, json};

use super::Workbench;
use super::layout::Part;
use super::panel::PanelView;
use super::themes::SettingTarget;
use crate::commands::Outcome;
use crate::contextkey::{Expr, KeyContext};
use crate::editor::{OpenEditor, TextDocument};
use crate::main_thread_status_bar::StatusEntry;
use crate::menus::{CommandIcon, MenuId, MenuItem};
use crate::theme::ThemeKind;

mod editor;
#[cfg(test)]
mod tests;

pub(super) use editor::VIRTUAL_SCHEME;

/// The scheme of a page's resource, `knox:/memory`.
pub const KNOX_SCHEME: &str = "knox";
/// common/knox.ts: `KNOX_VIEW_CONTAINER_ID` and `KNOX_VIEW_ID`.
pub(super) const KNOX_CONTAINER: &str = "workbench.view.extension.knoxchat";
pub(super) const KNOX_VIEW: &str = "knoxchat.knoxGUIView";
/// gui/controller/helpers.ts `LANGUAGE_KEY`, in profile storage.
const LANGUAGE_KEY: &str = "knox.gui.language";
const TOGGLE_LANGUAGE: &str = "workbench.action.knox.toggleGuiLanguage";
const TOGGLE_COLOR_THEME: &str = "workbench.action.knox.toggleColorTheme";
/// workbenchThemeService.ts `ThemeSettingDefaults`: the themes of extensions/builtin/knoxcoder-theme.
pub(super) const DARK_THEME: &str = "Dark";
pub(super) const LIGHT_THEME: &str = "Light";
/// knoxStatusBar.ts and knoxGuiActions.ts: the chat's commands.
const OPEN_CHAT: &str = "workbench.action.knox.openChat";
const TOGGLE_CHAT: &str = "workbench.action.knox.toggleChat";
const FOCUS_INPUT: &str = "workbench.action.knox.focusInput";
/// The commands the Command Palette lists (`f1: true`): category and title. The rest are contributed by
/// extensions/builtin/knox, the manifest of Knox's commands, settings, keybindings and menus.
pub const PALETTE_COMMANDS: [(&str, Option<&str>, &str); 11] = [
    (TOGGLE_LANGUAGE, None, "Toggle Chat Language"),
    (TOGGLE_COLOR_THEME, None, "Toggle Light/Dark Theme"),
    (OPEN_CHAT, Some("Knox"), "Open Knox"),
    (TOGGLE_CHAT, Some("Knox"), "Toggle Knox"),
    (FOCUS_INPUT, Some("Knox"), "Focus Knox Input"),
    ("workbench.action.knox.openMemory", Some("Knox"), "Open Memory"),
    ("workbench.action.knox.openCheckpointGraph", Some("Knox"), "Open Checkpoint Graph"),
    ("workbench.action.knox.openHistory", Some("Knox"), "Open History"),
    ("workbench.action.knox.openSettings", Some("Knox"), "Open Settings"),
    ("workbench.action.knox.openConfigPage", Some("Knox"), "Open Config"),
    ("workbench.action.knox.openDepartment", Some("Knox"), "Open Department"),
];
/// The commands that open a page, besides the title bar's.
const PAGE_COMMANDS: [(&str, Page); 11] = [
    ("workbench.action.knox.openMemory", Page::Memory),
    ("workbench.action.knox.openCheckpointGraph", Page::CheckpointGraph),
    ("workbench.action.knox.openHistory", Page::History),
    ("workbench.action.knox.openSettings", Page::Settings),
    ("workbench.action.knox.openConfigPage", Page::Settings),
    ("workbench.action.knox.openDepartment", Page::Department),
    ("knoxchat.viewMemory", Page::Memory),
    ("knoxchat.viewRestore", Page::CheckpointGraph),
    ("knox.checkpoints.view", Page::CheckpointGraph),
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

    pub(super) fn name(self) -> &'static str {
        self.info().name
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

/// What Knox keeps in a window.
pub struct Knox {
    pub(super) chat_focus: FocusHandle,
    page_focus: FocusHandle,
    /// knoxAuxiliaryBar.ts: the chat is locked to the secondary side bar and alone there. Set at start by `pin_knox`.
    pub(super) pinned: bool,
    /// Who hears of another active text editor.
    active_file: Arc<editor::ActiveFile>,
    /// The editor as the agent sees it; `None` until `start_knox`.
    ide: Option<Arc<EditorIde>>,
}

impl Knox {
    pub fn new(cx: &mut gpui::App) -> Self {
        Knox { chat_focus: cx.focus_handle(), page_focus: cx.focus_handle(), pinned: false, active_file: Default::default(), ide: None }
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
    let commands = PAGES.iter().filter_map(|info| Some((info.command?, format!("Knox {}", info.name))));
    commands
        .enumerate()
        .map(|(order, (id, title))| {
            let entry = crate::menus::Entry::Command { id: id.into(), precondition: None, toggled: None, alt: None };
            MenuItem { menu: MenuId::TitleBar, entry, title, group: super::title_bar_actions::TITLE_BAR_LEADING_GROUP.into(), order: order as f64, when: Expr::deserialize("!isAuxiliaryWindow") }
        })
        .collect()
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
        let titlebar = PAGES.iter().filter_map(|info| Some((info.command?, info.page)));
        for (command, page) in titlebar.chain(PAGE_COMMANDS) {
            self.commands.register(command, move |workbench, _, window, cx| {
                workbench.open_knox_page(page, window, cx);
                Outcome::done()
            });
        }
        for command in [OPEN_CHAT, FOCUS_INPUT] {
            self.commands.register(command, |workbench, _, window, cx| {
                workbench.open_knox_chat(window, cx);
                Outcome::done()
            });
        }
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
            let next = if workbench.knox_language() == "zh" { "en" } else { "zh" };
            workbench.profile_storage.lock().unwrap().set(LANGUAGE_KEY, next.to_owned());
            workbench.apply_knox_language();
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
            render: |workbench, _, _| workbench.knox_chat_body(),
            actions: |_, _, _| div().into_any_element(),
            visible: |_| true,
            badge: |_| None,
        });
    }

    /// `IKnoxService.openChat`: shows the chat and puts the focus in it.
    fn open_knox_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_panel_view(KNOX_CONTAINER, cx);
        window.focus(&self.knox.chat_focus, cx);
    }

    /// knoxStatusBar.ts `KnoxStatusBarContribution`: the entry that shows and hides the chat.
    pub(super) fn knox_status_entry(&self) -> StatusEntry {
        StatusEntry {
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
        }
    }

    /// `extension.ts` `activate`: Knox runs in this window, with its data in its extension's global storage.
    pub fn start_knox(&mut self, user_data: &Path, window: &Window, cx: &mut Context<Self>) {
        let (editor, jobs) = editor::WorkbenchEditor::new(self.settings.clone(), user_data.to_owned(), self.knox.active_file.clone());
        self.serve_knox(jobs, window, cx);
        self.apply_knox_language();
        self.knox.ide = Some(Arc::new(EditorIde::new(Arc::new(editor), user_data.join("User/globalStorage").join(editor::EXTENSION_ID))));
        self.pin_knox(cx);
    }

    /// The first start after an update from KnoxCoder 2.x copies its secrets.
    pub fn import_electron_secrets(&self, user_data: PathBuf, cx: &mut Context<Self>) {
        let imported = knox_host::runtime().spawn_blocking(move || exthost::electron_secrets::import_once(&user_data));
        cx.spawn(async move |workbench, cx| {
            let Ok(imported) = imported.await else { return };
            if imported.failed > 0 {
                let _ = workbench.update(cx, |workbench, cx| {
                    workbench.notify_warning(knox_host::TEXTS.t_with("secrets.notImported", &[("count", &imported.failed)]));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// `copyBuffer.ts`: the text of the last copy in an editor, for the `@clipboard` context.
    pub(crate) fn knox_command_executed(&mut self, id: &str, cx: &mut Context<Self>) {
        if id != "editor.action.clipboardCopyAction" {
            return;
        }
        let text = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
        let state = json!({ "text": text, "copiedAt": knox_util::clock::now_iso() });
        self.workspace_storage.lock().unwrap().set(COPY_BUFFER_KEY, state.to_string());
    }

    /// knoxAuxiliaryBar.ts `KnoxAuxiliaryBarContribution`: every start opens the chat in the secondary side bar, which
    /// other containers leave for their default place.
    fn pin_knox(&mut self, cx: &mut Context<Self>) {
        self.knox.pinned = true;
        self.show_view_container(KNOX_CONTAINER, cx);
    }

    /// The `knoxGuiLanguage` context key.
    pub(super) fn knox_language(&self) -> &'static str {
        resolve_language(self.profile_storage.lock().unwrap().get(LANGUAGE_KEY), crate::nls::language())
    }

    /// Knox's core writes its texts in the language of the UI.
    fn apply_knox_language(&self) {
        knox_util::i18n::set_language(Language::from_code(self.knox_language()).unwrap_or_default());
    }

    pub(super) fn knox_context(&self, context: &mut KeyContext) {
        context.insert("knoxGuiLanguage".into(), json!(self.knox_language()));
    }

    /// `openEditor(new Knox…EditorInput(), { pinned: true })`: the page's tab in the active group, or the one there.
    pub(super) fn open_knox_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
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
        window.focus(&self.knox.page_focus, cx);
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
            .debug_selector(move || format!("knox-page-{}", page.name()))
            .track_focus(&self.knox.page_focus)
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .p(px(24.))
            .text_color(self.color("foreground"))
            .child(div().text_size(px(20.)).child(format!("Knox {}", page.name())))
    }

    fn knox_chat_body(&self) -> AnyElement {
        div().debug_selector(|| "knox-chat".into()).track_focus(&self.knox.chat_focus).flex_1().min_h_0().flex().flex_col().text_color(self.color("sideBar.foreground")).into_any_element()
    }

    /// titlebarPart.ts `createLeftActionToolBar`: Toggle Primary Side Bar, then the chat language while the secondary
    /// side bar shows, then the light and dark theme toggle. Named layouts take the place of the first.
    pub(super) fn title_bar_left_buttons(&self, side_bar_icon: Option<&'static str>, foreground: Rgba, cx: &mut Context<Self>) -> Vec<(&'static str, gpui::Stateful<Div>)> {
        let codicon = |name: &str| CommandIcon::Codicon(name.into());
        let mut buttons: Vec<_> = side_bar_icon.map(|icon| (super::TOGGLE_SIDE_BAR, codicon(icon), "Toggle Primary Side Bar")).into_iter().collect();
        if self.is_part_visible(Part::AuxiliaryBar) {
            buttons.push((TOGGLE_LANGUAGE, codicon("globe"), if self.knox_language() == "zh" { "Chinese" } else { "Toggle Chat Language" }));
        }
        buttons.push((TOGGLE_COLOR_THEME, codicon("color-mode"), if self.theme.settings_id == DARK_THEME { "Dark" } else { "Toggle Light/Dark Theme" }));
        let button = |(id, icon, title): (&'static str, CommandIcon, &str)| (id, self.command_button_with_icon(id, Some(&icon), title.to_owned(), Vec::new(), foreground, cx).debug_selector(move || id.into()));
        buttons.into_iter().map(button).collect()
    }
}
