//! The Terminal view (terminalView.ts `TerminalViewPane` with terminalTabbedView.ts): the groups of terminals,
//! side by side when split, with the tabs list at their right once there are two terminals.

pub(super) mod grid;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod ime;
mod pty_turn;
mod tabs_sash;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::StreamExt;
use futures::channel::oneshot;
use ghostty_vt::{Config, CursorShape, CursorStyle, Scroll, SelectionType, Side, TermMode};
use gpui::{Bounds, ClipboardItem, Context, Div, ExternalPaths, FocusHandle, FontWeight, Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollDelta, ScrollEvent, SharedString, Size, Window, canvas, div, prelude::*, px};
use config::configuration::Overrides;
use config::service::Target;
use config::workspace::WorkspaceFolder;
use serde_json::{Value, json};

use self::grid::{CellMetrics, GUTTER, Look, SCROLLBAR_WIDTH, SCROLLBAR_WIDTH_MODERN};
use super::Workbench;
use super::explorer_actions::DraggedItems;
use super::panel::PanelView;
use super::task_service::WaitOnExit;
use crate::commands::Outcome;
use crate::editor::smooth_scroll::SmoothScroll;
use crate::keybindings::Resolution;
use crate::main_thread_quick_open::Owner;
use crate::menus::{MenuAction, MenuId};
use crate::quick_input::{Button, Entry, Event, Item, Kind, QuickInput, Severity};
use crate::terminal::colors::TerminalColors;
use crate::terminal::environment_collection::EnvironmentCollections;
use crate::terminal::PtyReceiver;
use crate::terminal::flow_control::FlowControl;
use crate::terminal::keys::{self, KeyResult};
use crate::terminal::kitty_keyboard;
use crate::terminal::mouse::{self, MouseAction};
use crate::terminal::profiles::{self, Profile};
use crate::terminal::pty::PtyEvent;
use crate::terminal::skip_shell::DEFAULT_COMMANDS_TO_SKIP_SHELL;
use crate::terminal::{ShellLaunchConfig, TerminalInstance, create_environment};

/// `TerminalExitReason`.
pub(super) const EXIT_REASON_PROCESS: u8 = 2;
pub(super) const EXIT_REASON_USER: u8 = 3;
pub(super) const EXIT_REASON_EXTENSION: u8 = 4;

/// terminal.ts `TERMINAL_VIEW_ID`.
pub const TERMINAL_VIEW_ID: &str = "terminal";

/// terminalInstance.ts `_setupTitlePolling`: node-pty's process title is read every 200 ms on macOS.
const TITLE_POLL_INTERVAL: Duration = Duration::from_millis(200);
/// xterm.js CursorBlinkStateManager `BLINK_INTERVAL`.
const CURSOR_BLINK_INTERVAL: Duration = Duration::from_millis(600);
/// DEC mode 2026 synchronized output safety timeout: flush if a program never sends `?2026l`.
const SYNCHRONIZED_OUTPUT_TIMEOUT: Duration = Duration::from_secs(1);
/// terminalTabsList.ts `TerminalTabsListSizes.TabHeight`.
const TAB_HEIGHT: f32 = 22.;
/// monaco's `ScrollableElement` wheel sensitivity: px per wheel unit.
const SCROLL_WHEEL_SENSITIVITY: f32 = 50.;

/// Same 120 Hz timer as the editor in smooth_scrolling.rs.
const TERMINAL_SMOOTH_FRAME: Duration = Duration::from_millis(8);

struct TerminalSmoothScroll {
    animation: SmoothScroll,
    revision: u64,
    /// Another viewport row means a drag, typing or output took over.
    applied: i64,
    _frames: gpui::Task<()>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SelectionDrag {
    Idle,
    Active(u32),
    /// The finished or abandoned drag must not report to a PTY before a new left press.
    Canceled,
}

pub struct TerminalView {
    pub(super) focus: FocusHandle,
    #[cfg(target_os = "macos")]
    ime_blur: Option<(ime::Owner, [gpui::Subscription; 2])>,
    pub(super) instances: Vec<TerminalInstance>,
    /// terminalService.ts `createDetachedTerminal`: read-only terminals without a process, in no group or list.
    pub(super) detached: Vec<TerminalInstance>,
    /// terminalGroupService.ts groups: each holds instance ids, laid out side by side.
    pub(super) groups: Vec<Group>,
    pub(super) active_group: usize,
    /// terminalEditorService.ts instances: the terminals the editor area shows, in no group.
    pub(super) editor_instances: Vec<u32>,
    /// The restored terminal editors whose process starts once a window is there (`reviveInput`).
    pub(super) revives: Vec<super::terminal_editor::TerminalRevive>,
    /// `terminalService.activeInstance` when it is an editor's terminal, else the active group's pane is.
    pub(super) active_editor: Option<u32>,
    /// terminalService.ts `_activeInstance` for Focus Terminal when no terminal has focus. A text editor
    /// clears the input target above but leaves this editor available to reveal.
    pub(super) last_active_editor: Option<u32>,
    next_id: u32,
    pub(super) metrics: Option<CellMetrics>,
    /// Where each instance's pane painted, for its mouse events.
    pub(super) pane_bounds: HashMap<u32, Bounds<Pixels>>,
    pub(super) hovered: Option<u32>,
    /// The terminal whose scrollbar the window's edge gutter hovers (edgeScrollbar.ts `setHovered`).
    pub(super) scrollbar_edge_hovered: Option<u32>,
    pub(super) scrollbar_drag: Option<super::terminal_scrollbar::TerminalSliderDrag>,
    /// The tab row under the pointer, whose inline actions show: gpui `group_hover` toggling their display panics.
    tab_hovered: Option<u32>,
    tabs_sash: tabs_sash::TabsSash,
    /// The local left-button gesture, including an owner that disappeared while dragging.
    selecting: SelectionDrag,
    selection_serial: u64,
    /// The wheel's fraction of a line not scrolled yet.
    scroll_remainder: f32,
    /// The running `terminal.integrated.smoothScrolling` animations, one per instance.
    smooth_scrolling: HashMap<u32, TerminalSmoothScroll>,
    title_polling: bool,
    /// A cursor that blinks (`cursorBlinking` or a program's DECSCUSR) drew with the focus since the last toggle, and is
    /// in its hidden phase.
    cursor_blinking: bool,
    cursor_blink_off: bool,
    cursor_blink_running: bool,
    /// The view that drew the Terminal view last: the panel's part view, or the part's it moved to.
    drawn_in: Option<gpui::EntityId>,
    /// The Cmd+trackpad zoom's fraction of a step not applied yet.
    pub(super) zoom_remainder: f32,
    /// Set once a terminal was created: `terminalHasBeenCreated`.
    has_been_created: bool,
    pub(super) find: super::terminal_find::TerminalFind,
    /// What the extension host was told (mainThreadTerminalService.ts): the active terminal and the events it asked for.
    pub(super) host: HostTerminals,
    pub(super) suggest: super::terminal_suggest::TerminalSuggest,
    pub(super) history: super::terminal_history::TerminalHistories,
    /// The instance whose sticky scroll overlay the pointer is over.
    pub(super) sticky_hovered: Option<u32>,
    /// The command guide under the pointer: its instance and buffer rows.
    pub(super) command_guide: Option<(u32, std::ops::Range<i64>)>,
    /// The shown OSC 99 notifications: instance, the handler's key, the notification's key.
    pub(super) osc99_notifications: Vec<(u32, u64, u64)>,
    /// The last resize: its instance, `cols x rows` and the timer that hides it.
    pub(super) resize_overlay: Option<(u32, String, gpui::Task<()>)>,
    /// Safety timers releasing DEC 2026 synchronized output holds if a program never ends them.
    pub(super) sync_output_timers: HashMap<u32, gpui::Task<()>>,
    pub(super) quick_fixes: super::terminal_quick_fix::TerminalQuickFixes,
    /// The link under the pointer and whether the link modifier is down.
    pub(super) hovered_link: Option<super::terminal_links::HoveredLink>,
    /// The link whose hover shows: a click on the hover's link activates it (terminalLinkManager.ts `_showHover`).
    pub(super) link_in_hover: Option<super::terminal_links::TerminalLink>,
    pub(super) link_modifier: bool,
    pub(super) extension_links: super::terminal_links::ExtensionLinks,
    /// The instances whose initial hint a key or a click dismissed for good.
    pub(super) initial_hint_dismissed: std::collections::HashSet<u32>,
    /// Where the title's "..." painted, the anchor of its menu.
    more_actions_bounds: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    /// Where the panel's and the terminal editor's profile chevrons painted, the anchors of their dropdowns.
    profile_chevron_bounds: [std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>; 2],
}

#[derive(Default)]
pub(super) struct HostTerminals {
    pub active: Option<u32>,
    /// `$startSendingDataEvents`: process data goes to the host (`window.onDidWriteTerminalData`).
    pub data_events: bool,
    /// `$startSendingCommandEvents`: finished commands go to the host (`onDidExecuteTerminalCommand`).
    pub command_events: bool,
    pub environment_collections: EnvironmentCollections,
    /// `_persistCollectionsEventually`: the write at the end of the second after the last one, when one waits.
    pub persist_collections: Option<gpui::Task<()>>,
    /// When the collections were last handed to a write.
    pub collections_persisted: Option<std::time::Instant>,
    /// The serialized collections a background write has yet to store.
    pub collections_to_write: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    pub reported: HashMap<u32, super::terminal_host::Reported>,
    /// `$registerProfileProvider`: the extension and profile id of each provider.
    pub profile_providers: Vec<(String, String)>,
}

pub(super) struct Group {
    pub(super) instances: Vec<u32>,
    pub(super) active: usize,
}

#[derive(Default)]
struct AppliedTerminalData {
    input_changed: bool,
    redraw_all: bool,
    render_hold_released: bool,
}

/// terminal.ts `TerminalLocation`: a new instance joins a group of the panel, or the editor area opens it.
pub(super) enum TerminalLocation {
    Panel { split_from: Option<u32> },
    Editor,
}

/// A row of the profile picker.
#[derive(Clone)]
pub enum ProfilePick {
    Shell(Profile),
    Contributed(ContributedProfile),
}

impl ProfilePick {
    /// `profileName`: what `terminal.integrated.defaultProfile.osx` names the profile by.
    fn name(&self) -> &str {
        match self {
            ProfilePick::Shell(profile) => &profile.name,
            ProfilePick::Contributed(profile) => &profile.title,
        }
    }
}

/// `IExtensionTerminalProfile`: an entry of an extension's `contributes.terminal.profiles`.
#[derive(Clone, Debug, PartialEq)]
pub struct ContributedProfile {
    pub extension_id: String,
    pub id: String,
    pub title: String,
    pub icon: Option<String>,
    pub color: Option<String>,
}

/// What a terminal quick input does when it is accepted.
#[derive(Clone)]
pub enum TerminalInput {
    /// `TerminalProfileQuickpick`: create a terminal with the picked profile, in the editor area with `in_editor`, or
    /// make it the default.
    Profiles { profiles: Vec<ProfilePick>, set_default: bool, in_editor: bool },
    /// `renameWithQuickPick` for an instance id.
    Rename(u32),
    /// `changeColor`'s picker: the standard color keys by handle, then Reset to default.
    Color { instance: u32, colors: Vec<&'static str> },
    /// `changeIcon`'s `IconPicker` quick widget.
    Icon,
    /// The "Configure Terminal Profile" button's name input: the profile to copy and the names already configured.
    ProfileName { profile: Profile, existing: Vec<String> },
    /// Send Sequence's input box.
    SendSequence,
    /// Write Data to Terminal's input box.
    WriteData,
    /// Send Signal's picker, then its manual entry.
    Signal,
    ManualSignal,
    /// Run Recent Command and Go to Recent Directory: what each pick runs, in which terminal.
    RunRecent { kind: super::terminal_history::RecentKind, picks: Vec<super::terminal_history::RecentPick>, fuzzy: bool, instance: u32 },
    /// The command decorations' Toggle Visibility picker.
    DecorationVisibility,
}

impl TerminalView {
    pub(super) fn cancel_smooth_scroll(&mut self, id: u32) {
        self.smooth_scrolling.remove(&id);
    }

    pub fn new(cx: &mut gpui::App) -> Self {
        if cfg!(windows) {
            profiles::prefetch_wsl_distros();
        }
        TerminalView {
            focus: cx.focus_handle().tab_stop(true),
            #[cfg(target_os = "macos")]
            ime_blur: None,
            instances: Vec::new(),
            detached: Vec::new(),
            groups: Vec::new(),
            active_group: 0,
            editor_instances: Vec::new(),
            revives: Vec::new(),
            active_editor: None,
            last_active_editor: None,
            next_id: 1,
            metrics: None,
            pane_bounds: HashMap::new(),
            hovered: None,
            scrollbar_edge_hovered: None,
            scrollbar_drag: None,
            tab_hovered: None,
            tabs_sash: Default::default(),
            selecting: SelectionDrag::Idle,
            selection_serial: 0,
            scroll_remainder: 0.,
            smooth_scrolling: HashMap::new(),
            title_polling: false,
            cursor_blinking: false,
            cursor_blink_off: false,
            cursor_blink_running: false,
            drawn_in: None,
            zoom_remainder: 0.,
            find: super::terminal_find::TerminalFind::new(cx),
            has_been_created: false,
            host: HostTerminals::default(),
            suggest: Default::default(),
            history: Default::default(),
            sticky_hovered: None,
            command_guide: None,
            osc99_notifications: Vec::new(),
            resize_overlay: None,
            sync_output_timers: HashMap::new(),
            quick_fixes: Default::default(),
            hovered_link: None,
            link_in_hover: None,
            link_modifier: false,
            extension_links: Default::default(),
            initial_hint_dismissed: Default::default(),
            more_actions_bounds: Default::default(),
            profile_chevron_bounds: Default::default(),
        }
    }

    pub(super) fn drawn_in(&self) -> Option<gpui::EntityId> {
        self.drawn_in
    }

    pub(super) fn active_instance_id(&self) -> Option<u32> {
        self.active_editor.or_else(|| self.group_active_instance_id())
    }

    /// `terminalGroupService.activeInstance`: the active group's pane.
    pub(super) fn group_active_instance_id(&self) -> Option<u32> {
        let group = self.groups.get(self.active_group)?;
        group.instances.get(group.active).copied()
    }

    pub(super) fn reserve_id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id - 1
    }

    pub(super) fn instance(&self, id: u32) -> Option<&TerminalInstance> {
        self.instances.iter().chain(&self.detached).find(|instance| instance.id == id)
    }

    pub(super) fn instance_mut(&mut self, id: u32) -> Option<&mut TerminalInstance> {
        self.instances.iter_mut().chain(&mut self.detached).find(|instance| instance.id == id)
    }

    /// A detached terminal of `rows` by `cols`, its id counting down from `u32::MAX` so the instance ids of the
    /// terminals stay as upstream's.
    pub(super) fn create_detached(&mut self, cols: u16, rows: u16, config: Config) -> u32 {
        let id = u32::MAX - self.detached.len() as u32;
        let launch = crate::terminal::ShellLaunchConfig { extension_pty: true, hide_from_user: true, ..Default::default() };
        self.detached.push(TerminalInstance::new(id, launch, cols, rows, config).0);
        id
    }

    /// The pane's cell: testResultsOutput.ts attaches a detached terminal with `enableGpu: false`, so its
    /// DomRenderer cell is the unrounded advance.
    pub(super) fn pane_metrics(&self, id: u32) -> Option<CellMetrics> {
        let metrics = self.metrics.clone()?;
        if !self.detached.iter().any(|instance| instance.id == id) {
            return Some(metrics);
        }
        Some(CellMetrics { cell_width: metrics.dom_cell_width, ..metrics })
    }

    pub(super) fn active_instance_mut(&mut self) -> Option<&mut TerminalInstance> {
        let id = self.active_instance_id()?;
        self.instance_mut(id)
    }

    /// The instance ids of each group, in order.
    pub(super) fn group_instances(&self) -> Vec<Vec<u32>> {
        self.groups.iter().map(|group| group.instances.clone()).collect()
    }

    /// `showBackgroundTerminal`: a terminal hidden from the user joins the view as its own group.
    pub(super) fn show_background(&mut self, id: u32) {
        if self.instance(id).is_some() && !self.groups.iter().any(|group| group.instances.contains(&id)) {
            self.groups.push(Group { instances: vec![id], active: 0 });
        }
    }

    // Panel tabs and splits share a focus handle. A hidden pane may not paint again until it is active.
    fn reset_ime(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(instance) = self.active_instance_mut() {
            instance.reset_ime();
        }
    }

    /// A text editor or the panel can take over without another paint of the outgoing terminal editor.
    pub(super) fn clear_active_editor(&mut self) {
        if self.active_editor.is_some() {
            self.reset_ime();
            self.active_editor = None;
        }
    }

    /// `setActiveInstance`: the group holding `id` and its pane become active.
    pub(super) fn set_active(&mut self, id: u32) {
        if self.active_instance_id() != Some(id) {
            self.reset_ime();
        }
        self.active_editor = self.editor_instances.contains(&id).then_some(id);
        self.last_active_editor = self.active_editor;
        self.select_panel_instance(id);
    }

    /// terminalGroupService.setActiveInstance changes the selected panel pane independently
    /// of a terminal editor that still owns keyboard input.
    pub(super) fn select_panel_instance(&mut self, id: u32) {
        for (group_index, group) in self.groups.iter_mut().enumerate() {
            if let Some(index) = group.instances.iter().position(|&instance| instance == id) {
                group.active = index;
                self.active_group = group_index;
            }
        }
    }

    /// `terminalGroupService.removeInstance`: the pane leaves its group, and an emptied group goes.
    pub(super) fn remove_from_groups(&mut self, id: u32) {
        // Moving the terminal to the editor keeps the id, but not the pane that owns the gesture.
        if self.selecting == SelectionDrag::Active(id) {
            self.selecting = SelectionDrag::Canceled;
        }
        let previous = self.active_instance_id();
        for group in &mut self.groups {
            if let Some(index) = group.instances.iter().position(|&instance| instance == id) {
                group.instances.remove(index);
                group.active = group.active.min(group.instances.len().saturating_sub(1));
            }
        }
        if let Some(empty) = self.groups.iter().position(|group| group.instances.is_empty()) {
            self.groups.remove(empty);
            if self.active_group >= empty && self.active_group > 0 {
                self.active_group -= 1;
            }
        }
        if previous != self.active_instance_id() && let Some(instance) = previous.and_then(|id| self.instance_mut(id)) {
            instance.reset_ime();
        }
    }

    /// `terminalGroupService.createGroup(instance)`: the instance becomes the active group of its own.
    pub(super) fn add_group(&mut self, id: u32) {
        // The first panel instance becomes the last active terminal even without show().
        // A focused editor still receives keys through active_editor.
        if self.groups.is_empty() {
            self.last_active_editor = None;
        }
        if self.active_editor.is_none() {
            self.reset_ime();
        }
        self.groups.push(Group { instances: vec![id], active: 0 });
        self.active_group = self.groups.len() - 1;
    }

    /// terminalTabbedView.ts `_shouldShowTabs`.
    fn should_show_tabs(&self, enabled: bool, hide_condition: &str) -> bool {
        enabled
            && match hide_condition {
                "never" => true,
                "singleTerminal" => self.groups.len() > 1 || self.groups.first().is_some_and(|group| group.instances.len() > 1),
                "singleGroup" => self.groups.len() > 1,
                _ => false,
            }
    }
}

/// The id prefixes of the dropdown's profile items, followed by the profile's index: each runs its own action.
const PROFILE_CREATE_ITEM: &str = "workbench.action.terminal.newWithProfile/";
const PROFILE_SPLIT_ITEM: &str = "workbench.action.terminal.split/";

/// terminalMenus.ts `isAiProfileName`, and `isAiContributedProfile` for a contributed profile.
fn is_ai_profile(pick: &ProfilePick) -> bool {
    let name = pick.name().to_lowercase();
    let ai_extension = matches!(pick, ProfilePick::Contributed(profile) if matches!(profile.extension_id.to_lowercase().as_str(), "github.copilot-chat" | "anthropic.claude-code"));
    ai_extension || name.contains("copilot") || name.contains("claude")
}

/// terminalMenus.ts `getTerminalActionBarArgs`'s profile items: a create item per profile (`picks` without the auto
/// detected ones), the AI profiles first and a separator after them, and the same items for the "Split Terminal with
/// Profile" submenu. The default profile reads "{0} (Default)"; each item's id is its prefix and its index in `picks`.
fn profile_dropdown_actions(picks: &[ProfilePick], default_name: &str) -> (Vec<MenuAction>, Vec<MenuAction>) {
    let item = |prefix: &str, index: usize, pick: &ProfilePick| {
        // `sanitizedProfileName`.
        let name = pick.name().replace(['\n', '\r', '\t'], "");
        let title = match pick.name() == default_name {
            true => crate::nls::localize_args("vs/workbench/contrib/terminal/browser/terminalMenus#defaultTerminalProfile", "{0} (Default)", &[&name]),
            false => name,
        };
        MenuAction::Command { id: format!("{prefix}{index}"), title, enabled: true, checked: false, alt: None }
    };
    // Shell profiles before contributed ones in each half, as `picks` has them.
    let (ai, other): (Vec<(usize, &ProfilePick)>, Vec<(usize, &ProfilePick)>) = picks.iter().enumerate().partition(|(_, pick)| is_ai_profile(pick));
    let mut create = Vec::new();
    let mut split = Vec::new();
    for (index, pick) in &ai {
        create.push(item(PROFILE_CREATE_ITEM, *index, pick));
        split.push(item(PROFILE_SPLIT_ITEM, *index, pick));
    }
    if !ai.is_empty() && !other.is_empty() {
        create.push(MenuAction::Separator);
    }
    for (index, pick) in &other {
        create.push(item(PROFILE_CREATE_ITEM, *index, pick));
        split.push(item(PROFILE_SPLIT_ITEM, *index, pick));
    }
    (create, split)
}

impl Workbench {
    pub(super) fn register_terminal_actions(&mut self) {
        self.commands.register("workbench.action.terminal.toggleTerminal", |workbench, _, window, cx| {
            if workbench.terminal_view_visible() && workbench.terminal_view.focus.is_focused(window) {
                workbench.close_terminal_view(cx);
            } else {
                workbench.open_terminal_view(window, cx);
            }
            Outcome::done()
        });
        // terminalActions.ts `focusActiveTerminal`: the active instance of the editor area is focused in its editor.
        self.commands.register("workbench.action.terminal.focus", |workbench, _, window, cx| {
            let view = &workbench.terminal_view;
            let editor = if view.focus.is_focused(window) { view.active_editor } else { view.last_active_editor };
            match editor {
                Some(id) => workbench.reveal_terminal_editor(id, false, window, cx),
                None => workbench.open_terminal_view(window, cx),
            }
            Outcome::done()
        });
        self.commands.register("workbench.action.terminal.new", |workbench, _, window, cx| {
            workbench.create_new_terminal(window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.terminal.split", |workbench, args, window, cx| {
            // terminalService.ts `getInstanceHost`: TerminalLocation.Panel uses the group service.
            if args.first().is_some_and(|options| options["location"] == 1) {
                let Some(parent) = workbench.terminal_view.group_active_instance_id() else { return Outcome::done() };
                workbench.terminal_view.set_active(parent);
            }
            workbench.create_terminal(None, true, window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.terminal.newWithProfile", |workbench, args, window, cx| {
            // `{ profileName, location? }` creates the named profile from `availableProfiles` (no contributed ones).
            if let Some(name) = args.first().and_then(|args| args.get("profileName")) {
                let Some(profile) = workbench.terminal_profiles().into_iter().find(|profile| *name == profile.name) else {
                    return Outcome::error(format!("Could not find terminal profile \"{}\"", name.as_str().unwrap_or_default()));
                };
                if args[0]["location"] == "editor" {
                    workbench.create_terminal_editor(Some(profile), super::terminal_editor::EditorTarget::Active, window, cx);
                } else {
                    workbench.create_terminal(Some(profile), false, window, cx);
                }
                return Outcome::done();
            }
            workbench.show_terminal_profiles(false, super::terminal_editor::profile_location_is_editor(&args), window, cx);
            Outcome::done()
        });
        // terminalActions.ts `ConfigureTerminalSettings`: the settings editor filtered to the terminal's settings.
        self.commands.register("workbench.action.terminal.openSettings", |workbench, _, window, cx| {
            workbench.open_settings_editor(Some("@feature:terminal".into()), None, window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.terminal.selectDefaultShell", |workbench, _, window, cx| {
            workbench.show_terminal_profiles(true, false, window, cx);
            Outcome::done()
        });
        // terminalActions.ts `Kill` uses groupService.activeInstance, even with a terminal editor active.
        self.commands.register("workbench.action.terminal.kill", |workbench, _, window, cx| {
            if let Some(id) = workbench.terminal_view.group_active_instance_id() {
                workbench.kill_terminal(id, window, cx);
            }
            Outcome::done()
        });
        self.commands.register("workbench.action.terminal.killViewOrEditor", |workbench, _, window, cx| {
            if let Some(id) = workbench.terminal_view.active_instance_id() {
                workbench.kill_terminal(id, window, cx);
            }
            Outcome::done()
        });
        self.commands.register("workbench.action.terminal.killEditor", |workbench, _, window, cx| {
            if let Some(id) = workbench.terminal_view.active_instance_id() {
                workbench.kill_terminal(id, window, cx);
            }
            Outcome::done()
        });
        self.commands.register("workbench.action.terminal.killAll", |workbench, _, window, cx| {
            let ids: Vec<u32> = workbench.terminal_view.instances.iter().map(|instance| instance.id).collect();
            for id in ids {
                workbench.kill_terminal(id, window, cx);
            }
            Outcome::done()
        });
        self.commands.register("workbench.action.terminal.rename", |workbench, _, window, cx| {
            if let Some(id) = workbench.terminal_view.active_instance_id() {
                workbench.show_terminal_rename(id, window, cx);
            }
            Outcome::done()
        });
        // terminalActions.ts `registerTerminalAppearanceActions`: with appearance customization on, opens Edit Terminal Tab.
        self.commands.register("workbench.action.terminal.changeColor", |workbench, _, window, cx| {
            match workbench.terminal_view.active_instance_id() {
                Some(id) if workbench.appearance_customization_enabled() => workbench.open_terminal_appearance_editor(vec![id], Some(super::appearance_customization::Row::Color), window, cx),
                Some(id) => workbench.show_terminal_color_picker(id, window, cx),
                None => {}
            }
            Outcome::done()
        });
        self.commands.register("workbench.action.terminal.changeIcon", |workbench, _, window, cx| {
            match workbench.terminal_view.active_instance_id() {
                Some(id) if workbench.appearance_customization_enabled() => workbench.open_terminal_appearance_editor(vec![id], Some(super::appearance_customization::Row::Icon), window, cx),
                Some(id) => workbench.show_terminal_icon_picker(id, window, cx),
                None => {}
            }
            Outcome::done()
        });
        self.commands.register("workbench.action.terminal.sizeToContentWidth", |workbench, _, window, cx| {
            let Some(id) = workbench.terminal_view.active_instance_id() else { return Outcome::done() };
            let char_width = workbench.terminal_metrics(window).cell_width;
            if let Some(instance) = workbench.terminal_view.instance_mut(id) {
                instance.toggle_size_to_content_width(char_width);
            }
            workbench.terminal_view.focus.focus(window, cx);
            cx.notify();
            Outcome::done()
        });
        // terminalActions.ts: the *ActiveTab commands act on the tab list's selection, which is the active row here.
        for (tab_command, command) in [
            ("workbench.action.terminal.splitActiveTab", "workbench.action.terminal.split"),
            ("workbench.action.terminal.renameActiveTab", "workbench.action.terminal.rename"),
            ("workbench.action.terminal.changeIconActiveTab", "workbench.action.terminal.changeIcon"),
            ("workbench.action.terminal.changeColorActiveTab", "workbench.action.terminal.changeColor"),
            ("workbench.action.terminal.killActiveTab", "workbench.action.terminal.kill"),
        ] {
            self.commands.register(tab_command, move |workbench, args, window, cx| workbench.execute_command(command, args, window, cx));
        }
        self.commands.register("workbench.action.terminal.clear", |workbench, _, _, cx| {
            if let Some(instance) = workbench.terminal_view.active_instance_mut() {
                let id = instance.id;
                instance.clear();
                workbench.terminal_view.sync_output_timers.remove(&id);
            }
            cx.notify();
            Outcome::done()
        });
        self.commands.register("workbench.action.terminal.runSelectedText", |workbench, _, window, cx| {
            workbench.run_selected_text_in_terminal(window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.terminal.runActiveFile", |workbench, _, window, cx| {
            workbench.run_active_file_in_terminal(window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.terminal.copySelection", |workbench, _, _, cx| {
            if let Some(text) = workbench.terminal_view.active_instance_mut().and_then(|instance| instance.selection_text()) {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            Outcome::done()
        });
        // terminal.clipboard.contribution.ts `copyAndClearSelection` (Windows Ctrl+C with a selection): copy, then clear
        // the selection so the next Ctrl+C reaches the shell as SIGINT.
        self.commands.register("workbench.action.terminal.copyAndClearSelection", |workbench, _, _, cx| {
            let Some(instance) = workbench.terminal_view.active_instance_mut() else { return Outcome::done() };
            if let Some(text) = instance.selection_text() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            instance.term.clear_selection();
            workbench.sync_terminals_to_host();
            cx.notify();
            Outcome::done()
        });
        // terminal.clipboard.contribution.ts: both commands return the paste's promise, settled once the prompt is
        // answered.
        self.commands.register("workbench.action.terminal.paste", |workbench, _, window, cx| match workbench.terminal_view.active_instance_id() {
            Some(id) => workbench.paste_clipboard_into_terminal(id, window, cx),
            None => Outcome::done(),
        });
        // terminal.clipboard.contribution.ts `pasteSelection`: Linux pastes the selection clipboard (Shift+Insert).
        #[cfg(target_os = "linux")]
        self.commands.register("workbench.action.terminal.pasteSelection", |workbench, _, window, cx| {
            // An empty selection clipboard is the empty string, which `_paste` still pastes and focuses for.
            let Some(id) = workbench.terminal_view.active_instance_id() else { return Outcome::done() };
            let text = cx.read_from_primary().and_then(|item| item.text()).unwrap_or_default();
            workbench.paste_into_terminal(id, text, window, cx)
        });
        self.commands.register("workbench.action.terminal.selectAll", |workbench, _, _, cx| {
            if let Some(instance) = workbench.terminal_view.active_instance_mut() {
                instance.select_all();
            }
            workbench.sync_terminals_to_host();
            cx.notify();
            Outcome::done()
        });
        self.commands.register("workbench.action.terminal.clearSelection", |workbench, _, _, cx| {
            if let Some(instance) = workbench.terminal_view.active_instance_mut() {
                instance.term.clear_selection();
            }
            workbench.sync_terminals_to_host();
            cx.notify();
            Outcome::done()
        });
        self.commands.register("workbench.action.terminal.sendSequence", |workbench, args, _, cx| {
            let text = args.first().and_then(|args| args["text"].as_str()).map(str::to_owned);
            if let (Some(text), Some(instance)) = (text, workbench.terminal_view.active_instance_mut()) {
                instance.input(&text);
            }
            cx.notify();
            Outcome::done()
        });
        for (command, scroll) in [
            ("workbench.action.terminal.scrollUp", Scroll::Delta(1)),
            ("workbench.action.terminal.scrollDown", Scroll::Delta(-1)),
            ("workbench.action.terminal.scrollUpPage", Scroll::PageUp),
            ("workbench.action.terminal.scrollDownPage", Scroll::PageDown),
            ("workbench.action.terminal.scrollToTop", Scroll::Top),
            ("workbench.action.terminal.scrollToBottom", Scroll::Bottom),
        ] {
            self.commands.register(command, move |workbench, _, _, cx| {
                if let Some(instance) = workbench.terminal_view.active_instance_mut() {
                    instance.scroll(scroll);
                }
                cx.notify();
                Outcome::done()
            });
        }
        for (command, step) in [("workbench.action.terminal.focusNext", 1), ("workbench.action.terminal.focusPrevious", -1)] {
            self.commands.register(command, move |workbench, _, window, cx| {
                let view = &mut workbench.terminal_view;
                if view.groups.len() > 1 {
                    view.reset_ime();
                    view.active_group = (view.active_group as isize + step).rem_euclid(view.groups.len() as isize) as usize;
                }
                workbench.open_terminal_view(window, cx);
                Outcome::done()
            });
        }
        for (command, step) in [("workbench.action.terminal.focusNextPane", 1), ("workbench.action.terminal.focusPreviousPane", -1)] {
            self.commands.register(command, move |workbench, _, window, cx| {
                let view = &mut workbench.terminal_view;
                if view.groups.get(view.active_group).is_some_and(|group| group.instances.len() > 1) {
                    view.reset_ime();
                    let group = &mut view.groups[view.active_group];
                    group.active = (group.active as isize + step).rem_euclid(group.instances.len() as isize) as usize;
                }
                workbench.open_terminal_view(window, cx);
                Outcome::done()
            });
        }
        self.register_external_terminal_actions();
        self.register_terminal_contrib_actions();
        self.register_terminal_suggest_actions();
        self.register_terminal_quick_fix_actions();
        self.register_terminal_initial_hint_actions();
        self.register_terminal_history_actions();
        self.register_terminal_sticky_scroll_actions();
        self.register_terminal_environment_actions();
        self.register_terminal_decoration_actions();
        self.register_terminal_find_actions();
    }

    /// `isViewVisible(TERMINAL_VIEW_ID)`: the panel shows the Terminal view.
    pub(crate) fn terminal_view_visible(&self) -> bool {
        self.panel_view_visible(TERMINAL_VIEW_ID)
    }

    /// A new left press ends the old gesture even if its release never reached a terminal pane.
    pub(super) fn cancel_terminal_selection_on_press(&mut self, button: MouseButton) {
        if button == MouseButton::Left && matches!(self.terminal_view.selecting, SelectionDrag::Active(_)) {
            self.terminal_view.selecting = SelectionDrag::Canceled;
        }
    }

    /// A release delivered to the window also ends a gesture whose pane no longer handles events.
    pub(super) fn defer_unhandled_terminal_release(workbench: &gpui::Entity<Self>, cx: &mut gpui::App) {
        let view = &workbench.read(cx).terminal_view;
        let gesture = (view.selection_serial, view.selecting);
        if !matches!(gesture.1, SelectionDrag::Active(_)) { return; }
        let workbench = workbench.downgrade();
        cx.defer(move |cx| _ = workbench.update(cx, |workbench, _| {
            let view = &mut workbench.terminal_view;
            if (view.selection_serial, view.selecting) == gesture {
                view.selecting = SelectionDrag::Canceled;
            }
        }));
    }

    /// The panel and its current group determine visibility, not keyboard focus or window activation.
    pub(super) fn cancel_hidden_panel_selection(&mut self) -> bool {
        let view = &self.terminal_view;
        let SelectionDrag::Active(id) = view.selecting else { return false };
        if view.editor_instances.contains(&id) || view.detached.iter().any(|instance| instance.id == id) {
            return false;
        }
        let hidden = !view.groups.get(view.active_group).is_some_and(|group| group.instances.contains(&id)) || !self.terminal_view_visible();
        if hidden {
            self.terminal_view.selecting = SelectionDrag::Canceled;
        }
        hidden
    }

    /// terminal.contribution.ts registers the Terminal view container in the panel.
    pub(super) fn register_terminal_panel_view(&mut self) {
        self.register_panel_view(PanelView {
            id: TERMINAL_VIEW_ID,
            view_id: "terminal",
            title: "Terminal",
            location: super::layout::Part::Panel,
            open: Workbench::open_terminal_view,
            render: |workbench, window, cx| {
                // terminalView.ts `_initializeTerminal`: the view made visible without terminals creates one.
                if workbench.terminal_view.groups.is_empty() {
                    workbench.create_terminal(None, false, window, cx);
                }
                workbench.terminal_view.drawn_in = Some(window.current_view());
                workbench.terminal_body(window, cx).into_any_element()
            },
            actions: |workbench, window, cx| workbench.terminal_title_actions(window, cx).into_any_element(),
            visible: |_| true,
            badge: |_| None,
        });
    }

    /// `terminalGroupService.showPanel(true)`: shows the view, creating a terminal when there is none.
    pub(super) fn open_terminal_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal_view.groups.is_empty() {
            self.create_terminal(None, false, window, cx);
            return;
        }
        self.show_terminal_tab(window, cx);
    }

    pub(super) fn show_terminal_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_panel_view(TERMINAL_VIEW_ID, cx);
        self.terminal_view.clear_active_editor();
        self.terminal_view.last_active_editor = None;
        window.focus(&self.terminal_view.focus, cx);
        self.sync_terminals_to_host();
    }

    /// `viewsService.closeView(TERMINAL_VIEW_ID)`: the terminals keep running.
    pub(super) fn close_terminal_view(&mut self, cx: &mut Context<Self>) {
        if self.terminal_view.active_editor.is_none() {
            self.terminal_view.reset_ime();
        }
        self.close_panel_view(TERMINAL_VIEW_ID, cx);
    }

    /// `createTerminal`: a new group, or a pane after the active one with `split`; the split's cwd is its parent's
    /// (`terminal.integrated.splitCwd` inherited).
    pub(super) fn create_terminal(&mut self, profile: Option<Profile>, split: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.create_terminal_with_cwd(profile, split, None, window, cx);
    }

    /// `createTerminal({ config: { cwd } })` of externalTerminal.contribution.ts `openInIntegratedTerminal`.
    pub(super) fn create_terminal_in(&mut self, cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.create_terminal_with_cwd(None, false, Some(cwd), window, cx);
    }

    /// terminalActions.ts `createNewTerminal`: a workspace of several folders picks the cwd with `pickTerminalCwd`,
    /// and a canceled pick creates no terminal.
    fn create_new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace().filter(|workspace| workspace.folders.len() > 1).cloned() else {
            return self.create_terminal_at_default_location(None, window, cx);
        };
        let pairs = shrink_workspace_folder_cwd_pairs(workspace.folders.iter().filter_map(|folder| self.workspace_folder_cwd(folder)).collect());
        if let [pair] = pairs.as_slice() {
            return self.create_terminal_at_default_location(Some(pair.cwd.clone()), window, cx);
        }
        let mut entries = Vec::new();
        for (index, pair) in pairs.iter().enumerate() {
            let description = match (pair.is_overridden, pair.is_absolute) {
                (true, absolute) => crate::nls::localize_args("vs/workbench/contrib/terminal/browser/terminalActions#workbench.action.terminal.overriddenCwdDescription", "(Overridden) {0}", &[&crate::quick_input::path_label(&pair.cwd, Some(&workspace).filter(|_| !absolute))]),
                (false, _) => pair.cwd.parent().map(|parent| crate::quick_input::path_label(parent, Some(&workspace))).unwrap_or_default(),
            };
            let label = pair.folder.name.clone();
            let description = (description != label).then_some(description);
            entries.push(Entry::Item(Item { handle: index as i64, label, description, file_icon: Some(pair.cwd.clone()), root_folder_icon: true, ..Item::default() }));
        }
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalActions#workbench.action.terminal.newWorkspacePlaceholder"), "Select current working directory for new terminal").into_owned());
        input.match_on_description = true;
        input.set_items(entries);
        let picked = self.choose(input, window, cx);
        cx.spawn_in(window, async move |workbench, cx| {
            let Ok(Ok(Value::Number(index))) = picked.await else { return };
            let Some(pair) = index.as_u64().and_then(|index| pairs.into_iter().nth(index as usize)) else { return };
            let _ = workbench.update_in(cx, |workbench, window, cx| workbench.create_terminal_at_default_location(Some(pair.cwd), window, cx));
        })
        .detach();
    }

    /// `createTerminal({ location: defaultLocation, cwd })`: terminalConfigurationService.ts `defaultLocation`, an
    /// editor for `terminal.integrated.defaultLocation: "editor"`, else the panel.
    fn create_terminal_at_default_location(&mut self, cwd: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if self.setting("terminal.integrated.defaultLocation") != "editor" {
            return self.create_terminal_with_cwd(None, false, cwd, window, cx);
        }
        match self.contributed_default_profile() {
            // TerminalLocation.Editor
            Some(contributed) => self.create_contributed_terminal(contributed, json!(2), cwd, window, cx),
            None => self.create_terminal_editor_in(None, cwd, super::terminal_editor::EditorTarget::Active, window, cx),
        }
    }

    /// terminalActions.ts `resolveWorkspaceFolderCwd`: `terminal.integrated.cwd` of the folder's resource, its variables
    /// resolved against the folder; a local folder only, as the pty starts on this machine.
    fn workspace_folder_cwd(&self, folder: &WorkspaceFolder) -> Option<WorkspaceFolderCwdPair> {
        let root = folder.local_path()?.to_path_buf();
        let configured = self.settings.lock().unwrap().get_value(Some("terminal.integrated.cwd"), &Overrides { resource: Some(&root), override_identifier: None });
        let Some(configured) = configured.as_ref().and_then(Value::as_str).filter(|cwd| !cwd.is_empty()).map(str::to_owned) else {
            return Some(WorkspaceFolderCwdPair { folder: folder.clone(), cwd: root, is_absolute: false, is_overridden: false });
        };
        let resolved = match self.resolve_variables(&Value::String(configured.clone()), Some(root.clone())) {
            Ok(Value::String(resolved)) => resolved,
            _ => configured,
        };
        let is_absolute = Path::new(&resolved).is_absolute() || resolved.starts_with("${");
        let cwd = if is_absolute { PathBuf::from(resolved) } else { root.join(resolved) };
        Some(WorkspaceFolderCwdPair { folder: folder.clone(), cwd, is_absolute, is_overridden: true })
    }

    fn create_terminal_with_cwd(&mut self, profile: Option<Profile>, split: bool, cwd: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if profile.is_none()
            && let Some(contributed) = self.contributed_default_profile()
        {
            // TerminalLocation.Panel
            let location = if split && self.terminal_view.active_instance_id().is_some() { json!({ "splitActiveTerminal": true }) } else { json!(1) };
            return self.create_contributed_terminal(contributed, location, cwd, window, cx);
        }
        let profile = profile.unwrap_or_else(|| self.default_terminal_profile());
        let parent = self.terminal_view.active_instance_id().filter(|_| split);
        let parent_cwd = match parent {
            Some(id) if self.setting("terminal.integrated.splitCwd") == "inherited" => self.terminal_view.instance(id).and_then(|parent| parent.cwd.clone()),
            _ => None,
        };
        let cwd = cwd.or(parent_cwd.map(PathBuf::from)).unwrap_or_else(|| self.terminal_initial_cwd());
        let launch = self.shell_launch_config(&profile, cwd);
        self.add_terminal(launch, parent, window, cx);
        self.show_terminal_tab(window, cx);
    }

    /// terminalService.ts `createTerminal` and terminalInstance.ts's process start: the instance joins a new group,
    /// or `split_from`'s group after it, unless it is hidden from the user; the extension host hears of it.
    pub(super) fn add_terminal(&mut self, launch: ShellLaunchConfig, split_from: Option<u32>, window: &mut Window, cx: &mut Context<Self>) -> u32 {
        self.add_terminal_at(launch, TerminalLocation::Panel { split_from }, window, cx)
    }

    pub(super) fn add_terminal_at(&mut self, launch: ShellLaunchConfig, location: TerminalLocation, window: &mut Window, cx: &mut Context<Self>) -> u32 {
        let id = self.terminal_view.reserve_id();
        let view = &self.terminal_view;
        let size = view.active_instance_id().and_then(|id| view.instance(id)).map_or((80, 30), |instance| (instance.term.columns() as u16, instance.term.screen_lines() as u16));
        self.add_terminal_with_id(id, launch, size, location, window, cx);
        id
    }

    pub(super) fn add_terminal_with_id(&mut self, id: u32, mut launch: ShellLaunchConfig, (cols, rows): (u16, u16), location: TerminalLocation, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_terminal_launch(&mut launch);
        let hidden = launch.hide_from_user;
        let (mut instance, receiver) = TerminalInstance::new(id, launch, cols, rows, self.terminal_config());
        if let Some(message) = instance.spawn_error.clone() {
            let colors = TerminalColors::new(&self.theme);
            instance.write_message(&message, &colors);
        }
        Self::connect_terminal_to_host(&self.host, &mut instance);
        let view = &mut self.terminal_view;
        view.instances.push(instance);
        view.has_been_created = true;
        if let TerminalLocation::Panel { split_from } = location
            && !hidden
        {
            let group = split_from.and_then(|parent| view.groups.iter().position(|group| group.instances.contains(&parent)));
            match group {
                Some(index) => {
                    if view.active_editor.is_none() {
                        view.reset_ime();
                    }
                    let group = &mut view.groups[index];
                    let parent = group.instances.iter().position(|&instance| Some(instance) == split_from).expect("the group holds the parent");
                    group.instances.insert(parent + 1, id);
                    group.active = parent + 1;
                    view.active_group = index;
                }
                None => view.add_group(id),
            }
        }
        if let Some(receiver) = receiver {
            self.pump_terminal_events(id, receiver, window, cx);
        }
        self.terminal_opened(id, cx);
        self.start_title_poll(cx);
        self.start_cursor_blink(cx);
        cx.notify();
    }

    /// terminalInstance.ts `reuseTerminal` of a task terminal: `launch` runs in it, after `initial_text`.
    pub(super) fn reuse_terminal(&mut self, id: u32, mut launch: ShellLaunchConfig, initial_text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_view.cancel_smooth_scroll(id);
        self.clear_terminal_notifications(id, window, cx);
        self.prepare_terminal_launch(&mut launch);
        self.terminal_view.sync_output_timers.remove(&id);
        let colors = TerminalColors::new(&self.theme);
        let Some(instance) = self.terminal_view.instance_mut(id) else { return };
        instance.scroll(Scroll::Bottom);
        let receiver = instance.reuse(launch, initial_text, &colors);
        if let Some(message) = instance.spawn_error.clone() {
            instance.write_message(&message, &colors);
        }
        Self::connect_terminal_to_host(&self.host, instance);
        if let Some(pid) = instance.pid {
            self.host.send("ExtHostTerminalService", "$acceptTerminalProcessId", vec![json!(id), json!(pid)]);
        }
        if let Some(receiver) = receiver {
            self.pump_terminal_events(id, receiver, window, cx);
        }
        self.start_extension_terminal(id, cx);
        cx.notify();
    }

    /// `getDefaultProfile` over the detected and configured profiles.
    pub(super) fn default_terminal_profile(&self) -> Profile {
        let profiles = self.terminal_profiles();
        let default_name = self.setting(&profiles::setting("defaultProfile"));
        let env: HashMap<String, String> = std::env::vars().collect();
        profiles::default_profile(&profiles, default_name.as_str(), &profiles::system_shell(&env))
    }

    fn terminal_profiles(&self) -> Vec<Profile> {
        let configured = self.setting(&profiles::setting("profiles"));
        if cfg!(windows) {
            let wsl = if self.setting("terminal.integrated.useWslProfiles") == false { Vec::new() } else { profiles::wsl_distros() };
            return profiles::detect_windows(&configured, &std::env::vars().collect(), &wsl);
        }
        let shells = std::fs::read_to_string("/etc/shells").unwrap_or_default();
        profiles::detect(&configured, &shells, std::env::var("PATH").ok().as_deref())
    }

    /// terminalProfileService.ts `contributedProfiles`: `contributes.terminal.profiles` with a string icon or none
    /// (`hasValidTerminalIcon`), without the titles `terminal.integrated.profiles.osx` sets to null or a profile of
    /// the user's takes.
    pub(super) fn contributed_terminal_profiles(&self) -> Vec<ContributedProfile> {
        let configured = self.setting(&profiles::setting("profiles"));
        let available = self.terminal_profiles();
        let mut contributed = Vec::new();
        for extension in &self.extensions {
            for profile in extension.description["contributes"]["terminal"]["profiles"].as_array().into_iter().flatten() {
                let (Some(id), Some(title)) = (profile["id"].as_str(), profile["title"].as_str()) else { continue };
                if !(profile["icon"].is_null() || profile["icon"].is_string()) || configured.get(title) == Some(&Value::Null) || available.iter().any(|profile| profile.name == title) {
                    continue;
                }
                contributed.push(ContributedProfile {
                    extension_id: extension.id.clone(),
                    id: id.to_owned(),
                    title: title.to_owned(),
                    icon: profile["icon"].as_str().map(str::to_owned),
                    color: profile["color"].as_str().map(str::to_owned),
                });
            }
        }
        contributed
    }

    /// `getContributedDefaultProfile`: the contributed profile `terminal.integrated.defaultProfile.osx` names.
    fn contributed_default_profile(&self) -> Option<ContributedProfile> {
        let default_name = self.setting(&profiles::setting("defaultProfile"));
        self.contributed_terminal_profiles().into_iter().find(|profile| default_name == profile.title.as_str())
    }

    /// terminalService.ts `createContributedTerminalProfile`: the extension activates on `onTerminalProfile:<id>`,
    /// then its provider creates the terminal through `$createContributedProfileTerminal`; the last panel terminal
    /// becomes active after.
    pub(super) fn create_contributed_terminal(&mut self, profile: ContributedProfile, location: Value, cwd: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let activation = self.host.activate_by_event(&format!("onTerminalProfile:{}", profile.id));
        // TerminalLocation.Editor, or `{ viewColumn }`
        let in_editor = location == 2 || !location["viewColumn"].is_null();
        // An undefined option is no key over the RPC.
        let mut options = json!({ "location": location });
        for (key, value) in [("icon", profile.icon.clone()), ("color", profile.color.clone()), ("cwd", cwd.map(|cwd| cwd.to_string_lossy().into_owned()))] {
            if let Some(value) = value {
                options[key] = json!(value);
            }
        }
        cx.spawn_in(window, async move |workbench, cx| {
            let _ = activation.await;
            let Ok(Some(answer)) = workbench.update(cx, |workbench, _| {
                let registered = workbench.terminal_view.host.profile_providers.iter().any(|(extension, id)| extension.eq_ignore_ascii_case(&profile.extension_id) && *id == profile.id);
                if !registered {
                    workbench.notify_error(format!("No terminal profile provider registered for id \"{}\"", profile.id));
                    return None;
                }
                Some(workbench.host.call("ExtHostTerminalService", "$createContributedProfileTerminal", vec![json!(profile.id), options]))
            }) else {
                return;
            };
            let answer = answer.await;
            let _ = workbench.update(cx, |workbench, cx| {
                if let Ok(Err(error)) = answer {
                    workbench.notify_error(error["message"].as_str().unwrap_or_default());
                    return;
                }
                if let Some(&last) = workbench.terminal_view.group_instances().concat().last() {
                    // The panel and the editors share a focus handle: `set_active` would send the keys of the terminal
                    // editor to the panel.
                    if in_editor {
                        workbench.terminal_view.select_panel_instance(last);
                    } else {
                        workbench.terminal_view.set_active(last);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// `getCwd`: `terminal.integrated.cwd` with its variables resolved, against the workspace folder, else the
    /// folder, else the home directory; one that fails to resolve is dropped (`_resolveCwd`).
    pub(super) fn terminal_initial_cwd(&self) -> PathBuf {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
        let root = self.workspace().and_then(|workspace| workspace.folders.iter().find_map(|folder| folder.local_path())).map(std::path::Path::to_path_buf);
        let configured = self.setting("terminal.integrated.cwd").as_str().filter(|cwd| !cwd.is_empty()).map(str::to_owned);
        let resolved = configured.and_then(|cwd| match self.resolve_variables(&Value::String(cwd), root.clone()) {
            Ok(Value::String(cwd)) if !cwd.is_empty() => Some(PathBuf::from(cwd)),
            Ok(_) => None,
            Err(error) => {
                eprintln!("Could not resolve terminal cwd {error}");
                None
            }
        });
        match (resolved, root) {
            (Some(cwd), _) if cwd.is_absolute() => cwd,
            (Some(cwd), Some(root)) => root.join(cwd),
            (_, Some(root)) => root,
            (_, None) => home,
        }
    }

    pub(super) fn shell_launch_config(&self, profile: &Profile, cwd: PathBuf) -> ShellLaunchConfig {
        ShellLaunchConfig {
            name: profile.override_name.then(|| profile.name.clone()),
            executable: profile.path.clone(),
            args: profile.args.clone(),
            cwd,
            env: self.terminal_environment(&profile.env),
            icon: profile.icon.clone(),
            color: profile.color.clone(),
            ..ShellLaunchConfig::default()
        }
    }

    /// `createTerminalEnvironment` with `terminal.integrated.env.osx`, then the launch's own variables.
    pub(super) fn terminal_environment(&self, launch_env: &HashMap<String, Option<String>>) -> HashMap<String, String> {
        let configured_env: HashMap<String, Option<String>> = match self.setting(&profiles::setting("env")) {
            Value::Object(map) => map.into_iter().map(|(key, value)| (key, value.as_str().map(str::to_owned))).collect(),
            _ => HashMap::new(),
        };
        let detect_locale = self.setting("terminal.integrated.detectLocale");
        create_environment(std::env::vars(), &[configured_env, launch_env.clone()], &crate::VERSION, "en", detect_locale.as_str().unwrap_or("auto"))
    }

    /// The PTY's output reaches the instance in the order it was read; the exit follows the last read.
    fn pump_terminal_events(&mut self, id: u32, mut receiver: PtyReceiver, window: &mut Window, cx: &mut Context<Self>) {
        // The pty-read thread would wake this task off the test scheduler's thread, which aborts `cargo test`.
        if cfg!(test) {
            return;
        }
        cx.spawn_in(window, async move |workbench, cx| {
            let mut next = receiver.events.next().await;
            while let Some(first) = next {
                let mut pending = None;
                let events = pty_turn::ready(first, || receiver.events.try_recv().ok(), &mut pending);
                let handled = workbench.update_in(cx, |workbench, window, cx| workbench.terminal_events(id, events, &receiver.flow, window, cx));
                if !matches!(handled, Ok(true)) {
                    break;
                }
                // Include output that arrived while finishing the update. Never delay a lone echo
                // or poll an idle terminal; only a ready backlog needs a scheduler handoff.
                next = match pending.or_else(|| receiver.events.try_recv().ok()) {
                    Some(event) => {
                        pty_turn::yield_once().await;
                        Some(event)
                    }
                    None => receiver.events.next().await,
                };
            }
        })
        .detach();
    }

    /// Stop the pump on exit or when this id no longer belongs to the same launch.
    fn terminal_events(&mut self, id: u32, events: impl Iterator<Item = PtyEvent>, flow_control: &FlowControl, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.terminal_view.instance(id).is_some_and(|instance| instance.owns_pty(flow_control)) {
            return false;
        }
        let colors = TerminalColors::new(&self.theme);
        let auto_replies = self.setting("terminal.integrated.autoReplies");
        let mut redraw_all = false;
        let mut render_hold_released = false;
        for event in events {
            match event {
                PtyEvent::Data(bytes) => {
                    let applied = self.apply_terminal_data(id, &bytes, &colors, &auto_replies, window, cx);
                    flow_control.ack(bytes.len());
                    redraw_all |= applied.redraw_all;
                    render_hold_released |= applied.render_hold_released;
                    if applied.input_changed {
                        self.sync_terminal_suggest(id, window, cx);
                    }
                }
                PtyEvent::Exit(code) => {
                    if let Some(instance) = self.terminal_view.instance_mut(id) {
                        instance.exited(code);
                    }
                    self.terminal_process_exited(id, code, window, cx);
                    return false;
                }
            }
        }
        self.redraw_terminal_output(id, redraw_all, render_hold_released, cx);
        self.terminal_view.instance(id).is_some()
    }

    /// Output of the process, a PTY's or an extension pty's: the screen, the clipboard and what the host listens to.
    /// Returns whether the prompt input changed.
    pub(super) fn terminal_data(&mut self, id: u32, bytes: &[u8], window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.terminal_view.instance(id).is_none() {
            return false;
        }
        let colors = TerminalColors::new(&self.theme);
        let auto_replies = self.setting("terminal.integrated.autoReplies");
        let applied = self.apply_terminal_data(id, bytes, &colors, &auto_replies, window, cx);
        self.redraw_terminal_output(id, applied.redraw_all, applied.render_hold_released, cx);
        applied.input_changed
    }

    fn apply_terminal_data(&mut self, id: u32, bytes: &[u8], colors: &TerminalColors, auto_replies: &Value, window: &mut Window, cx: &mut Context<Self>) -> AppliedTerminalData {
        let Some(instance) = self.terminal_view.instance_mut(id) else { return AppliedTerminalData::default() };
        let processed = instance.process(bytes, colors);
        let input_changed = processed.input_changed;
        let render_hold_released = processed.render_hold_released;
        instance.answer_auto_replies(auto_replies, &processed.text);
        // xtermTerminal.ts loads ClipboardAddon: OSC 52 writes go to the clipboard and `?` reads it back.
        if let Some(text) = instance.clipboard_requests.drain(..).last() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        if !instance.clipboard_loads.is_empty() {
            let text = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
            instance.answer_clipboard_loads(&text);
        }
        instance.bell = false;
        self.task_output(id, &processed.text, cx);
        self.record_terminal_history(id, &processed.shell_events);
        let finished = processed.shell_events.iter().any(|event| matches!(event, crate::terminal::shell_integration::ShellEvent::CommandFinished(_)));
        // A running command's output (`ExecutionData`) goes to the host alone; a command's start or end decorates.
        let command_changed = processed.shell_events.iter().any(|event| !matches!(event, crate::terminal::shell_integration::ShellEvent::ExecutionData(_)));
        self.terminal_output_to_host(id, processed);
        if finished {
            self.terminal_command_finished_quick_fixes(id, cx);
        }
        let notifications = self.terminal_view.instance(id).is_some_and(|instance| !instance.osc99_sequences.is_empty());
        self.terminal_osc99(id, window, cx);
        AppliedTerminalData { input_changed, redraw_all: notifications || command_changed, render_hold_released }
    }

    fn redraw_terminal_output(&mut self, id: u32, redraw_all: bool, render_hold_released: bool, cx: &mut Context<Self>) {
        let held = self.terminal_view.instance(id).is_some_and(|instance| instance.term.is_render_held());
        if held {
            // Reset the safety timeout when a previous frame finished and a new hold started in the same
            // batch; keep the original deadline while mid-frame chunks arrive for an existing hold.
            if render_hold_released || !self.terminal_view.sync_output_timers.contains_key(&id) {
                self.arm_synchronized_output_timeout(id, cx);
            }
            if !render_hold_released {
                if redraw_all || self.runs_task(id) {
                    cx.notify();
                }
                return;
            }
        } else {
            self.terminal_view.sync_output_timers.remove(&id);
        }
        // xterm.js draws its own canvas: plain output changes the terminal alone. A task's output feeds its problem
        // matchers (Problems, the status bar), a command's start or end its decorations and the host, a
        // notification sequence a toast.
        match redraw_all || self.runs_task(id) {
            true => cx.notify(),
            false => self.notify_terminal_parts(id, cx),
        }
    }

    fn arm_synchronized_output_timeout(&mut self, id: u32, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(SYNCHRONIZED_OUTPUT_TIMEOUT).await;
            let _ = workbench.update(cx, |workbench, cx| {
                workbench.terminal_view.sync_output_timers.remove(&id);
                if workbench.terminal_view.instance_mut(id).is_some_and(|instance| instance.term.release_render_hold()) {
                    workbench.notify_terminal_parts(id, cx);
                }
            });
        });
        self.terminal_view.sync_output_timers.insert(id, task);
    }

    /// terminalInstance.ts `_onProcessExit`: a non-zero exit shows its message, then the instance goes.
    pub(super) fn terminal_process_exited(&mut self, id: u32, code: Option<i32>, window: &mut Window, cx: &mut Context<Self>) {
        let task_wait = self.task_process_exited(id, code, window, cx);
        if let Some(wait @ (WaitOnExit::Message { .. } | WaitOnExit::Wait)) = task_wait {
            let colors = TerminalColors::new(&self.theme);
            self.terminal_view.sync_output_timers.remove(&id);
            let Some(instance) = self.terminal_view.instance_mut(id) else { return };
            instance.term.release_render_hold();
            // node-pty reports exit code 0 for a process a signal ended.
            if let Some(message) = instance.exit_message(code.unwrap_or(0)) {
                instance.process(format!("\r\n{}", crate::terminal::format_message_for_terminal(&message)).as_bytes(), &colors);
            }
            // `taskShellIntegrationWaitOnExitSequence`: D with the exit code ends the command before the message.
            if let WaitOnExit::Message { key, english } = wait {
                let message = crate::nls::localize_key(Some(key), english);
                let message = format!("\x1b]633;D;{}\x07{message}", code.unwrap_or(0));
                instance.process(crate::terminal::format_message_for_terminal(&message).as_bytes(), &colors);
            }
            instance.waiting_on_exit = true;
            return cx.notify();
        }
        let Some(instance) = self.terminal_view.instance(id) else { return };
        // node-pty reports exit code 0 for a process a signal ended.
        let message = instance.exit_message(code.unwrap_or(0));
        let alert = instance.shows_exit_alert(self.setting("terminal.integrated.showExitAlert") == true);
        if let Some(message) = message {
            if alert {
                self.notify_error(message);
            } else {
                eprintln!("[terminal] {message}");
            }
        }
        self.dispose_terminal(id, EXIT_REASON_PROCESS, window, cx);
    }

    /// `killInstance`: the process gets SIGHUP and the instance goes without an exit message.
    pub(super) fn kill_terminal(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(instance) = self.terminal_view.instance_mut(id) {
            instance.kill();
        }
        self.dispose_terminal(id, EXIT_REASON_USER, window, cx);
    }

    /// terminalGroup.ts `_onInstanceDisposed`: the next pane of the group becomes active; an empty group goes, and
    /// with it the view when it was the last one and `terminal.integrated.hideOnLastClosed` is on.
    pub(super) fn dispose_terminal(&mut self, id: u32, exit_reason: u8, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_terminal_notifications(id, window, cx);
        let view = &mut self.terminal_view;
        let had_focus = view.focus.is_focused(window);
        let Some(index) = view.instances.iter().position(|instance| instance.id == id) else { return };
        view.cancel_smooth_scroll(id);
        let instance = view.instances.remove(index);
        view.pane_bounds.remove(&id);
        view.sync_output_timers.remove(&id);
        let in_editor = view.editor_instances.contains(&id);
        view.editor_instances.retain(|instance| *instance != id);
        view.active_editor = view.active_editor.filter(|active| *active != id);
        view.remove_from_groups(id);
        if in_editor {
            self.close_terminal_editor(id, cx);
        }
        self.terminal_closed(instance, exit_reason);
        // terminalTaskSystem.ts `onDisposed`: a task whose terminal goes ends with it.
        self.task_process_exited(id, None, window, cx);
        self.forget_task_terminal(id);
        if in_editor {
            if had_focus && self.editors.active().is_some() {
                window.focus(&self.editor_focus, cx);
            }
        } else if self.terminal_view.groups.is_empty() {
            self.hide_terminal_view_on_last_closed(cx);
        } else if had_focus {
            window.focus(&self.terminal_view.focus, cx);
        }
        cx.notify();
    }

    /// terminalService.ts: the group service's active instance gone, `hideOnLastClosed` hides the panel.
    pub(super) fn hide_terminal_view_on_last_closed(&mut self, cx: &mut Context<Self>) {
        if self.setting("terminal.integrated.hideOnLastClosed") == true {
            self.close_terminal_view(cx);
        }
    }

    /// xterm.js `CursorBlinkStateManager`: the cursor toggles every 600 ms while the focused terminal blinks.
    fn start_cursor_blink(&mut self, cx: &mut Context<Self>) {
        if self.terminal_view.cursor_blink_running {
            return;
        }
        self.terminal_view.cursor_blink_running = true;
        cx.spawn(async move |workbench, cx| {
            loop {
                cx.background_executor().timer(CURSOR_BLINK_INTERVAL).await;
                let running = workbench.update(cx, |workbench, cx| {
                    let view = &mut workbench.terminal_view;
                    // Painting the focused cursor sets it again: one that lost the focus or its view draws no more frames.
                    let blinking = std::mem::take(&mut view.cursor_blinking);
                    view.cursor_blink_off = blinking && !view.cursor_blink_off;
                    view.cursor_blink_running = !view.instances.is_empty();
                    let running = view.cursor_blink_running;
                    // The focused terminal's cursor: the view that draws it.
                    if blinking {
                        match view.active_instance_id() {
                            Some(id) => workbench.notify_terminal_parts(id, cx),
                            None => cx.notify(),
                        }
                    }
                    running
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn start_title_poll(&mut self, cx: &mut Context<Self>) {
        if self.terminal_view.title_polling {
            return;
        }
        self.terminal_view.title_polling = true;
        cx.spawn(async move |workbench, cx| {
            loop {
                cx.background_executor().timer(TITLE_POLL_INTERVAL).await;
                let running = workbench.update(cx, |workbench, cx| {
                    let view = &mut workbench.terminal_view;
                    let mut changed = false;
                    for instance in &mut view.instances {
                        changed |= instance.refresh_process();
                    }
                    view.title_polling = !view.instances.is_empty();
                    let polling = view.title_polling;
                    if changed {
                        workbench.sync_terminals_to_host();
                        cx.notify();
                    }
                    polling
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// `TerminalProfileQuickpick.showAndGetResult`: configured profiles, then the contributed ones, then the detected
    /// ones, each list with the profile `terminal.integrated.defaultProfile.osx` names first (`getDefaultProfileName`),
    /// then by name.
    fn show_terminal_profiles(&mut self, set_default: bool, in_editor: bool, window: &mut Window, cx: &mut Context<Self>) {
        let default_name = self.setting(&profiles::setting("defaultProfile")).as_str().unwrap_or_default().to_owned();
        let (detected, configured): (Vec<Profile>, Vec<Profile>) = self.terminal_profiles().into_iter().partition(|profile| profile.auto_detected);
        let sort = |mut picks: Vec<ProfilePick>| {
            picks.sort_by(|a, b| (b.name() == default_name).cmp(&(a.name() == default_name)).then_with(|| a.name().to_lowercase().cmp(&b.name().to_lowercase())));
            picks
        };
        let shell = |profiles: Vec<Profile>| sort(profiles.into_iter().map(ProfilePick::Shell).collect());
        let contributed = sort(self.contributed_terminal_profiles().into_iter().map(ProfilePick::Contributed).collect());
        let mut entries = Vec::new();
        let mut picks = Vec::new();
        for (separator, section, show_empty) in [
            (crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalProfileQuickpick#terminalProfiles"), "profiles"), shell(configured), false),
            (crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalProfileQuickpick#ICreateContributedTerminalProfileOptions"), "contributed"), contributed, true),
            (crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalProfileQuickpick#terminalProfiles.detected"), "detected"), shell(detected), false),
        ] {
            if section.is_empty() && !show_empty {
                continue;
            }
            entries.push(Entry::Separator(Some(separator.into())));
            for pick in section {
                let handle = picks.len() as i64;
                entries.push(Entry::Item(match &pick {
                    ProfilePick::Shell(profile) => Item {
                        handle,
                        label: format!("$({}) {}", profile.icon.as_deref().unwrap_or("terminal"), profile.name),
                        description: Some(profile_description(profile)),
                        buttons: vec![Button { handle: 0, codicon: Some("gear".into()), tooltip: Some(crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalProfileQuickpick#createQuickLaunchProfile"), "Configure Terminal Profile").into_owned()), ..Button::default() }],
                        ..Item::default()
                    },
                    // `ThemeIcon.fromString` for `$(id)`, else `fromId`; an id with no icon falls back to `terminal`.
                    ProfilePick::Contributed(profile) => {
                        let icon = profile.icon.as_deref().map(|icon| icon.strip_prefix("$(").and_then(|icon| icon.strip_suffix(')')).unwrap_or(icon));
                        let icon = icon.filter(|icon| crate::codicons::svg_path(&self.app_root, icon).exists()).unwrap_or("terminal");
                        Item { handle, label: format!("$({icon}) {}", profile.title), ..Item::default() }
                    }
                }));
                picks.push(pick);
            }
        }
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(if set_default { crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalProfileQuickpick#terminal.integrated.chooseDefaultProfile"), "Select your default terminal profile") } else { crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalProfileQuickpick#terminal.integrated.selectProfileToCreate"), "Select the terminal profile to create") }.into());
        input.set_items(entries);
        let id = self.quick_inputs.add(input, Owner::Terminal(TerminalInput::Profiles { profiles: picks, set_default, in_editor }));
        self.show_quick_input(id, window, cx);
        self.flush_quick_input_events(window, cx);
    }

    fn show_terminal_rename(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(instance) = self.terminal_view.instance(id) else { return };
        let mut input = QuickInput::new(0, Kind::InputBox);
        input.prompt = Some(crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalActions#workbench.action.terminal.rename.prompt"), "Enter terminal name").into_owned());
        input.set_value(instance.title());
        let id = self.quick_inputs.add(input, Owner::Terminal(TerminalInput::Rename(id)));
        self.show_quick_input(id, window, cx);
        self.flush_quick_input_events(window, cx);
    }

    /// terminalInstance.ts `changeColor`: a quick pick of the standard colors, each a colored `circle-filled`.
    fn show_terminal_color_picker(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let colors = crate::terminal::colors::standard_colors();
        let mut entries = Vec::new();
        for (handle, key) in colors.iter().enumerate() {
            let label = format!("$(circle-filled) {}", key.replace("terminal.ansi", ""));
            entries.push(Entry::Item(Item { handle: handle as i64, label, description: Some((*key).into()), icon_color: Some((*key).into()), ..Item::default() }));
        }
        entries.push(Entry::Separator(None));
        entries.push(Entry::Item(Item { handle: colors.len() as i64, label: "Reset to default".into(), ..Item::default() }));
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.match_on_description = true;
        input.placeholder = Some(crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalInstance#changeColor"), "Select a color for the terminal").into_owned());
        input.set_items(entries);
        let quick_input = self.quick_inputs.add(input, Owner::Terminal(TerminalInput::Color { instance: id, colors }));
        self.show_quick_input(quick_input, window, cx);
        self.flush_quick_input_events(window, cx);
    }

    /// terminalInstance.ts `changeIcon`: iconPicker.ts `IconPicker.pickIcons` in a quick widget titled "Change icon".
    fn show_terminal_icon_picker(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let mut input = QuickInput::new(0, Kind::Widget);
        input.title = Some(crate::nls::localize_key(Some("vs/workbench/services/userDataProfile/browser/iconPicker#changeIcon"), "Change icon").into_owned());
        let quick_input = self.quick_inputs.add(input, Owner::Terminal(TerminalInput::Icon));
        self.show_quick_input(quick_input, window, cx);
        self.show_icon_select_box(super::icon_select_box::IconTarget::Terminal(id), window, cx);
        self.flush_quick_input_events(window, cx);
    }

    /// `changeIcon`'s result: the picked icon, or `None` from Reset to default for the launch config's.
    pub(super) fn set_terminal_icon(&mut self, id: u32, icon: Option<String>, cx: &mut Context<Self>) {
        if let Some(instance) = self.terminal_view.instance_mut(id) {
            instance.user_icon = icon;
        }
        cx.notify();
    }

    pub fn terminal_input_event(&mut self, id: i64, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Owner::Terminal(owner)) = self.quick_inputs.owner(id) else { return };
        let owner = owner.clone();
        match (event, owner) {
            (Event::Accept(_), TerminalInput::Profiles { profiles, set_default, in_editor }) => {
                let selected = self.quick_inputs.get(id).and_then(|input| input.selected_handles().first().copied());
                let picked = selected.map(|handle| profiles[handle as usize].clone());
                self.hide_quick_input_by_id(id, window, cx);
                match (picked, set_default) {
                    (Some(pick), true) => self.update_setting(&profiles::setting("defaultProfile"), json!(pick.name())),
                    (Some(ProfilePick::Shell(profile)), false) if in_editor => self.create_terminal_editor(Some(profile), super::terminal_editor::EditorTarget::Active, window, cx),
                    (Some(ProfilePick::Shell(profile)), false) => self.create_terminal(Some(profile), false, window, cx),
                    // TerminalLocation.Editor or .Panel
                    (Some(ProfilePick::Contributed(profile)), false) => self.create_contributed_terminal(profile, json!(if in_editor { 2 } else { 1 }), None, window, cx),
                    (None, _) => {}
                }
            }
            (Event::TriggerItemButton(handle, _, _), TerminalInput::Profiles { profiles, .. }) => {
                let ProfilePick::Shell(profile) = profiles[handle as usize].clone() else { return };
                self.hide_quick_input_by_id(id, window, cx);
                self.show_terminal_profile_name(profile, window, cx);
            }
            (Event::Accept(_), TerminalInput::Rename(instance)) => {
                let value = self.quick_inputs.get(id).map(|input| input.input_box.value.clone()).unwrap_or_default();
                self.hide_quick_input_by_id(id, window, cx);
                // `if (title) instance.rename(title)`: an empty name keeps the title.
                if !value.is_empty() {
                    self.rename_terminal(instance, value);
                    cx.notify();
                }
            }
            (Event::ChangeValue(value), TerminalInput::ProfileName { existing, .. }) => {
                let message = existing.contains(&value).then(|| crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalProfileQuickpick#terminalProfileAlreadyExists"), "A terminal profile already exists with that name").into_owned());
                let Some(input) = self.quick_inputs.get_mut(id) else { return };
                input.severity = if message.is_some() { Severity::Error } else { Severity::Ignore };
                input.validation_message = message;
                cx.notify();
            }
            (Event::Accept(_), TerminalInput::ProfileName { profile, existing }) => {
                let Some(name) = self.quick_inputs.get(id).map(|input| input.input_box.value.clone()) else { return };
                if name.is_empty() || existing.contains(&name) {
                    return;
                }
                // `_createNewProfileConfig`: the path, and args and env when the profile has them.
                let mut config = json!({ "path": profile.path });
                if !profile.args.is_empty() {
                    config["args"] = json!(profile.args);
                }
                if !profile.env.is_empty() {
                    config["env"] = json!(profile.env);
                }
                self.hide_quick_input_by_id(id, window, cx);
                let key = &profiles::setting("profiles");
                let mut settings = self.settings.lock().unwrap();
                let mut profiles = settings.configuration.inspect(key, &Overrides::default()).user_local.value.filter(Value::is_object).unwrap_or_else(|| json!({}));
                profiles[name.as_str()] = config;
                match settings.update_value(key, Some(&profiles), Target::User, None, &[]) {
                    Ok(change) if !change.is_empty() => self.host.send_configuration_change(&settings, &change),
                    Ok(_) => {}
                    Err(error) => eprintln!("writing {key}: {error}"),
                }
            }
            (event, TerminalInput::RunRecent { kind, picks, fuzzy, instance }) => self.run_recent_input_event(id, event, kind, picks, fuzzy, instance, window, cx),
            (Event::Accept(_), TerminalInput::Color { instance, colors }) => {
                let selected = self.quick_inputs.get(id).and_then(|input| input.selected_handles().first().copied());
                self.hide_quick_input_by_id(id, window, cx);
                let Some(handle) = selected else { return };
                // Reset to default has no `id`, so the color is unset.
                let color = colors.get(handle as usize).map(|key| (*key).to_owned());
                if let Some(instance) = self.terminal_view.instance_mut(instance) {
                    instance.launch.color = color;
                }
                cx.notify();
            }
            (Event::Hide, TerminalInput::Icon) => {
                self.quick_inputs.remove(id);
                self.hide_icon_select_box(window, cx);
            }
            (Event::Hide, _) => self.quick_inputs.remove(id),
            (Event::Accept(_), TerminalInput::DecorationVisibility) => self.hide_quick_input_by_id(id, window, cx),
            (event, TerminalInput::DecorationVisibility) => self.decoration_visibility_event(event),
            (event, input @ (TerminalInput::SendSequence | TerminalInput::WriteData | TerminalInput::Signal | TerminalInput::ManualSignal)) => self.terminal_contrib_input_event(id, event, input, window, cx),
            _ => {}
        }
    }

    /// `onDidTriggerItemButton` of the profile picker: name a copy of the profile in the user's profiles.
    fn show_terminal_profile_name(&mut self, profile: Profile, window: &mut Window, cx: &mut Context<Self>) {
        let configured = self.setting(&profiles::setting("profiles"));
        let existing: Vec<String> = configured.as_object().map(|profiles| profiles.keys().cloned().collect()).unwrap_or_default();
        let mut input = QuickInput::new(0, Kind::InputBox);
        input.prompt = Some(crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalProfileQuickpick#enterTerminalProfileName"), "Enter terminal profile name").into_owned());
        input.set_value(profile.name.clone());
        let id = self.quick_inputs.add(input, Owner::Terminal(TerminalInput::ProfileName { profile, existing }));
        self.show_quick_input(id, window, cx);
        self.flush_quick_input_events(window, cx);
    }

    /// terminalContextKey.ts keys.
    pub(super) fn terminal_context(&self, window: &Window, context: &mut crate::contextkey::KeyContext) {
        let view = &self.terminal_view;
        let focused = view.focus.is_focused(window);
        let find_focused = view.find.focus.is_focused(window);
        context.insert("terminalFindVisible".into(), json!(view.find.visible));
        context.insert("terminalFindFocused".into(), json!(find_focused));
        context.insert("terminalFindInputFocused".into(), json!(find_focused));
        let selected = view.active_instance_id().and_then(|id| view.instance(id)).is_some_and(|instance| instance.term.has_nonempty_selection());
        context.insert("terminalFocus".into(), json!(focused));
        context.insert("terminalFocusInAny".into(), json!(focused || find_focused));
        context.insert("terminalHasBeenCreated".into(), json!(view.has_been_created));
        context.insert("terminalIsOpen".into(), json!(!view.instances.is_empty()));
        context.insert("terminalCount".into(), json!(view.instances.len()));
        context.insert("terminalGroupCount".into(), json!(view.groups.len()));
        context.insert("terminalProcessSupported".into(), json!(true));
        context.insert("terminalEditorFocus".into(), json!(focused && view.active_editor.is_some()));
        context.insert("terminalEditorActive".into(), json!(self.active_terminal_editor().is_some()));
        context.insert("terminalTextSelected".into(), json!(selected));
        context.insert("terminalTextSelectedInFocused".into(), json!(focused && selected));
        context.insert("terminalSplitPaneActive".into(), json!(focused && view.groups.get(view.active_group).is_some_and(|group| group.instances.len() > 1)));
        let active = view.active_instance_id().and_then(|id| view.instance(id));
        let alt_buffer = active.is_some_and(|instance| instance.term.mode().contains(TermMode::ALT_SCREEN));
        context.insert("terminalAltBufferActive".into(), json!(alt_buffer));
        // terminalInstance.ts `_setShellIntegrationContextKey`, reset on blur: the focused terminal's shell
        // integration status is `VSCode`.
        context.insert("terminalShellIntegrationEnabled".into(), json!(focused && active.is_some_and(|instance| instance.shell_integration.vscode)));
        // terminalInstance.ts `setShellType`: the detected shell, reset while unknown; the port's is the active terminal's.
        if let Some(shell_type) = active.and_then(|instance| instance.shell_type) {
            context.insert("terminalShellType".into(), json!(shell_type));
        }
        context.insert("terminal.active".into(), json!(true));
        self.terminal_suggest_context(context);
        if self.terminal_view_visible() {
            context.insert("view".into(), json!(TERMINAL_VIEW_ID));
        }
    }

    /// The focused terminal holds an input method's composition (`isKeyInComposition`).
    pub(super) fn terminal_composing(&self, window: &Window) -> bool {
        #[cfg(target_os = "macos")]
        {
            let view = &self.terminal_view;
            view.focus.is_focused(window) && view.active_instance_id().and_then(|id| view.instance(id)).is_some_and(|instance| {
                instance.preedit.is_some() && view.ime_in_window(instance.id, instance.ime_generation, window)
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = window;
            false
        }
    }

    /// terminalInstance.ts `attachCustomKeyEventHandler` and xterm.js `_keyDown`: a chord in progress and the
    /// commands to skip the shell go to the workbench, every other key the terminal turns into input. Returns
    /// whether the terminal took the key.
    pub(super) fn terminal_key(&mut self, keystroke: &Keystroke, resolution: &Resolution, window: &Window, cx: &mut Context<Self>) -> bool {
        // The quick fix widget takes the keys while it shows, as its list has the focus upstream.
        if !self.terminal_view.focus.is_focused(window) || self.action_widget_visible() {
            return false;
        }
        // `restartBlinkAnimation` on a key: the cursor shows.
        self.terminal_view.cursor_blink_off = false;
        if self.key_skips_terminal(keystroke, resolution) {
            return false;
        }
        // terminalInstance.ts: with Tab Focus Mode on, Tab and Shift+Tab move the focus as the browser's Tab order does.
        if keystroke.key == "tab" && self.tab_focus_mode() {
            return false;
        }
        let mac_option_is_meta = self.setting("terminal.integrated.macOptionIsMeta") == true;
        let Some(instance) = self.terminal_view.active_instance_mut() else { return false };
        // keyboardService.ts `useKitty`: the program asked for the kitty keyboard protocol.
        let kitty_flags = instance.term.kitty_keyboard_flags();
        let kitty_event = (kitty_flags != 0).then(|| kitty_keyboard::KeyEvent::new(keystroke, window.modifiers().shift, false)).filter(|event| !event.is_third_level_shift(mac_option_is_meta) && !event.is_menu_key());
        let result = match &kitty_event {
            Some(event) => event.evaluate(kitty_flags, mac_option_is_meta).map_or(KeyResult::None, KeyResult::Send),
            None => keys::evaluate(keystroke, instance.term.mode().contains(TermMode::APP_CURSOR), mac_option_is_meta),
        };
        // xterm.js types text from its textarea's input event, after the input method: on macOS an unbound key that
        // only types text goes on to it and comes back through `ime::TerminalIme`. A bound one is typed here, as
        // xterm's `_keyDown` cancels the event of a key the workbench leaves to the shell. A text key the kitty
        // protocol encodes is sent here too, unless an input method composes with it (keyCode 229 upstream).
        #[cfg(target_os = "macos")]
        if !instance.waiting_on_exit && matches!(resolution, Resolution::NoMatchingKb) && ime::leaves_to_ime(keystroke, mac_option_is_meta) {
            let encoded = matches!(&result, KeyResult::Send(data) if data.starts_with('\x1b'));
            if !encoded || !kitty_event.is_some_and(|event| event.is_numpad() || !crate::keyboard_layout::input_method_active()) {
                return false;
            }
        }
        let shown = instance.id;
        match result {
            // A task terminal whose process ended closes on any key (`waitOnExit`).
            KeyResult::Send(_) if instance.waiting_on_exit => {
                let id = instance.id;
                cx.defer_in(window, move |workbench, window, cx| workbench.dispose_terminal(id, EXIT_REASON_USER, window, cx));
            }
            KeyResult::Send(data) => {
                instance.input(&data);
                let id = instance.id;
                self.terminal_did_type(id, &data);
            }
            KeyResult::PageUp => instance.scroll(Scroll::PageUp),
            KeyResult::PageDown => instance.scroll(Scroll::PageDown),
            KeyResult::SelectAll => instance.select_all(),
            KeyResult::None => return false,
        }
        self.sync_terminals_to_host();
        self.notify_terminal_parts(shown, cx);
        true
    }

    /// xterm.js `_keyUp`: a program that asked for the kitty protocol's event types gets the key's release.
    pub(super) fn terminal_key_up(&mut self, keystroke: &Keystroke, window: &Window, cx: &mut Context<Self>) {
        if !self.terminal_view.focus.is_focused(window) || self.action_widget_visible() || self.chord_status().is_some() {
            return;
        }
        let Some(instance) = self.terminal_view.active_instance_mut().filter(|instance| !instance.waiting_on_exit) else { return };
        let flags = instance.term.kitty_keyboard_flags();
        if !kitty_keyboard::reports_releases(flags) {
            return;
        }
        let (resolution, _) = self.resolve_key(crate::keyboard_mapper::event_chord(keystroke), window, cx, &mut Vec::new());
        if self.key_skips_terminal(keystroke, &resolution) || keystroke.key == "tab" && self.tab_focus_mode() {
            return;
        }
        let mac_option_is_meta = self.setting("terminal.integrated.macOptionIsMeta") == true;
        let event = kitty_keyboard::KeyEvent::new(keystroke, window.modifiers().shift, true);
        if event.is_menu_key() {
            return;
        }
        let Some(data) = event.evaluate(flags, mac_option_is_meta) else { return };
        let Some(instance) = self.terminal_view.active_instance_mut() else { return };
        instance.input(&data);
        let id = instance.id;
        self.sync_terminals_to_host();
        self.notify_terminal_parts(id, cx);
    }

    /// terminalInstance.ts `attachCustomKeyEventHandler`: a chord's first key and the commands that skip the shell.
    fn key_skips_terminal(&self, keystroke: &Keystroke, resolution: &Resolution) -> bool {
        match resolution {
            Resolution::MoreChordsNeeded => self.setting("terminal.integrated.allowChords") == true && keystroke.key != "escape",
            Resolution::KbFound { command, .. } => self.setting("terminal.integrated.sendKeybindingsToShell") != true && (keystroke.modifiers.platform || self.skips_shell(command)),
            _ => false,
        }
    }

    fn terminal_did_type(&mut self, id: u32, data: &str) {
        self.terminal_view.initial_hint_dismissed.insert(id);
        self.terminal_view.suggest.user_data(data);
        self.terminal_view.command_guide = None;
    }

    /// `_skipTerminalCommands`: the defaults without the `-` entries of `terminal.integrated.commandsToSkipShell`,
    /// plus its other entries.
    fn skips_shell(&self, command: &str) -> bool {
        let configured = self.setting("terminal.integrated.commandsToSkipShell");
        let configured: Vec<&str> = configured.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        if configured.contains(&command) {
            return true;
        }
        DEFAULT_COMMANDS_TO_SKIP_SHELL.contains(&command) && !configured.iter().any(|entry| entry.strip_prefix('-') == Some(command))
    }

    /// The view's title actions in the panel title (terminalMenus.ts `MenuId.ViewTitle`): the active terminal while
    /// the tabs list is hidden or narrow, New with the profile dropdown, Split and Kill while it is hidden or narrow.
    pub(super) fn terminal_title_actions(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        // terminalMenus.ts: the active terminal entry and the inline Split and Kill actions follow
        // `tabs.showActiveTerminal` and `tabs.showActions` (`shouldShowViewInlineActions`) over the group count and
        // the tabs list's width.
        let tabs_enabled = self.setting("terminal.integrated.tabs.enabled") == true;
        let single_group = self.terminal_view.groups.len() == 1;
        // `isTerminalTabsNarrow`.
        let tabs_narrow = !single_group && self.terminal_tabs_shown() && self.terminal_tabs_width(window.current_view()).shown <= tabs_sash::MIDPOINT_VIEW_WIDTH;
        let shown_for = |key: &str| match self.setting(key).as_str() {
            Some("always") => true,
            Some("singleTerminal" | "singleGroup") => single_group,
            Some("singleTerminalOrNarrow") => single_group || tabs_narrow,
            _ => false,
        };
        let show_active_terminal = tabs_enabled && shown_for("terminal.integrated.tabs.showActiveTerminal");
        let show_inline_actions = self.setting("terminal.integrated.tabs.hideCondition") != "never" && (!tabs_enabled || shown_for("terminal.integrated.tabs.showActions"));
        let active = self.terminal_view.group_active_instance_id().and_then(|id| self.terminal_view.instance(id));
        let foreground = self.foreground_or("icon.foreground");
        // `getSingleTabLabel`: `$(icon) title`, then the primary status's icon; the label takes its severity's color. The
        // leading icon keeps `icon.foreground` (style.css `.monaco-workbench .codicon`), the status icon inherits.
        let active_title = active.map(|instance| {
            let status = instance.primary_status();
            let color = status.and_then(|status| self.terminal_status_color(status.severity));
            let text_color = color.unwrap_or(self.foreground_or("foreground"));
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_color(text_color)
                .child(self.terminal_instance_icon(instance, foreground))
                .child(self.single_tab_title(instance))
                .children(status.and_then(|status| status.icon).map(|icon| self.terminal_status_icon(instance.id, icon, color.unwrap_or(foreground))))
        });
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .when_some(active_title.filter(|_| show_active_terminal), |actions, title| {
                actions.child(self.action_bar_item(
                    TERMINAL_VIEW_ID,
                    "single-tab",
                    div()
                        .debug_selector(|| "terminal-single-tab".into())
                        .id("terminal-single-tab")
                        .h(px(22.))
                        .px(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .rounded(px(4.))
                        .text_size(px(11.))
                        .cursor_pointer()
                        .text_color(self.foreground_or("foreground"))
                        .hover(|tab| tab.bg(self.color("toolbar.hoverBackground")))
                        .child(title)
                        // terminalView.ts: the single tab's DRAG_START puts the active instance in the transfer.
                        .when_some(active, |tab, instance| self.terminal_drag(tab, instance.id, cx))
                        .on_click(cx.listener(|workbench, _, window, cx| {
                            workbench.execute_command("terminal.focus", Vec::new(), window, cx);
                        })),
                    cx,
                ))
            })
            // dropdown.css `.monaco-dropdown-with-primary`: New Terminal and its 12px profile chevron side by side. The width is
            // fixed (22 + 16 - 3): taffy sizes a row with a negative-margin child to 0.
            .child(div().w(px(35.)).flex_none().flex().items_center().child(self.action_bar_item(TERMINAL_VIEW_ID, "new", self.search_action("add", "workbench.action.terminal.new", true, cx).debug_selector(|| "terminal-new".into()), cx)).child(self.action_bar_item(TERMINAL_VIEW_ID, "new-profile", self.terminal_profile_chevron(foreground, false, cx).debug_selector(|| "terminal-new-profile".into()), cx)))
            .when(show_inline_actions, |actions| {
                // terminalView.ts `panelOnlySplitAction`: only the view title forces Split into the panel.
                let hover = self.color("toolbar.hoverBackground");
                let split = self.turned_icon("split-horizontal", 22., 16., foreground, self.panel_title_icon_turns())
                    .id("workbench.action.terminal.split")
                    .debug_selector(|| "terminal-split".into())
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|action| action.bg(hover))
                    .on_click(cx.listener(|workbench, _, window, cx| {
                        cx.stop_propagation();
                        workbench.execute_command("workbench.action.terminal.split", vec![json!({ "location": 1 })], window, cx);
                    }));
                let kill = self.search_action("trash", "workbench.action.terminal.kill", true, cx).debug_selector(|| "terminal-kill".into());
                actions.child(self.action_bar_item(TERMINAL_VIEW_ID, "split", split, cx)).child(self.action_bar_item(TERMINAL_VIEW_ID, "kill", kill, cx))
            })
            .child(self.action_bar_item(TERMINAL_VIEW_ID, "more", self.terminal_more_actions(foreground, cx).debug_selector(|| "terminal-more".into()), cx))
    }

    /// terminalIcon.ts: the instance's codicon (`terminal` without one) in its `color` (`getColorClass`).
    pub(super) fn terminal_instance_icon(&self, instance: &TerminalInstance, foreground: gpui::Rgba) -> Div {
        self.icon(instance.icon(), 16., 16., self.terminal_icon_color(instance, foreground))
    }

    /// terminalIcon.ts `getColorClass`: the tab color, else the label's.
    pub(super) fn terminal_icon_color(&self, instance: &TerminalInstance, foreground: gpui::Rgba) -> gpui::Rgba {
        instance.launch.color.as_deref().and_then(|color| self.theme.color(color)).unwrap_or(foreground)
    }

    /// The primary status's codicon; `~spin` turns as codicon-animations.css `codicon-modifier-spin` does (1.5s, 30 steps).
    fn terminal_status_icon(&self, id: u32, icon: &str, color: gpui::Rgba) -> gpui::AnyElement {
        let Some(name) = icon.strip_suffix("~spin") else { return self.icon(icon, 16., 16., color).into_any_element() };
        use gpui::AnimationExt;
        let icon = crate::codicons::icon(&self.app_root, name).size(px(16.)).flex_none().text_color(color);
        let spin = icon.with_animation(("terminal-status-spin", id as usize), gpui::Animation::new(Duration::from_millis(1500)).repeat(), |icon, delta| {
            icon.with_transformation(gpui::Transformation::rotate(gpui::percentage((delta * 30.).floor() / 30.)))
        });
        div().size(px(16.)).flex_none().flex().items_center().justify_center().child(spin).into_any_element()
    }

    /// terminalStatusList.ts `getColorForSeverity`: errors and warnings in the list colors.
    fn terminal_status_color(&self, severity: u8) -> Option<gpui::Rgba> {
        match severity {
            3 => self.theme.color("list.errorForeground"),
            2 => self.theme.color("list.warningForeground"),
            _ => None,
        }
    }

    /// terminalView.ts `getSingleTabTitle`: `<title> <separator> <description>`, its whitespace collapsed as HTML does.
    fn single_tab_title(&self, instance: &TerminalInstance) -> String {
        let description = self.terminal_description(instance);
        if description.is_empty() {
            return instance.title();
        }
        let separator = self.setting("terminal.integrated.tabs.separator");
        let title = format!("{} {} {description}", instance.title(), separator.as_str().unwrap_or(" - "));
        title.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// `TerminalInstance.description`, `terminal.integrated.tabs.description` resolved.
    pub(super) fn terminal_description(&self, instance: &TerminalInstance) -> String {
        let template = self.setting("terminal.integrated.tabs.description");
        let separator = self.setting("terminal.integrated.tabs.separator");
        let workspace = self.workspace();
        let launch_folder = workspace.and_then(|workspace| workspace.folders.iter().filter(|folder| folder.holds_file(&instance.launch.cwd)).max_by_key(|folder| folder.fs_path().as_os_str().len()));
        let workspace_folder = launch_folder.map(|folder| folder.fs_path().to_path_buf()).or_else(|| self.last_active_workspace_root().map(std::path::PathBuf::from));
        let user_home = std::env::var("HOME").unwrap_or_default();
        let input = crate::terminal::label::LabelInput {
            process: &instance.process_title,
            sequence: instance.sequence_title.as_deref(),
            cwd: instance.cwd.as_deref(),
            user_home: &user_home,
            workspace_folder: workspace_folder.as_deref(),
            multi_root: workspace.is_some_and(|workspace| workspace.folders.len() > 1),
            task: instance.launch.is_feature_terminal,
            shell_type: instance.shell_type,
        };
        crate::terminal::label::description(template.as_str().unwrap_or_default(), separator.as_str().unwrap_or(" - "), &input)
    }

    /// terminalView.ts's `DropdownWithPrimaryActionViewItem` dropdown: the chevron opens `getTerminalActionBarArgs`'s menu.
    pub(super) fn terminal_profile_chevron(&self, foreground: gpui::Rgba, in_editor: bool, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let hover = self.color("toolbar.hoverBackground");
        let bounds = self.terminal_view.profile_chevron_bounds[usize::from(in_editor)].clone();
        // dropdown.css: the 16x22 chevron overlaps the primary action by 3px (`margin-left: -3px`).
        self.icon("chevron-down", 16., 12., foreground)
            .h(px(22.))
            .ml(px(-3.))
            .relative()
            .id("workbench.action.terminal.newWithProfile")
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|action| action.bg(hover))
            .child(super::output_view::bounds_tracker(bounds))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |workbench, _: &gpui::MouseDownEvent, window, cx| {
                cx.stop_propagation();
                workbench.show_terminal_new_dropdown(in_editor, window, cx);
            }))
            // Enter and Space on the focused item: gpui's keyboard click.
            .on_click(cx.listener(move |workbench, event: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                if event.is_keyboard() {
                    workbench.show_terminal_new_dropdown(in_editor, window, cx);
                }
            }))
    }

    /// terminalMenus.ts `getTerminalActionBarArgs`: New Terminal, New Terminal Window and Split Terminal, a create item
    /// per profile, their split items in a submenu, then `MenuId.TerminalNewDropdownContext`. In a terminal editor the
    /// profiles open in the active group and split to the side group.
    pub(super) fn show_terminal_new_dropdown(&mut self, editor: bool, window: &mut Window, cx: &mut Context<Self>) {
        let command = |id: &str, key: &str, english: &str| MenuAction::Command { id: format!("workbench.action.terminal.{id}"), title: crate::nls::localize_key(Some(key), english).into_owned(), enabled: true, checked: false, alt: None };
        let mut actions = vec![
            command("new", "vs/workbench/contrib/terminal/common/terminalStrings#terminal.new", "New Terminal"),
            command("newInNewWindow", "vs/workbench/contrib/terminal/common/terminalStrings#newInNewWindow", "New Terminal Window"),
            command("split", "vs/workbench/contrib/terminal/common/terminalStrings#splitTerminal", "Split Terminal"),
            MenuAction::Separator,
        ];
        let mut picks: Vec<ProfilePick> = self.terminal_profiles().into_iter().filter(|profile| !profile.auto_detected).map(ProfilePick::Shell).collect();
        picks.extend(self.contributed_terminal_profiles().into_iter().map(ProfilePick::Contributed));
        let default_name = self.setting(&profiles::setting("defaultProfile")).as_str().unwrap_or_default().to_owned();
        let (profile_actions, split_actions) = profile_dropdown_actions(&picks, &default_name);
        actions.extend(profile_actions);
        let split_title = crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalMenus#split.profile"), "Split Terminal with Profile").into_owned();
        actions.push(MenuAction::Submenu { title: split_title, actions: split_actions, checked: false });
        actions.push(MenuAction::Separator);
        let context = self.key_context(window);
        actions.extend(crate::menus::menu_actions(&self.menus, MenuId::TerminalNewDropdownContext, &context));
        let mut runs: HashMap<String, super::context_menu::ItemRun> = HashMap::new();
        // `splitLocation`: the side group from an editor, else a split of the active terminal.
        let split: super::context_menu::ItemRun = match editor {
            true => std::rc::Rc::new(|workbench, window, cx| workbench.create_terminal_editor(None, super::terminal_editor::EditorTarget::Side, window, cx)),
            false => std::rc::Rc::new(|workbench, window, cx| workbench.create_terminal(None, true, window, cx)),
        };
        runs.insert("workbench.action.terminal.split".into(), split);
        let mut keybindings = HashMap::new();
        for (index, pick) in picks.into_iter().enumerate() {
            // Upstream gives named shell actions the public command ids; contributed actions have their own ids.
            if matches!(pick, ProfilePick::Shell(_)) {
                keybindings.insert(format!("{PROFILE_CREATE_ITEM}{index}"), "workbench.action.terminal.newWithProfile".into());
                keybindings.insert(format!("{PROFILE_SPLIT_ITEM}{index}"), "workbench.action.terminal.split".into());
            }
            let (create, split): (super::context_menu::ItemRun, super::context_menu::ItemRun) = match (pick, editor) {
                (ProfilePick::Shell(profile), true) => {
                    let side = profile.clone();
                    (
                        std::rc::Rc::new(move |workbench, window, cx| workbench.create_terminal_editor(Some(profile.clone()), super::terminal_editor::EditorTarget::Active, window, cx)),
                        std::rc::Rc::new(move |workbench, window, cx| workbench.create_terminal_editor(Some(side.clone()), super::terminal_editor::EditorTarget::Side, window, cx)),
                    )
                }
                (ProfilePick::Shell(profile), false) => {
                    let pane = profile.clone();
                    (
                        std::rc::Rc::new(move |workbench, window, cx| workbench.create_terminal(Some(profile.clone()), false, window, cx)),
                        std::rc::Rc::new(move |workbench, window, cx| workbench.create_terminal(Some(pane.clone()), true, window, cx)),
                    )
                }
                // `TerminalLocation.Editor` and `SIDE_GROUP` from an editor, `TerminalLocation.Panel` and `splitActiveTerminal` from the panel.
                (ProfilePick::Contributed(profile), editor) => {
                    let (location, split_location) = match editor {
                        true => (json!({ "viewColumn": -1 }), json!({ "viewColumn": -2 })),
                        false => (json!(1), json!({ "splitActiveTerminal": true })),
                    };
                    let split_profile = profile.clone();
                    (
                        std::rc::Rc::new(move |workbench, window, cx| workbench.create_contributed_terminal(profile.clone(), location.clone(), None, window, cx)),
                        std::rc::Rc::new(move |workbench, window, cx| workbench.create_contributed_terminal(split_profile.clone(), split_location.clone(), None, window, cx)),
                    )
                }
            };
            runs.insert(format!("{PROFILE_CREATE_ITEM}{index}"), create);
            runs.insert(format!("{PROFILE_SPLIT_ITEM}{index}"), split);
        }
        let anchor = self.terminal_view.profile_chevron_bounds[editor as usize].get();
        self.show_context_menu_with_keybindings(actions, &keybindings, &context, anchor, Vec::new(), window, cx);
        if let Some(menu) = self.context_menu.as_mut() {
            menu.item_runs = runs;
        }
    }

    /// The title's "...": terminalMenus.ts's `isHiddenByDefault` ViewTitle items (Start Dictation left out, speech is
    /// removed), then terminal.history.contribution.ts's `shellIntegration` group.
    fn terminal_more_actions(&self, foreground: gpui::Rgba, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let hover = self.color("toolbar.hoverBackground");
        self.icon("toolbar-more", 22., 16., foreground)
            .id("terminal-more-actions")
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|action| action.bg(hover))
            .child(super::output_view::bounds_tracker(self.terminal_view.more_actions_bounds.clone()))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|workbench, _: &gpui::MouseDownEvent, window, cx| {
                cx.stop_propagation();
                workbench.show_terminal_more_actions(window, cx);
            }))
            // Enter and Space on the focused item: gpui's keyboard click.
            .on_click(cx.listener(|workbench, event: &gpui::ClickEvent, window, cx| {
                if event.is_keyboard() {
                    workbench.show_terminal_more_actions(window, cx);
                }
            }))
            .child(self.hover_target("terminal-more-actions-hover", super::hover::HoverContent::Text(crate::nls::localize_key(Some("vs/workbench/browser/parts/compositePart#viewsAndMoreActions"), "Views and More Actions...").into_owned()), super::hover::HoverOptions::action_item()))
    }

    fn show_terminal_more_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let command = |id: &str, title: &str| MenuAction::Command { id: format!("workbench.action.terminal.{id}"), title: title.into(), enabled: true, checked: false, alt: None };
        let actions = vec![
            command("scrollToPreviousCommand", &crate::nls::localize_key(Some("vs/workbench/contrib/terminal/common/terminalStrings#workbench.action.terminal.scrollToPreviousCommand"), "Scroll to Previous Command")),
            command("scrollToNextCommand", &crate::nls::localize_key(Some("vs/workbench/contrib/terminal/common/terminalStrings#workbench.action.terminal.scrollToNextCommand"), "Scroll to Next Command")),
            command("clear", &crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalMenus#workbench.action.terminal.clearLong"), "Clear Terminal")),
            command("runActiveFile", &crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalMenus#workbench.action.terminal.runActiveFile"), "Run Active File")),
            command("runSelectedText", &crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalMenus#workbench.action.terminal.runSelectedText"), "Run Selected Text")),
            MenuAction::Separator,
            command("goToRecentDirectory", &crate::nls::localize_key(Some("vs/workbench/contrib/terminalContrib/history/browser/terminal.history.contribution#workbench.action.terminal.goToRecentDirectory"), "Go to Recent Directory...")),
            command("runRecentCommand", &crate::nls::localize_key(Some("vs/workbench/contrib/terminalContrib/history/browser/terminal.history.contribution#workbench.action.terminal.runRecentCommand"), "Run Recent Command...")),
        ];
        let anchor = self.terminal_view.more_actions_bounds.get();
        self.show_context_menu_right_aligned(actions, anchor, window, cx);
    }

    /// terminalActions.ts RunSelectedText: the selection, or the trimmed line of an empty one, run in the active
    /// terminal (bracketed when the shell asked for it), which shows without the focus.
    fn run_selected_text_in_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.editors.active().map(|editor| {
            let (selection, lines) = (editor.selection(), &editor.document().lines);
            match selection.is_empty() {
                true => lines[selection.anchor.line].trim().to_owned(),
                false => crate::editor::text_between(lines, selection.start(), selection.end()),
            }
        }) else {
            return;
        };
        let id = self.active_or_create_terminal(window, cx);
        let instance = self.terminal_view.instance_mut(id).expect("just made active");
        let text = match instance.term.mode().contains(ghostty_vt::TermMode::BRACKETED_PASTE) {
            true => format!("\x1b[200~{text}\x1b[201~"),
            false => text,
        };
        instance.send_text(&text, true);
        self.open_panel_view(TERMINAL_VIEW_ID, cx);
    }

    /// terminal.clipboard.contribution.ts `paste`: the clipboard's text, else the path of the first resource copied to
    /// it when that is a file, else the empty string, which `_paste` still focuses the terminal for.
    fn paste_clipboard_into_terminal(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let mut text = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
        if text.is_empty()
            && let Some(path) = crate::clipboard::first_file_resource(cx)
        {
            text = path.to_string_lossy().into_owned();
        }
        self.paste_into_terminal(id, text, window, cx)
    }

    /// terminal.clipboard.contribution.ts `_paste` after the checks: `this._ctx.instance.focus()` makes the paste's
    /// terminal the active one again (should another have become active during a prompt), focused and told to the
    /// host (mainThreadTerminalService.ts `$acceptActiveTerminalChanged`) before the text is pasted, bracketed unless
    /// `terminal.integrated.ignoreBracketedPasteMode`. The input clears the selection (xterm `SelectionService.
    /// clearSelection` fires `onSelectionChange` -> `$acceptTerminalSelection`), so the host is synced again after it.
    fn deliver_paste(&mut self, id: u32, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal_view.instance(id).is_none() {
            return;
        }
        self.terminal_view.set_active(id);
        window.focus(&self.terminal_view.focus, cx);
        self.sync_terminals_to_host();
        let ignore_bracketed = self.setting("terminal.integrated.ignoreBracketedPasteMode") == true;
        if let Some(instance) = self.terminal_view.instance_mut(id) {
            instance.paste(text, ignore_bracketed);
        }
        self.sync_terminals_to_host();
        cx.notify();
    }

    /// terminal.clipboard.contribution.ts `_paste`: `shouldPasteTerminalText` may ask first (Paste, Paste as one
    /// line, Cancel, and "Do not ask me again" turning the warning to `never`), then the terminals take the focus and
    /// terminal `id` gets the text. Pending until the prompt is answered, as `_paste` awaits it.
    fn paste_into_terminal(&mut self, id: u32, text: String, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let Some(bracketed) = self.terminal_view.instance(id).map(|instance| instance.term.mode().contains(TermMode::BRACKETED_PASTE)) else { return Outcome::done() };
        let (count, preview) = match crate::terminal::check_paste(&text, bracketed, &self.setting("terminal.integrated.enableMultiLinePasteWarning")) {
            crate::terminal::PasteCheck::Paste(text) => {
                self.deliver_paste(id, &text, window, cx);
                return Outcome::done();
            }
            crate::terminal::PasteCheck::Ask { count, preview } => (count, preview),
        };
        let (message, detail) = crate::terminal::paste_prompt(count, &preview);
        let answer = crate::dialog::show_message_box(window, crate::dialog::InTests::Refuse, gpui::PromptLevel::Warning, &message, Some(&detail), &crate::terminal::paste_buttons().each_ref().map(|label| label.as_ref()), Some(&crate::nls::localize_key(Some("vs/workbench/contrib/terminalContrib/clipboard/browser/terminalClipboard#doNotAskAgain"), "Do not ask me again")), cx);
        let (done, pending) = oneshot::channel();
        cx.spawn_in(window, async move |workbench, cx| {
            let text = match answer.await {
                Ok((0, checked)) => Some((text, checked)),
                Ok((1, checked)) => Some((crate::terminal::one_line(&text), checked)),
                _ => None,
            };
            if let Some((text, checked)) = text {
                let _ = workbench.update_in(cx, |workbench, window, cx| {
                    if checked {
                        workbench.update_setting("terminal.integrated.enableMultiLinePasteWarning", json!("never"));
                    }
                    workbench.deliver_paste(id, &text, window, cx);
                });
            }
            let _ = done.send(Ok(Value::Null));
        })
        .detach();
        Outcome::Pending(pending)
    }

    /// terminalActions.ts RunActiveFile: the active file's path, quoted for the shell, run in the active terminal.
    fn run_active_file_in_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((on_disk, path)) = self.editors.active().map(|editor| {
            let document = editor.document();
            (matches!(document.scheme.as_str(), "file" | "vscode-userdata"), document.path.to_string_lossy().into_owned())
        }) else {
            return;
        };
        if !on_disk {
            return self.notify_warning(crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalActions#workbench.action.terminal.runActiveFile.noFile"), "Only files on disk can be run in the terminal"));
        }
        let id = self.active_or_create_terminal(window, cx);
        let instance = self.terminal_view.instance_mut(id).expect("just made active");
        let path = instance.prepare_path_for_shell(&path);
        instance.send_text(&path, true);
        self.open_panel_view(TERMINAL_VIEW_ID, cx);
    }

    /// terminalService.ts `getActiveOrCreateInstance`: a new terminal of the default profile when none is active.
    fn active_or_create_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> u32 {
        if let Some(id) = self.terminal_view.active_instance_id() {
            return id;
        }
        let launch = self.shell_launch_config(&self.default_terminal_profile(), self.terminal_initial_cwd());
        let id = self.add_terminal(launch, None, window, cx);
        self.sync_terminals_to_host();
        id
    }

    fn terminal_tabs_shown(&self) -> bool {
        let enabled = self.setting("terminal.integrated.tabs.enabled") == true;
        let hide = self.setting("terminal.integrated.tabs.hideCondition");
        self.terminal_view.should_show_tabs(enabled, hide.as_str().unwrap_or("singleTerminal"))
    }

    /// The view below its title: the active group's panes and, at `terminal.integrated.tabs.location`, the tabs list.
    pub(super) fn terminal_body(&self, window: &Window, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let view = &self.terminal_view;
        let background = self.theme.color("terminal.background").unwrap_or(self.color("panel.background"));
        let border = self.color("terminal.border");
        let mut panes = div().relative().flex_1().min_w_0().h_full().flex();
        if let Some(group) = view.groups.get(view.active_group) {
            for (index, &id) in group.instances.iter().enumerate() {
                panes = panes.child(self.terminal_pane(id, index > 0, border, cx));
            }
        }
        if view.active_editor.is_none() {
            panes = panes.children(self.terminal_find_widget(window, cx)).children(self.terminal_suggest_widget(window, cx));
        }
        let tabs_left = self.setting("terminal.integrated.tabs.location") == "left";
        let tabs = self.terminal_tabs_shown().then(|| self.terminal_tabs_width(window.current_view()));
        div()
            .id("terminal-view")
            .track_focus(&view.focus)
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .bg(background)
            .when(tabs_left, |body| body.flex_row_reverse())
            .child(panes)
            .when_some(tabs, |body, width| {
                let part = window.current_view();
                let shown = width.shown;
                body.child(self.terminal_body_tracker(width, tabs_left, cx)).child(self.terminal_tabs_list(tabs_left, shown, part, cx)).child(self.terminal_tabs_sash(tabs_left, shown, part, cx))
            })
    }

    pub(super) fn terminal_pane(&self, id: u32, border_left: bool, border: gpui::Rgba, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        // terminalInstance.ts `TerminalInstanceDragAndDropController` takes drops in the panel's terminals only: a terminal
        // editor's go to editorDropTarget.ts's overlay, and the Test Results output is a `DetachedTerminal`, which has none.
        let detached = self.terminal_view.detached.iter().any(|instance| instance.id == id);
        let takes_drops = !detached && !self.terminal_view.editor_instances.contains(&id);
        let drop_group = SharedString::from(format!("terminal-drop-{id}"));
        let drop_overlay = takes_drops.then(|| {
            let background = self.theme.color("terminal.dropBackground").unwrap_or(self.color("editorGroup.dropBackground"));
            div()
                .absolute()
                .inset_0()
                .bg(background)
                .opacity(0.)
                .group_drag_over::<ExternalPaths>(drop_group.clone(), |style| style.opacity(1.))
                .group_drag_over::<DraggedItems>(drop_group.clone(), |style| style.opacity(1.))
        });
        div()
            .id(("terminal-pane", id as usize))
            .group(drop_group)
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .when(border_left, |pane| pane.border_l_1().border_color(border))
            .child(canvas(|_, _, _| {}, move |bounds, _, window, cx| entity.update(cx, |workbench, cx| workbench.paint_terminal_pane(id, bounds, window, cx))).size_full())
            .child(self.terminal_scrollbar(id, cx))
            .children(self.terminal_sticky_scroll_hit_area(id, cx))
            .children(self.terminal_resize_overlay(id))
            .children(self.terminal_command_guide(id))
            .children(self.terminal_navigation_highlight(id))
            .children(self.terminal_decorations(id, cx))
            .children(self.terminal_initial_hint(id, cx))
            .children(drop_overlay)
            .when(takes_drops, |pane| {
                pane.on_drop(cx.listener(move |workbench, paths: &ExternalPaths, window, cx| {
                    cx.stop_propagation();
                    workbench.drop_path_on_terminal(id, paths.paths().first(), window, cx);
                }))
                .on_drop(cx.listener(move |workbench, items: &DraggedItems, window, cx| {
                    cx.stop_propagation();
                    workbench.drop_path_on_terminal(id, items.paths.first(), window, cx);
                }))
            })
            .on_hover(cx.listener(move |workbench, hovered: &bool, _, cx| {
                workbench.terminal_view.hovered = hovered.then_some(id);
                if !hovered {
                    workbench.terminal_view.command_guide = None;
                }
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| workbench.terminal_mouse_down(id, event, window, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| workbench.terminal_mouse_down(id, event, window, cx)))
            .on_mouse_down(MouseButton::Middle, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| workbench.terminal_mouse_down(id, event, window, cx)))
            .on_mouse_move(cx.listener(move |workbench, event: &MouseMoveEvent, window, cx| workbench.terminal_mouse_move(id, event, window, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(move |workbench, event: &MouseUpEvent, _, cx| workbench.terminal_mouse_up(id, event, cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(move |workbench, _: &MouseUpEvent, _, cx| workbench.finish_terminal_selection(id, cx)))
            .on_scroll(cx.listener(move |workbench, event: &ScrollEvent, _, cx| workbench.terminal_wheel(id, event, cx)))
    }

    /// Lays out and paints one pane: the instance takes the columns and rows its pane fits (`_evaluateColsAndRows`).
    fn paint_terminal_pane(&mut self, id: u32, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_metrics(window);
        let metrics = self.terminal_view.pane_metrics(id).expect("measured above");
        let scrollbar_width = self.terminal_scrollbar_width();
        let sticky_look = self.terminal_sticky_look(id);
        let colors = if self.terminal_view.editor_instances.contains(&id) { TerminalColors::in_editor(&self.theme) } else { TerminalColors::new(&self.theme) };
        let cursor_inactive_style = self.setting("terminal.integrated.cursorStyleInactive");
        let find_matches = if self.terminal_view.active_instance_id() == Some(id) { self.terminal_view.find.matches.clone() } else { Vec::new() };
        // CoreBrowserService.ts `isFocused`: not in a window that is not active.
        let focused = window.is_window_active() && self.terminal_view.focus.is_focused(window) && self.terminal_view.active_instance_id() == Some(id);
        let detached = self.terminal_view.detached.iter().any(|instance| instance.id == id);
        // xterm `isCursorInitialized`: no cursor until the terminal was focused, typed into or switched screens.
        let cursor_initialized = self.terminal_view.instance_mut(id).is_some_and(|instance| {
            instance.cursor_initialized |= focused || instance.term.mode().contains(TermMode::ALT_SCREEN);
            // A repaint in another window is not a blur. Only detached panes have no input handler at all.
            if detached && instance.preedit().is_some() {
                instance.reset_ime();
            }
            instance.cursor_initialized
        });
        if focused {
            // `cursorBlinking` is the default style's; a program's DECSCUSR overrides it.
            self.terminal_view.cursor_blinking = self.terminal_view.instance(id).is_some_and(|instance| instance.term.cursor_style().blinking);
        }
        let link_underline = self.terminal_link_underline(id).map(<[_]>::to_vec).unwrap_or_default();
        let overview_ruler = self.terminal_overview_ruler(id);
        let detached = self.terminal_view.detached.iter().any(|instance| instance.id == id);
        let look = Look {
            colors: &colors,
            metrics: &metrics,
            focused,
            cursor_initialized,
            cursor_blink_off: self.terminal_view.cursor_blinking && self.terminal_view.cursor_blink_off,
            cursor_inactive_style: cursor_inactive_style.as_str().unwrap_or("outline"),
            cursor_width: self.setting("terminal.integrated.cursorWidth").as_f64().unwrap_or(1.) as f32,
            minimum_contrast_ratio: self.setting("terminal.integrated.minimumContrastRatio").as_f64().unwrap_or(4.5),
            custom_glyphs: !detached && self.setting("terminal.integrated.customGlyphs") != false && self.setting("terminal.integrated.gpuAcceleration") != "off",
            draw_bold_text_in_bright_colors: self.setting("terminal.integrated.drawBoldTextInBrightColors") == true,
            scrollbar_width,
            hovered: self.terminal_view.hovered == Some(id),
            scrollbar_slider: self.color("scrollbarSlider.background"),
            overview_ruler,
            link_underline: &link_underline,
            find_matches: &find_matches,
            find_current: self.terminal_view.find.current,
            find_match: self.color("terminal.findMatchBackground"),
            find_highlight: self.color("terminal.findMatchHighlightBackground"),
        };
        let fixed_cols = self.terminal_view.instance(id).and_then(|instance| instance.fixed_cols);
        // `_evaluateColsAndRows`: a fixed width leaves 5px for its horizontal scroll bar.
        let scroll_bar_height = if fixed_cols.is_some() { 5. } else { 0. };
        let padded = self.setting("workbench.experimental.modernUI") == true && !self.terminal_view.editor_instances.contains(&id) && !detached;
        let padding_block = if padded { grid::PADDING_BLOCK } else { 0. };
        let pane_height = f32::from(bounds.size.height);
        let (fitted_cols, rows) = metrics.grid_size(f32::from(bounds.size.width) - GUTTER - scrollbar_width, pane_height - 2. * padding_block - scroll_bar_height);
        // terminal.css bottom aligns `.xterm`; a `.fixed-dims` one is static and a modernUI panel one sits at `top: 0`.
        // A detached terminal's `.xterm` sits at the top of the element it attaches to.
        let grid_top = if padded || fixed_cols.is_some() || detached { padding_block } else { pane_height - rows as f32 * metrics.cell_height };
        let cols = fixed_cols.unwrap_or(fitted_cols);
        let config = self.terminal_config();
        let Some(instance) = self.terminal_view.instance_mut(id) else { return };
        // `_addScrollbar`: the xterm element as wide as its columns, scrolled inside the pane.
        let xterm_bounds = match fixed_cols {
            Some(fixed) => {
                let width = fixed as f32 * metrics.cell_width + GUTTER + scrollbar_width;
                let scroll_width = fixed as f32 * metrics.cell_width + 40.;
                instance.scroll_x = instance.scroll_x.clamp(0., (scroll_width - f32::from(bounds.size.width)).max(0.));
                Bounds::new(gpui::point(bounds.origin.x - px(instance.scroll_x), bounds.origin.y), gpui::size(px(width), bounds.size.height))
            }
            None => bounds,
        };
        instance.cell_size = (metrics.cell_width, metrics.cell_height);
        instance.grid_top = grid_top;
        let resized = instance.resize(cols, rows);
        instance.configure(config);
        self.terminal_view.pane_bounds.insert(id, xterm_bounds);
        let sticky = self.terminal_sticky_scroll(id);
        let instance = self.terminal_view.instance(id).expect("resized above");
        #[cfg(target_os = "macos")]
        let focused = focused && self.terminal_view.ime_in_window(id, instance.ime_generation, window);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if focused && !detached {
            let handler = ime::TerminalIme::new(cx.weak_entity(), instance, xterm_bounds);
            window.handle_input(&self.terminal_view.focus, handler, cx);
        }
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            grid::paint(xterm_bounds, instance, &look, window);
            if focused && !detached && let Some(text) = instance.preedit() {
                grid::paint_composition(xterm_bounds, instance, text, &look, window);
            }
            if let Some(sticky) = &sticky {
                grid::paint_sticky_scroll(xterm_bounds, instance, sticky, &sticky_look, &look, window);
            }
            if look.hovered && fixed_cols.is_some() {
                grid::paint_horizontal_scrollbar(bounds, xterm_bounds, &look, window);
            }
        });
        if resized {
            self.terminal_view.sync_output_timers.remove(&id);
            if !detached {
                self.terminal_resized(id);
                self.show_resize_overlay(id, cx);
            }
        }
    }

    pub(super) fn terminal_scrollbar_width(&self) -> f32 {
        if self.setting("workbench.experimental.modernUI") == true { SCROLLBAR_WIDTH_MODERN } else { SCROLLBAR_WIDTH }
    }

    /// The xterm.js options the settings set: `scrollback`, `wordSeparator`, `vtExtensions.kittyKeyboard` and
    /// `cursorStyle`, which a program's DECSCUSR overrides.
    pub(super) fn terminal_config(&self) -> Config {
        let shape = match self.setting("terminal.integrated.cursorStyle").as_str() {
            Some("line") => CursorShape::Beam,
            Some("underline") => CursorShape::Underline,
            _ => CursorShape::Block,
        };
        Config {
            scrolling_history: self.setting("terminal.integrated.scrollback").as_u64().unwrap_or(1000) as usize,
            semantic_escape_chars: self.setting("terminal.integrated.wordSeparators").as_str().unwrap_or_default().to_owned(),
            default_cursor_style: CursorStyle { shape, blinking: self.setting("terminal.integrated.cursorBlinking") == true },
            kitty_keyboard: self.setting("terminal.integrated.enableKittyKeyboardProtocol") == true,
        }
    }

    /// xtermTerminal.ts `updateConfig` on a changed `terminal.integrated` setting, for the hidden terminals too.
    pub(super) fn configure_terminals(&mut self) {
        let config = self.terminal_config();
        for instance in &mut self.terminal_view.instances {
            instance.configure(config.clone());
        }
    }

    /// `TerminalConfigurationService.getFont`: `terminal.integrated.fontFamily`, else the editor's font.
    fn terminal_metrics(&mut self, window: &Window) -> CellMetrics {
        let family = match self.setting("terminal.integrated.fontFamily") {
            Value::String(family) if !family.is_empty() => family,
            _ => self.global_editor_option(&super::editor_options::FONT_FAMILY),
        };
        let (family, fallbacks) = super::editor_view::font_info::resolve_family_with_fallbacks(&family, window);
        let font_size = self.setting("terminal.integrated.fontSize").as_f64().unwrap_or(12.) as f32;
        let line_height = self.setting("terminal.integrated.lineHeight").as_f64().unwrap_or(1.) as f32;
        let letter_spacing = self.setting("terminal.integrated.letterSpacing").as_f64().unwrap_or(0.) as f32;
        let weight = |key: &str, fallback: FontWeight| match self.setting(key) {
            Value::String(name) if name == "normal" => FontWeight::NORMAL,
            Value::String(name) if name == "bold" => FontWeight::BOLD,
            Value::String(number) => number.parse().map(FontWeight).unwrap_or(fallback),
            Value::Number(number) => number.as_f64().map_or(fallback, |weight| FontWeight(weight as f32)),
            _ => fallback,
        };
        let (normal, bold) = (weight("terminal.integrated.fontWeight", FontWeight::NORMAL), weight("terminal.integrated.fontWeightBold", FontWeight::BOLD));
        let family = SharedString::new_static(family);
        let current = self.terminal_view.metrics.as_ref();
        let stale = current.is_none_or(|metrics| metrics.family != family || metrics.fallbacks != fallbacks || metrics.font_size != font_size || metrics.line_height != line_height || metrics.letter_spacing != letter_spacing || metrics.normal_weight != normal || metrics.bold_weight != bold || metrics.scale != window.scale_factor());
        if stale {
            self.terminal_view.metrics = Some(CellMetrics::measure(window, family, fallbacks, font_size, line_height, letter_spacing, normal, bold));
        }
        self.terminal_view.metrics.clone().expect("measured above")
    }

    /// terminalContextMenu.ts `openContextMenu` after `rightClickBehavior`: selectWord (the macOS default) selects
    /// the word under the pointer when nothing is selected, copyPaste copies a selection or pastes, paste pastes.
    /// terminal.clipboard.contribution.ts `handleMouseEvent` and terminalInstance.ts `handleMouseEvent`: with Shift the
    /// context menu opens instead of copyPaste, paste and nothing.
    fn terminal_right_click(&mut self, id: u32, row: i32, column: usize, side: Side, position: Point<Pixels>, shift: bool, window: &mut Window, cx: &mut Context<Self>) {
        let behavior = self.setting("terminal.integrated.rightClickBehavior");
        let Some(instance) = self.terminal_view.instance_mut(id) else { return };
        let selection = instance.selection_text();
        match behavior.as_str().unwrap_or("selectWord") {
            "copyPaste" | "paste" if !shift => {
                match selection.filter(|_| behavior == "copyPaste") {
                    Some(text) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        instance.term.clear_selection();
                    }
                    None => drop(self.paste_clipboard_into_terminal(id, window, cx)),
                }
                self.sync_terminals_to_host();
                cx.notify();
                return;
            }
            "selectWord" if selection.is_none() => instance.start_selection(SelectionType::Semantic, row, column, side),
            "nothing" if !shift => return,
            _ => {}
        }
        self.sync_terminals_to_host();
        let context = self.key_context(window);
        let anchor = Bounds { origin: position, size: Size::default() };
        // terminalEditor.ts shows its own menu for an editor's terminal.
        let menu = if self.terminal_view.editor_instances.contains(&id) { MenuId::TerminalEditorInstanceContext } else { MenuId::TerminalInstanceContext };
        self.show_context_menu(menu, &context, anchor, Vec::new(), window, cx);
    }

    /// terminalTabbedView.ts `_onContextMenu`: the right-clicked row is selected, then the TerminalTabContext menu opens,
    /// with the Appearance item when `workbench.appearanceCustomization.enabled` is on.
    pub(super) fn terminal_tab_right_click(&mut self, id: u32, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.terminal_view.set_active(id);
        self.sync_terminals_to_host();
        let context = self.key_context(window);
        let anchor = Bounds { origin: position, size: Size::default() };
        let mut actions = crate::menus::menu_actions(&self.menus, MenuId::TerminalTabContext, &context);
        if self.appearance_customization_enabled() {
            actions = self.open_terminal_appearance_menu(id, actions);
        }
        self.show_context_menu_actions(actions, &context, anchor, Vec::new(), window, cx);
    }

    /// terminalTabbedView.ts `_onContextMenu` below the rows: the TerminalTabEmptyAreaContext menu.
    pub(super) fn terminal_tabs_empty_right_click(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let context = self.key_context(window);
        let anchor = Bounds { origin: position, size: Size::default() };
        self.show_context_menu(MenuId::TerminalTabEmptyAreaContext, &context, anchor, Vec::new(), window, cx);
    }

    /// terminalInstance.ts `TerminalInstanceDragAndDropController.onDrop`: the first dropped file or folder, from the
    /// Explorer or the file manager, focuses the terminal and is typed at its prompt unexecuted (`sendPath(path, false)`).
    fn drop_path_on_terminal(&mut self, id: u32, path: Option<&PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = path else { return };
        self.terminal_view.set_active(id);
        window.focus(&self.terminal_view.focus, cx);
        let Some(instance) = self.terminal_view.instance_mut(id) else { return };
        let path = instance.prepare_path_for_shell(&path.to_string_lossy());
        instance.send_text(&path, false);
        cx.notify();
    }

    fn terminal_mouse_down(&mut self, id: u32, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_view.set_active(id);
        // terminalSuggestAddon.ts: a click in the terminal hides the widget.
        self.hide_terminal_suggest(false);
        window.focus(&self.terminal_view.focus, cx);
        cx.stop_propagation();
        if event.button == MouseButton::Left {
            self.terminal_view.selecting = SelectionDrag::Idle;
        }
        // xterm.js SelectionService.shouldForceSelection: Shift outside macOS, the configured Option gesture on macOS.
        let force_selection = if cfg!(target_os = "macos") {
            event.modifiers.alt && self.setting("terminal.integrated.macOptionClickForcesSelection") == true
        } else {
            event.button == MouseButton::Left && event.modifiers.shift
        };
        let (Some(bounds), Some(metrics)) = (self.terminal_view.pane_bounds.get(&id).copied(), self.terminal_view.pane_metrics(id)) else { return };
        let Some(instance) = self.terminal_view.instance_mut(id) else { return };
        let (row, column, side) = grid::cell_at(bounds, event.position, instance, &metrics);
        let link_modifier = self.terminal_link_modifier(event.modifiers);
        if event.button == MouseButton::Left && link_modifier && self.open_terminal_link(id, row, column, window, cx) {
            return;
        }
        let Some(instance) = self.terminal_view.instance_mut(id) else { return };
        let mode = instance.term.mode();
        let button = match event.button {
            MouseButton::Left => mouse::MouseButton::Left,
            MouseButton::Middle => mouse::MouseButton::Middle,
            _ => mouse::MouseButton::Right,
        };
        let reports_mouse = mouse::wants(mode, button, MouseAction::Down);
        if reports_mouse && !force_selection {
            if let Some(report) = mouse::report(mode, button, MouseAction::Down, column, row.max(0) as usize, event.modifiers.shift, event.modifiers.alt, event.modifiers.control) {
                instance.input(&report);
            }
            cx.notify();
            return;
        }
        if event.button == MouseButton::Right {
            return self.terminal_right_click(id, row, column, side, event.position, event.modifiers.shift, window, cx);
        }
        // terminal.clipboard.contribution.ts `handleMouseEvent`: `middleClickBehavior: paste` pastes the clipboard; the
        // default only focuses the terminal (above). On Linux Chromium then pastes the selection clipboard into xterm.js's
        // textarea, and xterm.js pastes it without terminalClipboard.ts `shouldPasteTerminalText`.
        if event.button == MouseButton::Middle {
            if self.setting("terminal.integrated.middleClickBehavior") == "paste" {
                drop(self.paste_clipboard_into_terminal(id, window, cx));
            } else if let Some(text) = selection_clipboard_text(cx) {
                self.deliver_paste(id, &text, window, cx);
            } else {
                // terminalInstance.ts `focus()` tells the host about the active terminal.
                self.sync_terminals_to_host();
            }
            return;
        }
        let kind = match (event.button, event.click_count) {
            (MouseButton::Left, 2) => SelectionType::Semantic,
            (MouseButton::Left, 3..) => SelectionType::Lines,
            (MouseButton::Left, _) if !cfg!(target_os = "macos") && reports_mouse && event.modifiers.alt => SelectionType::Block,
            (MouseButton::Left, _) => SelectionType::Simple,
            _ => return,
        };
        if event.button == MouseButton::Left && event.click_count == 1 && event.modifiers.shift && !reports_mouse && instance.term.has_selection() {
            instance.extend_selection(row, column, side);
        } else {
            instance.start_selection(kind, row, column, side);
        }
        if event.button == MouseButton::Left {
            self.terminal_view.selection_serial = self.terminal_view.selection_serial.wrapping_add(1);
            self.terminal_view.selecting = SelectionDrag::Active(id);
        }
        self.sync_terminals_to_host();
        cx.notify();
    }

    fn terminal_mouse_move(&mut self, id: u32, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let selecting = if event.pressed_button == Some(MouseButton::Left) { self.terminal_view.selecting } else { SelectionDrag::Idle };
        if selecting != SelectionDrag::Idle && selecting != SelectionDrag::Active(id) {
            return;
        }
        let (Some(bounds), Some(metrics)) = (self.terminal_view.pane_bounds.get(&id).copied(), self.terminal_view.pane_metrics(id)) else { return };
        let show_command_guide = self.setting("terminal.integrated.shellIntegration.showCommandGuide") != false;
        let Some(instance) = self.terminal_view.instance(id) else { return };
        let (row, column, side) = grid::cell_at(bounds, event.position, instance, &metrics);
        let guide = show_command_guide.then(|| instance.command_guide_rows(instance.viewport_y() + row as i64)).flatten().map(|rows| (id, rows));
        if guide != self.terminal_view.command_guide {
            self.terminal_view.command_guide = guide;
            cx.notify();
        }
        if event.pressed_button.is_none() {
            self.terminal_link_hover(id, row, column, event.modifiers, window, cx);
        }
        let Some(instance) = self.terminal_view.instance_mut(id) else { return };
        if selecting == SelectionDrag::Active(id) {
            instance.extend_selection(row, column, side);
            return cx.notify();
        }
        let mode = instance.term.mode();
        let button = match event.pressed_button {
            Some(MouseButton::Left) => mouse::MouseButton::Left,
            Some(MouseButton::Middle) => mouse::MouseButton::Middle,
            Some(MouseButton::Right) => mouse::MouseButton::Right,
            _ => mouse::MouseButton::None,
        };
        if mouse::wants(mode, button, MouseAction::Move) && (0..instance.term.screen_lines() as i32).contains(&row) {
            if let Some(report) = mouse::report(mode, button, MouseAction::Move, column, row as usize, event.modifiers.shift, event.modifiers.alt, event.modifiers.control) {
                instance.input(&report);
            }
        }
    }

    fn finish_terminal_selection(&mut self, id: u32, cx: &mut Context<Self>) {
        // A release can reach the old frame after the panel model has hidden it.
        if self.terminal_view.selecting != SelectionDrag::Active(id) || self.cancel_hidden_panel_selection() {
            return;
        }
        // A sibling pane must not send this Up to its PTY after the owner consumes it.
        self.terminal_view.selecting = SelectionDrag::Canceled;
        if self.setting("terminal.integrated.copyOnSelection") == true
            && let Some(text) = self.terminal_view.instance(id).and_then(TerminalInstance::selection_text)
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        self.sync_terminals_to_host();
    }

    fn terminal_mouse_up(&mut self, id: u32, event: &MouseUpEvent, cx: &mut Context<Self>) {
        if self.terminal_view.selecting != SelectionDrag::Idle {
            return self.finish_terminal_selection(id, cx);
        }
        let (Some(bounds), Some(metrics)) = (self.terminal_view.pane_bounds.get(&id).copied(), self.terminal_view.pane_metrics(id)) else { return };
        let Some(instance) = self.terminal_view.instance_mut(id) else { return };
        let mode = instance.term.mode();
        let (row, column, _) = grid::cell_at(bounds, event.position, instance, &metrics);
        if mouse::wants(mode, mouse::MouseButton::Left, MouseAction::Up) && let Some(report) = mouse::report(mode, mouse::MouseButton::Left, MouseAction::Up, column, row.max(0) as usize, event.modifiers.shift, event.modifiers.alt, event.modifiers.control) {
            instance.input(&report);
        }
    }

    /// xterm.js `Viewport` wheel handling: a program that asked for the mouse gets wheel reports; in the alternate
    /// buffer the wheel sends arrow keys; otherwise the scrollback scrolls by `mouseWheelScrollSensitivity` lines,
    /// `fastScrollSensitivity` with Alt.
    fn terminal_wheel(&mut self, id: u32, event: &ScrollEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let modifiers = event.modifiers;
        if (modifiers.platform || modifiers.control) && !modifiers.shift && !modifiers.alt && self.setting("terminal.integrated.mouseWheelZoom") == true {
            self.terminal_wheel_zoom(event.delta);
            return;
        }
        let Some(metrics) = self.terminal_view.metrics.clone() else { return };
        if let Some(instance) = self.terminal_view.instance_mut(id).filter(|instance| instance.fixed_cols.is_some()) {
            // `scrollYToX: false`: only a horizontal delta scrolls the fixed width xterm; painting clamps it.
            let dx = f32::from(event.delta.pixel_delta(px(metrics.cell_height)).x);
            if dx != 0. {
                instance.scroll_x -= dx;
                cx.notify();
            }
        }
        let units = match event.delta {
            ScrollDelta::Pixels(delta) => f32::from(delta.y) / 40.,
            ScrollDelta::Lines(delta) | ScrollDelta::Pages(delta) => delta.y,
        };
        let key = if event.modifiers.alt { "terminal.integrated.fastScrollSensitivity" } else { "terminal.integrated.mouseWheelScrollSensitivity" };
        let sensitivity = self.setting(key).as_f64().unwrap_or(1.) as f32;
        let pixels = units * SCROLL_WHEEL_SENSITIVITY * sensitivity;
        let remainder = self.terminal_view.scroll_remainder;
        let lines = remainder + pixels / metrics.cell_height;
        let mut whole = lines.trunc();
        self.terminal_view.scroll_remainder = lines - whole;
        let smooth = matches!(event.delta, ScrollDelta::Lines(_)) && self.setting("terminal.integrated.smoothScrolling") == true;
        if !smooth && pixels != 0. {
            // ScrollableElement reads the future position even for an immediate scroll. Compare
            // the clamped pixel destination before interrupting an animation at the boundary.
            if let Some(running) = self.terminal_view.smooth_scrolling.get(&id)
                && let Some(instance) = self.terminal_view.instance(id)
                && instance.scroll_revision == running.revision
                && !instance.term.mode().intersects(TermMode::MOUSE_MODE | TermMode::ALT_SCREEN)
                && instance.term.history_size() as i64 - instance.term.display_offset() as i64 == running.applied
            {
                let base = running.animation.to.0;
                let delta = pixels.signum() * pixels.abs().ceil() / metrics.cell_height;
                let target = (base - remainder - delta).clamp(0., instance.term.history_size() as f32);
                // Viewport.ts rounds only after computing the destination.
                self.terminal_view.scroll_remainder = target.round() - target;
                if target == base {
                    return;
                }
                whole = running.applied as f32 - target.round();
            }
            self.terminal_view.cancel_smooth_scroll(id);
        }
        if whole == 0. {
            return;
        }
        let bounds = self.terminal_view.pane_bounds.get(&id).copied();
        let Some(instance) = self.terminal_view.instance_mut(id) else { return };
        let mode = instance.term.mode();
        let up = whole > 0.;
        let count = whole.abs() as usize;
        if mode.intersects(TermMode::MOUSE_MODE) {
            let (row, column, _) = bounds.map_or((0, 0, Side::Left), |bounds| grid::cell_at(bounds, event.position, instance, &metrics));
            let button = if up { mouse::MouseButton::WheelUp } else { mouse::MouseButton::WheelDown };
            if let Some(report) = mouse::report(mode, button, MouseAction::Down, column, row.max(0) as usize, event.modifiers.shift, event.modifiers.alt, event.modifiers.control) {
                instance.input(&report.repeat(count));
            }
        } else if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
            let prefix = if mode.contains(TermMode::APP_CURSOR) { "\x1bO" } else { "\x1b[" };
            instance.input(&format!("{prefix}{}", if up { 'A' } else { 'B' }).repeat(count));
        } else if smooth {
            let history = instance.term.history_size() as i64;
            let current = history - instance.term.display_offset() as i64;
            let viewport_rows = instance.term.screen_lines() as f32;
            // scrollable.ts `setScrollPositionSmooth` and `combine`: accumulate from the pending destination,
            // then start from the displayed row with a fresh clock. Positive wheel deltas scroll up.
            let revision = instance.scroll_revision;
            let running = self.terminal_view.smooth_scrolling.get(&id).filter(|running| running.applied == current && running.revision == revision);
            let base = running.map_or(current, |running| running.animation.to.0 as i64);
            let target = (base - whole as i64).clamp(0, history);
            if target == current {
                self.terminal_view.cancel_smooth_scroll(id);
                return;
            }
            if target == base {
                return;
            }
            let animation = SmoothScroll::start((current as f32, 0.), (target as f32, 0.), (viewport_rows, 0.), cx.background_executor().now());
            let frames = cx.spawn(async move |workbench, cx| {
                loop {
                    cx.background_executor().timer(TERMINAL_SMOOTH_FRAME).await;
                    let Ok(true) = workbench.update(cx, |workbench, cx| workbench.terminal_smooth_scroll_frame(id, cx)) else { break };
                }
            });
            self.terminal_view.smooth_scrolling.insert(id, TerminalSmoothScroll { animation, revision, applied: current, _frames: frames });
            return;
        } else {
            instance.scroll(Scroll::Delta(whole as i32));
        }
        if smooth {
            self.terminal_view.cancel_smooth_scroll(id);
        }
        cx.notify();
    }

    /// Viewport.ts `_handleScroll` requests a scroll only when the rounded row changes.
    fn terminal_smooth_scroll_frame(&mut self, id: u32, cx: &mut Context<Self>) -> bool {
        let Some(&TerminalSmoothScroll { animation, revision, applied, .. }) = self.terminal_view.smooth_scrolling.get(&id) else { return false };
        // setSmoothScrollDuration changes future scrolls. A running operation keeps its duration.
        let (row, _, done) = animation.tick(cx.background_executor().now());
        let row = row.round() as i64;
        if row != applied {
            let Some(instance) = self.terminal_view.instance_mut(id) else {
                self.terminal_view.cancel_smooth_scroll(id);
                return false;
            };
            let history = instance.term.history_size() as i64;
            let next = row.clamp(0, history);
            if instance.scroll_revision != revision || history - instance.term.display_offset() as i64 != applied || next == applied {
                self.terminal_view.cancel_smooth_scroll(id);
                return false;
            }
            // A frame continues the same animation, unlike an immediate scroll command.
            instance.term.scroll_display(Scroll::Delta((applied - next) as i32));
            self.notify_terminal_parts(id, cx);
            if !done && let Some(running) = self.terminal_view.smooth_scrolling.get_mut(&id) {
                running.applied = next;
            }
        }
        if done {
            self.terminal_view.cancel_smooth_scroll(id);
        }
        !done
    }

    /// terminalTabsList.ts: one 22px row per terminal, `┌ ├ └` before the panes of a split group, the inline
    /// Split and Kill actions on hover once the list is wide enough, only the icons while it is narrow.
    fn terminal_tabs_list(&self, at_left: bool, width: f32, part: gpui::EntityId, cx: &mut Context<Self>) -> impl IntoElement {
        let view = &self.terminal_view;
        let foreground = self.foreground_or("foreground");
        let active_id = view.group_active_instance_id();
        // terminal.css `.tabs-list-container`: `padding-top: var(--vscode-spacing-size40)`.
        let mut list = div().id("terminal-tabs").debug_selector(|| "terminal-tabs".into()).w(px(width)).h_full().pt(px(4.)).flex_none().flex().flex_col().overflow_y_scroll().border_color(self.color("panel.border"));
        list = if at_left { list.border_r_1() } else { list.border_l_1() };
        let has_text = tabs_sash::has_text(width);
        for group in &view.groups {
            for (index, &id) in group.instances.iter().enumerate() {
                let Some(instance) = view.instance(id) else { continue };
                let prefix = match (group.instances.len(), index) {
                    (1, _) => "",
                    (_, 0) => "┌",
                    (count, index) if index + 1 == count => "└",
                    _ => "├",
                };
                let active = Some(id) == active_id;
                let row = div()
                    .id(("terminal-tab", id as usize))
                    .relative()
                    .debug_selector(move || format!("terminal-tab-{id}"))
                    .h(px(TAB_HEIGHT))
                    .flex_none()
                    .flex()
                    .items_center()
                    .mx(px(self.pane_row_inset()))
                    .rounded(px(4.))
                    .text_size(px(13.))
                    .cursor_pointer()
                    .text_color(foreground)
                    .when(active, |row| row.bg(self.color("list.inactiveSelectionBackground")).text_color(self.foreground_or("list.inactiveSelectionForeground")))
                    .when(!active, |row| row.hover(|row| row.bg(self.color("list.hoverBackground"))))
                    // `.is-active::before`, cut by the row's rounded corners.
                    .when(active, |row| row.child(div().absolute().inset_0().rounded(px(4.)).border_l_1().border_color(self.color("terminal.tab.activeBorder"))))
                    // terminalTabsList.ts labels the tab `${prefix}$(icon) title`, one line of text: spaces, not a gap, around the icon.
                    .when(!prefix.is_empty(), |row| row.child(div().debug_selector(|| "terminal-tab-prefix".into()).flex_none().whitespace_nowrap().child(format!("{prefix} "))))
                    .map(|row| {
                        let status = instance.primary_status().and_then(|status| Some((status.icon?, self.terminal_status_color(status.severity).unwrap_or(foreground))));
                        if !has_text {
                            // terminalTabsList.ts `renderElement`: without text the status icon takes the icon's place, centered (terminal.css).
                            return row.justify_center().child(div().debug_selector(|| "terminal-tab-icon".into()).child(match status {
                                Some((icon, color)) => self.terminal_status_icon(id, icon, self.terminal_icon_color(instance, color)),
                                None => self.terminal_instance_icon(instance, foreground).into_any_element(),
                            }));
                        }
                        let description = self.terminal_description(instance);
                        // modernUI tabs.css: a .terminal-tabs-entry with text is padded 8px, not terminal.css's 10px.
                        row.px(px(8.))
                            .child(self.terminal_instance_icon(instance, foreground).debug_selector(|| "terminal-tab-icon".into()))
                            .child(
                                // iconlabel.css `.label-description`: margin-left .5em, opacity .7, font-size .9em.
                                div().flex_1().min_w_0().flex().items_center().overflow_hidden().whitespace_nowrap().child(div().debug_selector(move || format!("terminal-tab-title-{id}")).min_w_0().overflow_hidden().text_ellipsis().child(format!(" {}", instance.title()))).when(!description.is_empty(), |label| {
                                    label.child(super::icon_label::label_description().flex_none().opacity(0.7).child(description))
                                }),
                            )
                            // terminalTabsList.ts `getDecoration`: the primary status's icon at the row's end, in its severity's color.
                            .children(status.map(|(icon, color)| div().ml(px(5.)).child(self.terminal_status_icon(id, icon, color))))
                    })
                    .when(tabs_sash::has_action_bar(width), |row| {
                        row.child(
                            // terminal.css: `.tabs-list .actions { display: none }`, `display: block` on the hovered row.
                            div()
                                .debug_selector(move || format!("terminal-tab-actions-{id}"))
                                .map(|actions| if view.tab_hovered == Some(id) { actions.flex() } else { actions.hidden() })
                                .ml(px(6.))
                                .child(self.terminal_tab_action("split-horizontal", id, false, cx))
                                .child(self.terminal_tab_action("trash", id, true, cx)),
                        )
                    })
                    .on_hover(cx.listener(move |workbench, hovered: &bool, _, cx| {
                        let view = &mut workbench.terminal_view;
                        match hovered {
                            true => view.tab_hovered = Some(id),
                            false if view.tab_hovered == Some(id) => view.tab_hovered = None,
                            false => return,
                        }
                        gpui::App::notify(cx, part);
                    }))
                    .on_click(cx.listener(move |workbench, event: &gpui::ClickEvent, window, cx| {
                        workbench.terminal_view.set_active(id);
                        workbench.sync_terminals_to_host();
                        if event.click_count() >= 2 {
                            workbench.show_terminal_rename(id, window, cx);
                            return;
                        }
                        window.focus(&workbench.terminal_view.focus, cx);
                        cx.notify();
                    }))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| workbench.terminal_tab_right_click(id, event.position, window, cx)));
                // terminalTabsList.ts `TerminalTabsDragAndDrop.onDragStart`: the row drags out as its terminal.
                let row = self.terminal_drag(row, id, cx);
                list = list.child(row);
            }
        }
        // terminalTabsList.ts: a double click below the rows creates a terminal; terminalTabbedView.ts: a right click there
        // opens the TerminalTabEmptyAreaContext menu.
        list.child(
            div()
                .id("terminal-tabs-empty")
                .debug_selector(|| "terminal-tabs-empty".into())
                .flex_1()
                .min_h(px(TAB_HEIGHT))
                .on_click(cx.listener(|workbench, event: &gpui::ClickEvent, window, cx| {
                    if event.click_count() >= 2 {
                        workbench.create_terminal(None, false, window, cx);
                    }
                }))
                .on_mouse_down(MouseButton::Right, cx.listener(|workbench, event: &MouseDownEvent, window, cx| workbench.terminal_tabs_empty_right_click(event.position, window, cx))),
        )
    }

    fn terminal_tab_action(&self, icon: &'static str, id: u32, kill: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let hover = self.color("toolbar.hoverBackground");
        self.icon(icon, 20., 16., self.foreground_or("icon.foreground")).id((icon, id as usize)).rounded(px(4.)).cursor_pointer().hover(|action| action.bg(hover)).on_click(cx.listener(move |workbench, _: &gpui::ClickEvent, window, cx| {
            cx.stop_propagation();
            if kill {
                workbench.kill_terminal(id, window, cx);
            } else {
                workbench.terminal_view.set_active(id);
                workbench.create_terminal(None, true, window, cx);
            }
        }))
    }
}

/// The Linux selection clipboard's text, `None` when empty; other platforms have no selection clipboard.
fn selection_clipboard_text(cx: &gpui::App) -> Option<String> {
    #[cfg(target_os = "linux")]
    return cx.read_from_primary().and_then(|item| item.text()).filter(|text| !text.is_empty());
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cx;
        None
    }
}

/// The profile's path, with its arguments when it has any (`_createProfileQuickPickItem`).
fn profile_description(profile: &Profile) -> String {
    let path = match profile.is_from_path {
        true => profile.path.file_name().map_or_else(|| profile.path.to_string_lossy(), |name| name.to_string_lossy()),
        false => profile.path.to_string_lossy(),
    };
    if profile.args.is_empty() {
        return path.into_owned();
    }
    let args: Vec<String> = profile.args.iter().map(|arg| if arg.contains(' ') { format!("\"{}\"", arg.replace('"', "\\\"")) } else { arg.clone() }).collect();
    format!("{path} {}", args.join(" "))
}

/// terminalActions.ts `WorkspaceFolderCwdPair`.
#[derive(Clone, Debug, PartialEq)]
struct WorkspaceFolderCwdPair {
    folder: WorkspaceFolder,
    cwd: PathBuf,
    is_absolute: bool,
    is_overridden: bool,
}

/// terminalActions.ts `shrinkWorkspaceFolderCwdPairs`: one pair per cwd, the folder's own when it is one of them, in
/// the given order.
fn shrink_workspace_folder_cwd_pairs(pairs: Vec<WorkspaceFolderCwdPair>) -> Vec<WorkspaceFolderCwdPair> {
    let mut chosen: HashMap<&Path, usize> = HashMap::new();
    for (index, pair) in pairs.iter().enumerate() {
        if !chosen.contains_key(pair.cwd.as_path()) || pair.cwd == pair.folder.fs_path() {
            chosen.insert(&pair.cwd, index);
        }
    }
    let kept: std::collections::HashSet<usize> = chosen.into_values().collect();
    pairs.into_iter().enumerate().filter(|(index, _)| kept.contains(index)).map(|(_, pair)| pair).collect()
}

