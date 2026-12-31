//! workbench/browser/appearanceCustomization (1.151.0, #352304), the terminal part: with
//! `workbench.appearanceCustomization.enabled`, the terminal tab and terminal editor tab context menus replace
//! Change Color..., Change Icon... and Rename... with one Edit Tab... command (`withTerminalAppearanceActions`),
//! and the Change Color and Change Icon commands open the same shared Appearance editor (`AppearanceEditorInput`,
//! a compact-header fit-to-content modal editor titled "Edit Terminal Tab" with Name, Color, Icon / More Icons,
//! Reset to Default, Cancel and Save). Changes stage in the draft (selection follows focus in the embedded rows
//! and icon grid) and apply only on Save; Cancel or Escape discards the draft.

use gpui::{AnyElement, Context, Div, FocusHandle, FontWeight, Keystroke, MouseButton, Rgba, ScrollHandle, Stateful, Window, div, prelude::*, px};

use super::Workbench;
use super::icon_select_box::{Grid, IconSelectBox, IconTarget, grid};
use super::hover::{HoverContent, HoverOptions};
use super::input_box_view::{InputId, InputLook, InputView};
use super::keybindings_editor_view::ModalHeader;
use super::modal_editor_group::APPEARANCE_EDITOR_PATH;
use crate::commands::Outcome;
use crate::input_box::InputBox;
use crate::menus::MenuAction;
use crate::nls::localize_key;
use crate::theme::{contrast_ratio, make_opaque};

#[cfg(test)]
mod tests;

/// appearanceCustomization.ts `appearanceActionId` / terminalActions.ts `TerminalAppearanceCustomization.createMenuActions`.
pub(super) const ITEM_ID: &str = "appearanceCustomization.appearance";

pub(super) fn item() -> MenuAction {
    MenuAction::Command { id: ITEM_ID.into(), title: localize_key(Some("vs/workbench/contrib/terminal/browser/terminalActions#editTerminalTab"), "Edit Tab...").into_owned(), enabled: true, checked: false, alt: None }
}

fn preset_color_label(index: usize) -> String {
    let (_, key, label) = PRESET_COLORS[index];
    localize_key(Some(key), label).into_owned()
}

/// appearanceValue.ts `APPEARANCE_PRESET_COLORS`: the bright ANSI colors, by theme color id and name.
const PRESET_COLORS: [(&str, &str, &str); 8] = [
    ("terminal.ansiBrightRed", "vs/workbench/common/appearanceCustomization/appearanceValue#appearanceColor.red", "Red"),
    ("terminal.ansiBrightYellow", "vs/workbench/common/appearanceCustomization/appearanceValue#appearanceColor.yellow", "Yellow"),
    ("terminal.ansiBrightGreen", "vs/workbench/common/appearanceCustomization/appearanceValue#appearanceColor.green", "Green"),
    ("terminal.ansiBrightCyan", "vs/workbench/common/appearanceCustomization/appearanceValue#appearanceColor.cyan", "Cyan"),
    ("terminal.ansiBrightBlue", "vs/workbench/common/appearanceCustomization/appearanceValue#appearanceColor.blue", "Blue"),
    ("terminal.ansiBrightMagenta", "vs/workbench/common/appearanceCustomization/appearanceValue#appearanceColor.magenta", "Magenta"),
    ("terminal.ansiBrightBlack", "vs/workbench/common/appearanceCustomization/appearanceValue#appearanceColor.gray", "Gray"),
    ("terminal.ansiBrightWhite", "vs/workbench/common/appearanceCustomization/appearanceValue#appearanceColor.white", "White"),
];

/// appearanceCustomizationWidget.ts `presetIcons`.
pub const PRESET_ICONS: [&str; 8] = ["github-alt", "lightbulb", "bell", "beaker", "book", "symbol-method", "heart", "globe"];

/// terminalContextMenu.ts `appearanceCommandIds`: Change Color..., Change Icon... and Rename... (both tab and editor).
const APPEARANCE_COMMANDS: [&str; 6] = [
    "workbench.action.terminal.changeColorActiveTab",
    "workbench.action.terminal.changeColor",
    "workbench.action.terminal.changeIconActiveTab",
    "workbench.action.terminal.changeIcon",
    "workbench.action.terminal.renameActiveTab",
    "workbench.action.terminal.rename",
];

/// `iconSize` and `iconGap`: a choice's square target and the space between choices.
const CHOICE: f32 = 32.;
const GAP: f32 = 2.;
/// `iconGridHeight`: six rows of the icon grid (`(32 + 2) * 6`).
const ICON_GRID_HEIGHT: f32 = (CHOICE + GAP) * 6.;
/// `.appearance-editor-fields` horizontal padding (`--vscode-spacing-size160`).
const FORM_PADDING: f32 = 16.;
/// `MODAL_MIN_WIDTH` in modalEditorPart.ts (400px); the form's preferred width (8*32 + 7*2 + 32 = 302) clamps up to it.
pub(super) const MODAL_WIDTH: f32 = 400.;
/// `.appearance-choice` corner radius (`--vscode-cornerRadius-small`).
const CHOICE_RADIUS: f32 = 4.;
const SWATCH: f32 = 14.;
/// Collapsed and expanded preferred content heights of `AppearanceEditor` (body + footer, without the 40px header).
const COLLAPSED_CONTENT_HEIGHT: f32 = 249.;
const EXPANDED_CONTENT_HEIGHT: f32 = 457.;

/// Which preset row an entry point (`Change Color...` / `Change Icon...`) targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Color,
    Icon,
}

/// `AppearanceCustomizationValue`: default (`None`), a specific id, or mixed across selected terminals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AppearanceValue {
    #[default]
    Default,
    Value(String),
    Mixed,
}

impl AppearanceValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            AppearanceValue::Value(value) => Some(value.as_str()),
            _ => None,
        }
    }

    pub fn is_default(&self) -> bool {
        matches!(self, AppearanceValue::Default)
    }
}

/// Which control inside the Appearance editor holds keyboard focus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FocusTarget {
    #[default]
    Name,
    Color(usize),
    Icon(usize),
    MoreIcons,
    IconSearch,
    IconGrid,
    Reset,
    Cancel,
    Save,
}

/// Staged state of `AppearanceEditor` (`appearanceEditor.ts` + `appearanceEditorWidget.ts`).
#[derive(Default)]
pub struct AppearanceEditor {
    pub open: bool,
    /// The terminal a right-clicked tab menu targeted before `Edit Tab...` runs.
    pub menu_terminal: Option<u32>,
    pub terminals: Vec<u32>,
    initial_name: String,
    same_name: bool,
    name_changed: bool,
    pub name: InputBox,
    pub name_view: InputView,
    pub name_focus: Option<FocusHandle>,
    initial_color: AppearanceValue,
    initial_icon: AppearanceValue,
    pub draft_color: AppearanceValue,
    pub draft_icon: AppearanceValue,
    pub expanded_icons: bool,
    pub focused: FocusTarget,
    /// Whether the last focus movement came from the keyboard (controls focus ring visibility).
    keyboard_focus: bool,
    color_tab_stop: usize,
    icon_tab_stop: usize,
    pub focus: Option<FocusHandle>,
    pub part_focus: Option<FocusHandle>,
    scroll: ScrollHandle,
}

/// terminalContextMenu.ts `withTerminalAppearanceActions`: one Edit Tab... item in place of the first Change Color...,
/// Change Icon... or Rename... item, the others dropped.
pub fn with_terminal_appearance_actions(actions: Vec<MenuAction>) -> Vec<MenuAction> {
    let mut replaced = false;
    let mut result = Vec::with_capacity(actions.len());
    for action in actions {
        let is_appearance_command = matches!(&action, MenuAction::Command { id, .. } if APPEARANCE_COMMANDS.contains(&id.as_str()));
        if !is_appearance_command {
            result.push(action);
        } else if !replaced {
            replaced = true;
            result.push(item());
        }
    }
    result
}

/// The embedded icon search's grid: inside the 400px modal (`-2` border, `-32` form padding, `+30` negative margins of
/// `.appearance-panel.embedded .appearance-icons`), with 32px icons 2px apart.
pub(super) fn icon_grid() -> Grid {
    grid(MODAL_WIDTH - 2. - 2. * FORM_PADDING + 30., CHOICE, GAP)
}

/// `.appearance-choice[aria-checked='true']::after` and `.icon-container.current::after`: a 12 by 3 marker flush with
/// the target's bottom edge in `foreground`.
pub(super) fn current_marker(color: Rgba) -> impl IntoElement {
    div().absolute().bottom_0().left(px(CHOICE / 2. - 6.)).w(px(12.)).h(px(3.)).rounded_full().bg(color)
}

fn common_value<I>(mut values: I) -> AppearanceValue
where
    I: Iterator<Item = Option<String>>,
{
    let Some(first) = values.next() else { return AppearanceValue::Default };
    for value in values {
        if value != first {
            return AppearanceValue::Mixed;
        }
    }
    match first {
        Some(value) => AppearanceValue::Value(value),
        None => AppearanceValue::Default,
    }
}

impl Workbench {
    pub(super) fn register_appearance_customization_commands(&mut self) {
        self.commands.register(ITEM_ID, |workbench, _, window, cx| {
            let terminal = workbench.appearance_editor.menu_terminal.take().or_else(|| workbench.terminal_view.active_instance_id());
            if let Some(id) = terminal {
                workbench.open_terminal_appearance_editor(vec![id], None, window, cx);
            }
            Outcome::done()
        });
    }

    /// appearanceCustomization.ts `enabled`, read as a menu or command opens.
    pub(super) fn appearance_customization_enabled(&self) -> bool {
        self.setting("workbench.appearanceCustomization.enabled") == true
    }

    /// terminalActions.ts `getTerminalAppearanceOptions`' `appearance`: the terminal's icon unless it is
    /// `terminal.integrated.tabs.defaultIcon`, and its color.
    pub(super) fn terminal_appearance(&self, id: u32) -> (Option<String>, Option<String>) {
        let Some(instance) = self.terminal_view.instance(id) else { return (None, None) };
        let default_icon = self.setting("terminal.integrated.tabs.defaultIcon");
        let icon = Some(instance.icon()).filter(|icon| default_icon.as_str().unwrap_or("terminal") != *icon).map(str::to_owned);
        (icon, instance.launch.color.clone().filter(|color| !color.is_empty()))
    }

    /// terminalTabbedView.ts and terminalActions.ts `TerminalEditorTabContextMenuAdapter`: a tab menu of `terminal`
    /// with the Edit Tab... item, its actions to show.
    pub(super) fn open_terminal_appearance_menu(&mut self, terminal: u32, actions: Vec<MenuAction>) -> Vec<MenuAction> {
        self.appearance_editor.menu_terminal = Some(terminal);
        with_terminal_appearance_actions(actions)
    }

    /// terminalActions.ts `TerminalAppearanceCustomization._open`: opens the shared Appearance editor in the modal
    /// part for `terminals`, staging their name, color and icon in a draft that applies only on Save.
    pub(super) fn open_terminal_appearance_editor(&mut self, terminals: Vec<u32>, initial_control: Option<Row>, window: &mut Window, cx: &mut Context<Self>) {
        let terminals: Vec<u32> = terminals.into_iter().filter(|id| self.terminal_view.instance(*id).is_some()).collect();
        if terminals.is_empty() {
            return;
        }
        let titles: Vec<String> = terminals.iter().filter_map(|id| self.terminal_view.instance(*id).map(|instance| instance.title())).collect();
        let same_name = titles.iter().all(|title| *title == titles[0]);
        let initial_name = if same_name { titles[0].clone() } else { String::new() };
        let initial_icon = common_value(terminals.iter().map(|id| self.terminal_appearance(*id).0));
        let initial_color = common_value(terminals.iter().map(|id| self.terminal_appearance(*id).1));
        let color_tab_stop = initial_color.as_str().and_then(|color| PRESET_COLORS.iter().position(|(id, _, _)| *id == color)).unwrap_or(0);
        let icon_tab_stop = initial_icon.as_str().and_then(|icon| PRESET_ICONS.iter().position(|id| *id == icon)).unwrap_or(0);

        self.close_appearance_search();
        self.open_preferences_editor(APPEARANCE_EDITOR_PATH, window, cx);
        let editor = &mut self.appearance_editor;
        editor.open = true;
        editor.terminals = terminals;
        editor.initial_name = initial_name.clone();
        editor.same_name = same_name;
        editor.name_changed = false;
        editor.name = InputBox::new(initial_name);
        if initial_control.is_none() {
            editor.name.select_all();
        }
        editor.name_view = InputView::default();
        editor.initial_color = initial_color.clone();
        editor.initial_icon = initial_icon.clone();
        editor.draft_color = initial_color;
        editor.draft_icon = initial_icon;
        editor.expanded_icons = false;
        editor.color_tab_stop = color_tab_stop;
        editor.icon_tab_stop = icon_tab_stop;
        editor.keyboard_focus = initial_control.is_some();
        editor.name_focus.get_or_insert_with(|| cx.focus_handle());
        editor.focus.get_or_insert_with(|| cx.focus_handle());
        editor.part_focus.get_or_insert_with(|| cx.focus_handle());

        match initial_control {
            Some(Row::Color) => self.focus_appearance_target(FocusTarget::Color(color_tab_stop), true, window, cx),
            Some(Row::Icon) => self.focus_appearance_target(FocusTarget::Icon(icon_tab_stop), true, window, cx),
            None => self.focus_appearance_target(FocusTarget::Name, false, window, cx),
        }
        cx.notify();
    }

    pub(super) fn focus_appearance_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.appearance_editor.open {
            return;
        }
        let target = self.appearance_editor.focused;
        self.focus_appearance_target(target, self.appearance_editor.keyboard_focus, window, cx);
    }

    pub(super) fn appearance_editor_focused(&self, window: &Window) -> bool {
        if !self.appearance_editor.open {
            return false;
        }
        let editor = &self.appearance_editor;
        let own = [&editor.focus, &editor.part_focus, &editor.name_focus].into_iter().flatten().any(|focus| focus.is_focused(window));
        own || self.appearance_search_focused(window)
    }

    /// `EditorInput.dispose`: the modal closed; unsaved draft state is discarded without mutating the terminals.
    pub(super) fn dispose_appearance_editor(&mut self, cx: &mut Context<Self>) {
        self.close_appearance_search();
        self.appearance_editor.open = false;
        self.appearance_editor.expanded_icons = false;
        self.appearance_editor.terminals.clear();
        cx.notify();
    }

    pub(super) fn appearance_editor_content_size(&self) -> (f32, f32) {
        let height = if self.appearance_editor.expanded_icons { EXPANDED_CONTENT_HEIGHT } else { COLLAPSED_CONTENT_HEIGHT };
        (MODAL_WIDTH, height)
    }

    pub(super) fn edit_appearance_name(&mut self, edit: impl FnOnce(&mut InputBox), cx: &mut Context<Self>) {
        if !self.appearance_editor.open {
            return;
        }
        let before = self.appearance_editor.name.value.clone();
        edit(&mut self.appearance_editor.name);
        if self.appearance_editor.name.value != before {
            self.appearance_editor.name_changed = true;
        }
        cx.notify();
    }

    /// appearanceEditorWidget.ts `updatePreview`: tints the Name input when the draft color has >= 4.5 contrast
    /// against the opaque input background.
    pub(super) fn appearance_editor_name_text_color(&self) -> Option<Rgba> {
        let color_id = self.appearance_editor.draft_color.as_str()?;
        let foreground = self.theme.color(color_id)?;
        let editor_bg = self.color("editor.background");
        let input_bg = self.theme.color("input.background").map(|bg| make_opaque(bg, editor_bg)).unwrap_or(editor_bg);
        let opaque_fg = make_opaque(foreground, input_bg);
        (contrast_ratio(opaque_fg, input_bg) >= 4.5).then_some(foreground)
    }

    /// Moves focus inside the Appearance editor. In embedded preset rows, selection follows focus
    /// (`AppearancePresetRow.addRadio` focus listener).
    fn focus_appearance_target(&mut self, target: FocusTarget, keyboard: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.appearance_editor.focused = target;
        self.appearance_editor.keyboard_focus = keyboard;
        match target {
            FocusTarget::Name => {
                if let Some(focus) = self.appearance_editor.name_focus.clone() {
                    window.focus(&focus, cx);
                    self.blink_caret(InputId::AppearanceName, window, cx);
                }
            }
            FocusTarget::Color(index) => {
                let index = index.min(PRESET_COLORS.len() - 1);
                self.appearance_editor.focused = FocusTarget::Color(index);
                self.appearance_editor.color_tab_stop = index;
                self.appearance_editor.draft_color = AppearanceValue::Value(PRESET_COLORS[index].0.to_owned());
                if let Some(focus) = self.appearance_editor.focus.clone() {
                    window.focus(&focus, cx);
                }
            }
            FocusTarget::Icon(index) => {
                let index = index.min(PRESET_ICONS.len() - 1);
                self.appearance_editor.focused = FocusTarget::Icon(index);
                self.appearance_editor.icon_tab_stop = index;
                self.appearance_editor.draft_icon = AppearanceValue::Value(PRESET_ICONS[index].to_owned());
                if let Some(focus) = self.appearance_editor.focus.clone() {
                    window.focus(&focus, cx);
                }
            }
            FocusTarget::MoreIcons | FocusTarget::Reset | FocusTarget::Cancel | FocusTarget::Save => {
                if let Some(focus) = self.appearance_editor.focus.clone() {
                    window.focus(&focus, cx);
                }
            }
            FocusTarget::IconSearch => {
                self.focus_appearance_search(false, window, cx);
            }
            FocusTarget::IconGrid => {
                self.focus_appearance_search(true, window, cx);
                self.sync_appearance_icon_grid_selection(cx);
            }
        }
        cx.notify();
    }

    fn focus_appearance_search(&mut self, grid_focused: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = self.icon_select.picker.as_mut() {
            picker.grid_focused = grid_focused;
        }
        let handle = if grid_focused { self.icon_select.grid_focus.clone() } else { self.icon_select.search_focus.clone() };
        if let Some(focus) = handle {
            window.focus(&focus, cx);
            if !grid_focused {
                self.blink_caret(InputId::IconSelectSearch, window, cx);
            }
        }
    }

    fn appearance_search_focused(&self, window: &Window) -> bool {
        let icon_select = &self.icon_select;
        icon_select.picker.as_ref().is_some_and(|picker| matches!(picker.target, IconTarget::AppearanceEditor))
            && [&icon_select.search_focus, &icon_select.grid_focus].into_iter().flatten().any(|focus| focus.is_focused(window))
    }

    /// `AppearanceIconSelectBox` (`selectionFollowsFocus: true`): moving focus inside the embedded icon grid updates
    /// the draft icon immediately; typing in the search box only filters and focuses without changing the draft.
    pub(super) fn sync_appearance_icon_grid_selection(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = self.icon_select.picker.as_ref().filter(|picker| matches!(picker.target, IconTarget::AppearanceEditor) && picker.grid_focused) else { return };
        let Some(icon) = picker.focused_icon() else { return };
        if self.appearance_editor.draft_icon.as_str() != Some(icon) {
            self.appearance_editor.draft_icon = AppearanceValue::Value(icon.to_owned());
            cx.notify();
        }
    }

    /// Sets the draft icon from a click or Enter in the embedded icon picker, keeping the editor open.
    pub(super) fn set_appearance_draft_icon(&mut self, icon: Option<&str>, cx: &mut Context<Self>) {
        self.appearance_editor.draft_icon = match icon {
            Some(icon) => AppearanceValue::Value(icon.to_owned()),
            None => AppearanceValue::Default,
        };
        if let Some(index) = icon.and_then(|icon| PRESET_ICONS.iter().position(|preset| *preset == icon)) {
            self.appearance_editor.icon_tab_stop = index;
        }
        cx.notify();
    }

    fn close_appearance_search(&mut self) {
        if self.icon_select.picker.as_ref().is_some_and(|picker| matches!(picker.target, IconTarget::AppearanceEditor)) {
            self.icon_select.picker = None;
        }
    }

    /// `AppearanceCombinedPanel.toggle('icon')`: expands/collapses the embedded icon search in place (replacing the
    /// preset icon row while expanded). A pointer click focuses the search input; keyboard keeps focus on More Icons.
    fn toggle_appearance_icons(&mut self, pointer: bool, window: &mut Window, cx: &mut Context<Self>) {
        let expanded = !self.appearance_editor.expanded_icons;
        self.appearance_editor.expanded_icons = expanded;
        match expanded {
            true => {
                self.icon_select.picker = Some(IconSelectBox::new(IconTarget::AppearanceEditor));
                self.icon_select.search_focus.get_or_insert_with(|| cx.focus_handle());
                self.icon_select.grid_focus.get_or_insert_with(|| cx.focus_handle());
                if pointer {
                    self.focus_appearance_target(FocusTarget::IconSearch, false, window, cx);
                } else {
                    self.focus_appearance_target(FocusTarget::MoreIcons, true, window, cx);
                }
            }
            false => {
                self.close_appearance_search();
                self.focus_appearance_target(FocusTarget::MoreIcons, !pointer, window, cx);
            }
        }
        cx.notify();
    }

    /// `AppearanceEditorWidget` Reset to Default button: clears both draft color and icon, and focuses Name.
    fn reset_appearance_editor_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.appearance_editor.draft_color = AppearanceValue::Default;
        self.appearance_editor.draft_icon = AppearanceValue::Default;
        self.appearance_editor.color_tab_stop = 0;
        self.appearance_editor.icon_tab_stop = 0;
        self.focus_appearance_target(FocusTarget::Name, false, window, cx);
        cx.notify();
    }

    /// terminalActions.ts `_open` `save`: commits only changed properties to the target terminals (preserving
    /// untouched names and mixed appearance), then closes the modal editor.
    pub(super) fn save_appearance_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.appearance_editor.open {
            return;
        }
        let terminals = self.appearance_editor.terminals.clone();
        let color_changed = self.appearance_editor.draft_color != self.appearance_editor.initial_color;
        let icon_changed = self.appearance_editor.draft_icon != self.appearance_editor.initial_icon;
        let draft_color = self.appearance_editor.draft_color.clone();
        let draft_icon = self.appearance_editor.draft_icon.clone();
        let rename = self.appearance_editor.name_changed && (!self.appearance_editor.same_name || self.appearance_editor.name.value != self.appearance_editor.initial_name);
        let new_name = self.appearance_editor.name.value.clone();

        for id in terminals {
            let Some(instance) = self.terminal_view.instance_mut(id) else { continue };
            if icon_changed {
                match &draft_icon {
                    AppearanceValue::Default => {
                        instance.user_icon = None;
                        instance.launch.icon = None;
                    }
                    AppearanceValue::Value(icon) => {
                        instance.user_icon = Some(icon.clone());
                    }
                    AppearanceValue::Mixed => {}
                }
            }
            if color_changed {
                match &draft_color {
                    AppearanceValue::Default => instance.launch.color = None,
                    AppearanceValue::Value(color) => instance.launch.color = Some(color.clone()),
                    AppearanceValue::Mixed => {}
                }
            }
            if rename {
                instance.user_title = (!new_name.is_empty()).then(|| new_name.clone());
            }
        }
        self.sync_terminals_to_host();
        self.close_modal_editor(window, cx);
        cx.notify();
    }

    fn appearance_reset_enabled(&self) -> bool {
        !self.appearance_editor.draft_icon.is_default() || !self.appearance_editor.draft_color.is_default()
    }

    fn appearance_tab_order(&self) -> Vec<FocusTarget> {
        let mut order = vec![FocusTarget::Name, FocusTarget::Color(self.appearance_editor.color_tab_stop)];
        if !self.appearance_editor.expanded_icons {
            order.push(FocusTarget::Icon(self.appearance_editor.icon_tab_stop));
        }
        order.push(FocusTarget::MoreIcons);
        if self.appearance_editor.expanded_icons {
            order.push(FocusTarget::IconSearch);
            if self.icon_select.picker.as_ref().is_some_and(|picker| picker.has_results()) {
                order.push(FocusTarget::IconGrid);
            }
        }
        if self.appearance_reset_enabled() {
            order.push(FocusTarget::Reset);
        }
        if cfg!(target_os = "windows") {
            order.push(FocusTarget::Save);
            order.push(FocusTarget::Cancel);
        } else {
            order.push(FocusTarget::Cancel);
            order.push(FocusTarget::Save);
        }
        order
    }

    /// Keyboard handling for the Appearance editor modal, ahead of `icon_select_box_key` and workbench keybindings.
    pub(super) fn appearance_editor_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.appearance_editor_focused(window) {
            return false;
        }
        let key = keystroke.key.as_str();
        let shift_tab = key == "tab" && keystroke.modifiers == gpui::Modifiers::shift();
        let plain = !keystroke.modifiers.modified();

        // Escape always dismisses the modal form, discarding unsaved draft changes.
        if key == "escape" && plain {
            self.close_modal_editor(window, cx);
            return true;
        }

        // Tab / Shift+Tab cycle through the form's enabled controls.
        if key == "tab" && (plain || shift_tab) {
            let order = self.appearance_tab_order();
            let current = self.current_appearance_focus(window);
            let index = order.iter().position(|target| same_tab_group(*target, current)).unwrap_or(0);
            let next = if shift_tab { (index + order.len() - 1) % order.len() } else { (index + 1) % order.len() };
            self.focus_appearance_target(order[next], true, window, cx);
            return true;
        }

        // Name input: Enter submits the form; all other keys belong to the input box.
        if self.appearance_editor.name_focus.as_ref().is_some_and(|focus| focus.is_focused(window)) {
            if key == "enter" && plain {
                self.save_appearance_editor(window, cx);
                return true;
            }
            return false;
        }

        // Embedded icon search & grid: Up from search returns to More Icons; other keys go to IconSelectBox.
        if self.appearance_search_focused(window) {
            let in_search = self.icon_select.picker.as_ref().is_some_and(|picker| !picker.grid_focused);
            if key == "up" && plain && in_search {
                self.focus_appearance_target(FocusTarget::MoreIcons, true, window, cx);
                return true;
            }
            return false;
        }

        if !plain {
            return false;
        }
        let target = self.appearance_editor.focused;
        match (target, key) {
            (FocusTarget::Color(index), "left") => {
                if index > 0 {
                    self.focus_appearance_target(FocusTarget::Color(index - 1), true, window, cx);
                }
                true
            }
            (FocusTarget::Color(index), "right") => {
                self.focus_appearance_target(FocusTarget::Color((index + 1).min(PRESET_COLORS.len() - 1)), true, window, cx);
                true
            }
            (FocusTarget::Color(_), "home") => {
                self.focus_appearance_target(FocusTarget::Color(0), true, window, cx);
                true
            }
            (FocusTarget::Color(_), "end") => {
                self.focus_appearance_target(FocusTarget::Color(PRESET_COLORS.len() - 1), true, window, cx);
                true
            }
            (FocusTarget::Color(index), "down") => {
                if self.appearance_editor.expanded_icons {
                    self.focus_appearance_target(FocusTarget::IconSearch, true, window, cx);
                } else {
                    self.focus_appearance_target(FocusTarget::Icon(index.min(PRESET_ICONS.len() - 1)), true, window, cx);
                }
                true
            }
            (FocusTarget::Color(index), "enter" | "space") => {
                self.focus_appearance_target(FocusTarget::Color(index), true, window, cx);
                true
            }
            (FocusTarget::Icon(index), "left") => {
                if index > 0 {
                    self.focus_appearance_target(FocusTarget::Icon(index - 1), true, window, cx);
                }
                true
            }
            (FocusTarget::Icon(index), "right") => {
                self.focus_appearance_target(FocusTarget::Icon((index + 1).min(PRESET_ICONS.len() - 1)), true, window, cx);
                true
            }
            (FocusTarget::Icon(_), "home") => {
                self.focus_appearance_target(FocusTarget::Icon(0), true, window, cx);
                true
            }
            (FocusTarget::Icon(_), "end") => {
                self.focus_appearance_target(FocusTarget::Icon(PRESET_ICONS.len() - 1), true, window, cx);
                true
            }
            (FocusTarget::Icon(index), "up") => {
                self.focus_appearance_target(FocusTarget::Color(index.min(PRESET_COLORS.len() - 1)), true, window, cx);
                true
            }
            (FocusTarget::Icon(index), "enter" | "space") => {
                self.focus_appearance_target(FocusTarget::Icon(index), true, window, cx);
                true
            }
            (FocusTarget::MoreIcons, "enter" | "space") => {
                self.toggle_appearance_icons(false, window, cx);
                true
            }
            (FocusTarget::MoreIcons, "down") => {
                if !self.appearance_editor.expanded_icons {
                    self.toggle_appearance_icons(false, window, cx);
                }
                self.focus_appearance_target(FocusTarget::IconSearch, true, window, cx);
                true
            }
            (FocusTarget::Reset, "enter" | "space") => {
                if self.appearance_reset_enabled() {
                    self.reset_appearance_editor_draft(window, cx);
                }
                true
            }
            (FocusTarget::Cancel, "enter" | "space") => {
                self.close_modal_editor(window, cx);
                true
            }
            (FocusTarget::Save, "enter" | "space") => {
                self.save_appearance_editor(window, cx);
                true
            }
            _ => false,
        }
    }

    fn current_appearance_focus(&self, window: &Window) -> FocusTarget {
        if self.appearance_editor.name_focus.as_ref().is_some_and(|focus| focus.is_focused(window)) {
            return FocusTarget::Name;
        }
        if self.icon_select.search_focus.as_ref().is_some_and(|focus| focus.is_focused(window)) {
            return FocusTarget::IconSearch;
        }
        if self.icon_select.grid_focus.as_ref().is_some_and(|focus| focus.is_focused(window)) {
            return FocusTarget::IconGrid;
        }
        self.appearance_editor.focused
    }

    pub(super) fn appearance_editor_widget(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let header = ModalHeader { icon: "", title: "Edit Terminal Tab", json_title: "", json_command: "", json_args: Vec::new(), resource: None, args: Vec::new() };
        let part_focus = self.appearance_editor.part_focus.clone().expect("the appearance editor is open");
        self.modal_editor_part(header, &part_focus, window, cx, |workbench, _, _, window, cx| workbench.appearance_editor_part(window, cx).1)
    }

    pub(super) fn appearance_editor_part(&mut self, window: &mut Window, cx: &mut Context<Self>) -> (FocusHandle, AnyElement) {
        let focus = self.appearance_editor.focus.clone().expect("the appearance editor is open");
        let part_focus = self.appearance_editor.part_focus.clone().expect("the appearance editor is open");
        let body = self.appearance_editor_body(window, cx);
        let footer = self.appearance_editor_footer(window, cx);
        let root = div()
            .id("appearance-editor")
            .debug_selector(|| "appearance-editor".into())
            .track_focus(&focus)
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .text_size(px(13.))
            .line_height(px(16.))
            .text_color(self.color("foreground"))
            .child(self.scrollable("appearance-editor-scroll", Some(&self.appearance_editor.scroll), body, cx).flex_1().min_h_0())
            .child(footer)
            .into_any_element();
        (part_focus, root)
    }

    fn appearance_editor_body(&self, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let default_icon = self.setting("terminal.integrated.tabs.defaultIcon");
        let default_icon = default_icon.as_str().unwrap_or("terminal");
        let preview_icon = self.appearance_editor.draft_icon.as_str().unwrap_or(default_icon);
        let preview_color = self.appearance_editor.draft_color.as_str().map(|id| self.color(id)).unwrap_or_else(|| self.color("foreground"));
        let name_focused = self.appearance_editor.name_focus.as_ref().is_some_and(|focus| focus.is_focused(window));
        let input_border = if name_focused { self.color("focusBorder") } else { self.theme.color("input.border").unwrap_or_default() };
        let placeholder = if self.appearance_editor.same_name {
            localize_key(Some("vs/workbench/contrib/terminal/browser/terminalActions#terminalNamePlaceholder"), "Terminal name")
        } else {
            localize_key(Some("vs/workbench/contrib/terminal/browser/terminalActions#terminalMixedNames"), "Multiple names")
        };

        let name_field = div()
            .id("appearance-editor-name-field")
            .debug_selector(|| "appearance-editor-name".into())
            .h(px(26.))
            .rounded(px(CHOICE_RADIUS))
            .flex()
            .items_center()
            .border_1()
            .border_color(input_border)
            .bg(self.color("input.background"))
            .child(div().w(px(24.)).h(px(24.)).flex_none().flex().items_center().justify_center().child(self.icon(preview_icon, 16., 16., preview_color)))
            .child(div().flex().flex_1().min_w_0().h_full().pl(px(4.)).pr(px(6.)).child(self.input_text(InputId::AppearanceName, InputLook { password: false, placeholder: Some(placeholder.into_owned()), focused: name_focused }, cx)));

        let name_section = div()
            .flex()
            .flex_col()
            .child(div().mb(px(4.)).font_weight(FontWeight::SEMIBOLD).child(localize_key(Some("vs/workbench/browser/appearanceCustomization/appearanceEditorWidget#name"), "Name").into_owned()))
            .child(name_field);

        let keyboard_focus = self.appearance_editor.keyboard_focus;
        let color_row: Vec<_> = (0..PRESET_COLORS.len()).map(|index| self.appearance_editor_choice(Row::Color, index, keyboard_focus, cx)).collect();
        let color_section = div()
            .flex()
            .flex_col()
            .child(div().mb(px(4.)).font_weight(FontWeight::SEMIBOLD).child(localize_key(Some("vs/workbench/browser/appearanceCustomization/appearanceCustomizationWidget#color"), "Color").into_owned()))
            .child(div().flex().items_center().justify_between().gap(px(GAP)).children(color_row));

        let more_focused = keyboard_focus && self.appearance_editor.focused == FocusTarget::MoreIcons;
        let chevron = if self.appearance_editor.expanded_icons { "chevron-up" } else { "chevron-down" };
        let foreground = self.color("foreground");
        let more_button = div()
            .id("appearance-more-icons")
            .debug_selector(|| "appearance-more-icons".into())
            .h(px(24.))
            .px(px(4.))
            .rounded(px(CHOICE_RADIUS))
            .flex()
            .items_center()
            .gap(px(4.))
            .cursor_pointer()
            .hover(|button| button.bg(self.color("toolbar.hoverBackground")))
            .when(more_focused, |button| button.border_1().border_color(self.color("focusBorder")))
            .child(localize_key(Some("vs/workbench/browser/appearanceCustomization/appearanceCustomizationWidget#moreIcons"), "More Icons").into_owned())
            .child(self.icon(chevron, 16., 16., foreground))
            .on_click(cx.listener(|workbench, _: &gpui::ClickEvent, window, cx| workbench.toggle_appearance_icons(true, window, cx)));

        let icon_header = div()
            .mb(px(4.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(localize_key(Some("vs/workbench/browser/appearanceCustomization/appearanceCustomizationWidget#icon"), "Icon").into_owned()))
            .child(more_button);

        let icon_content = match self.appearance_editor.expanded_icons {
            false => {
                let icon_row: Vec<_> = (0..PRESET_ICONS.len()).map(|index| self.appearance_editor_choice(Row::Icon, index, keyboard_focus, cx)).collect();
                div().flex().items_center().justify_between().gap(px(GAP)).children(icon_row).into_any_element()
            }
            true => {
                let picker = self.icon_select.picker.as_ref().filter(|picker| matches!(picker.target, IconTarget::AppearanceEditor));
                div()
                    .flex()
                    .flex_col()
                    .children(picker.map(|picker| {
                        div().flex().flex_col().child(self.icon_select_search(window, cx)).child(div().mx(px(-15.)).child(self.icon_grid(picker, icon_grid(), ICON_GRID_HEIGHT, window, cx)))
                    }))
                    .into_any_element()
            }
        };

        let icon_section = div().mt(px(12.)).flex().flex_col().child(icon_header).child(icon_content);

        div()
            .id("appearance-editor-body")
            .pt(px(4.))
            .pb(px(16.))
            .px(px(FORM_PADDING))
            .flex()
            .flex_col()
            .child(name_section)
            .child(div().mt(px(12.)).flex().flex_col().child(color_section).child(icon_section))
    }

    fn appearance_editor_choice(&self, row: Row, index: usize, keyboard_focus: bool, cx: &mut Context<Self>) -> AnyElement {
        let foreground = self.color("foreground");
        let content = match row {
            Row::Color => {
                let ink = self.theme.color("menu.border").unwrap_or(self.color("descriptionForeground"));
                let swatch = div().size(px(SWATCH)).rounded_full().border_1().border_color(ink).bg(self.color(PRESET_COLORS[index].0));
                // appearanceCustomizationWidget.ts `createChoice` defaults the hover to the color label.
                let hover = self.hover_target(("appearance-color-hover", index), HoverContent::Text(preset_color_label(index)), HoverOptions::action_item());
                div().size(px(CHOICE)).flex().items_center().justify_center().child(swatch).child(hover)
            }
            Row::Icon => self.icon(PRESET_ICONS[index], CHOICE, 16., foreground),
        };
        let checked = match row {
            Row::Color => self.appearance_editor.draft_color.as_str() == Some(PRESET_COLORS[index].0),
            Row::Icon => self.appearance_editor.draft_icon.as_str() == Some(PRESET_ICONS[index]),
        };
        let target = match row {
            Row::Color => FocusTarget::Color(index),
            Row::Icon => FocusTarget::Icon(index),
        };
        let focused = keyboard_focus && self.appearance_editor.focused == target;
        let hover = self.color("toolbar.hoverBackground");
        let active_bg = self.color("inputOption.activeBackground");
        let active_border = self.color("inputOption.activeBorder");
        let focus_border = self.color("focusBorder");
        content
            .id((if row == Row::Color { "appearance-color" } else { "appearance-icon" }, index))
            .debug_selector(move || format!("appearance-{}-{index}", if row == Row::Color { "color" } else { "icon" }))
            .relative()
            .flex_none()
            .rounded(px(CHOICE_RADIUS))
            .cursor_pointer()
            .when(checked, |choice| choice.bg(active_bg).border_1().border_color(active_border))
            .hover(|choice| choice.bg(hover))
            .when(focused, |choice| {
                choice.child(div().absolute().top(px(-1.)).left(px(-1.)).size(px(CHOICE + 2.)).rounded(px(CHOICE_RADIUS + 1.)).border_1().border_color(focus_border))
            })
            .when(checked, |choice| choice.child(current_marker(foreground)))
            .on_click(cx.listener(move |workbench, _: &gpui::ClickEvent, window, cx| workbench.focus_appearance_target(target, false, window, cx)))
            .into_any_element()
    }

    fn appearance_editor_footer(&self, _window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let reset_enabled = self.appearance_reset_enabled();
        let reset = self.appearance_editor_button("appearance-editor-reset", localize_key(Some("vs/workbench/browser/appearanceCustomization/appearanceEditorWidget#resetToDefault"), "Reset to Default").into_owned(), false, reset_enabled, FocusTarget::Reset, cx.listener(|workbench, _: &gpui::ClickEvent, window, cx| workbench.reset_appearance_editor_draft(window, cx)));
        let cancel = self.appearance_editor_button("appearance-editor-cancel", localize_key(Some("vs/workbench/browser/appearanceCustomization/appearanceEditorWidget#cancel"), "Cancel").into_owned(), false, true, FocusTarget::Cancel, cx.listener(|workbench, _: &gpui::ClickEvent, window, cx| workbench.close_modal_editor(window, cx)));
        let save = self.appearance_editor_button("appearance-editor-save", localize_key(Some("vs/workbench/browser/appearanceCustomization/appearanceEditor#appearanceEditor.save"), "Save").into_owned(), true, true, FocusTarget::Save, cx.listener(|workbench, _: &gpui::ClickEvent, window, cx| workbench.save_appearance_editor(window, cx)));
        let mut footer = div().flex_none().px(px(FORM_PADDING)).pb(px(FORM_PADDING)).flex().items_center().justify_end().gap(px(8.)).child(reset);
        if cfg!(target_os = "windows") {
            footer = footer.child(save).child(cancel);
        } else {
            footer = footer.child(cancel).child(save);
        }
        footer
    }

    fn appearance_editor_button(
        &self,
        id: &'static str,
        label: String,
        primary: bool,
        enabled: bool,
        target: FocusTarget,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> AnyElement {
        let (bg_key, fg_key, hover_key) = match primary {
            true => ("button.background", "button.foreground", "button.hoverBackground"),
            false => ("button.secondaryBackground", "button.secondaryForeground", "button.secondaryHoverBackground"),
        };
        let border = self.theme.color(if primary { "button.border" } else { "button.secondaryBorder" }).unwrap_or_default();
        let focused = self.appearance_editor.keyboard_focus && self.appearance_editor.focused == target;
        div()
            .id(id)
            .debug_selector(move || id.into())
            .px(px(12.))
            .py(px(4.))
            .rounded(px(CHOICE_RADIUS))
            .bg(self.color(bg_key))
            .text_color(self.color(fg_key))
            .border_1()
            .border_color(if focused { self.color("focusBorder") } else { border })
            .when(enabled, |button| button.cursor_pointer().hover(|button| button.bg(self.color(hover_key))).on_click(on_click))
            .when(!enabled, |button| button.opacity(0.4).on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()))
            .child(label)
            .into_any_element()
    }
}

fn same_tab_group(a: FocusTarget, b: FocusTarget) -> bool {
    matches!(
        (a, b),
        (FocusTarget::Name, FocusTarget::Name)
            | (FocusTarget::Color(_), FocusTarget::Color(_))
            | (FocusTarget::Icon(_), FocusTarget::Icon(_))
            | (FocusTarget::MoreIcons, FocusTarget::MoreIcons)
            | (FocusTarget::IconSearch, FocusTarget::IconSearch)
            | (FocusTarget::IconGrid, FocusTarget::IconGrid)
            | (FocusTarget::Reset, FocusTarget::Reset)
            | (FocusTarget::Cancel, FocusTarget::Cancel)
            | (FocusTarget::Save, FocusTarget::Save)
    )
}
