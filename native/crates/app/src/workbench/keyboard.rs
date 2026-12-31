//! Keybinding dispatch (platform/keybinding/common/abstractKeybindingService.ts `_doDispatch`): every key
//! down of the window resolves against the keybindings in the context of the focused part, before the
//! focused element sees it. Multi-chord mode, its status messages and the context keys live here too.

use std::cell::{LazyCell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use files::watcher::{Change, Watcher};
use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{App, Context, Global, KeyDownEvent, Keystroke, Subscription, Task, Window};
use serde_json::{Value, json};

use super::Workbench;
use super::search_view::SideBarView;
use crate::command_palette::MenuItem;
use crate::commands::Outcome;
use crate::editor::TextDocument;
use crate::keybindings::{self, Chord, Item, Resolution, Resolver};
use crate::system_wide_keybindings::{HotKeys, SystemWide};
use crate::workbench::editor_options::{COLUMN_SELECTION, FOLDING, MULTI_CURSOR_MODIFIER};

/// One dispatch, one snapshot, and only if a binding reads a `when` key. Most terminal input
/// has no binding: cloning all settings and visiting every workbench part would delay the PTY write.
struct DispatchContext<F>(LazyCell<crate::contextkey::KeyContext, F>);

impl<F: FnOnce() -> crate::contextkey::KeyContext> crate::contextkey::Context for DispatchContext<F> {
    fn value(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }
}

/// The keybindings and the dispatch state of `AbstractKeybindingService`.
pub struct Keybindings {
    pub(super) defaults: Vec<Item>,
    /// The rules of keybindings.json, kept to rebuild the resolver when the keyboard layout changes.
    overrides: Vec<Item>,
    /// `<user data>/User/keybindings.json`.
    pub(super) user_file: Option<PathBuf>,
    watcher: Option<Watcher>,
    reload: Option<Task<()>>,
    pub resolver: Resolver,
    /// Counts the resolver's rebuilds, so the Keyboard Shortcuts editor knows its rows are stale.
    pub(super) generation: u64,
    /// Chords pressed so far in multi-chord mode, with their labels.
    chords: Vec<(Chord, String)>,
    chord_checker: Option<Task<()>>,
    repeat: Option<Repeat>,
    /// The app's system-wide keybindings once this window started them (`AppSystemWide`), its own until then.
    system_wide: Rc<RefCell<SystemWide>>,
    pub(super) system_wide_owner: u64,
    /// `_logging`, toggled by Toggle Keyboard Shortcuts Troubleshooting.
    pub(super) logging: bool,
    /// `_currentlyDispatchingCommandId`: the command a keybinding runs, while it runs.
    dispatching: Option<String>,
    hold_mode: Option<HoldMode>,
    /// `_currentSingleModifier`: the modifier pressed alone once, waiting 300 ms for its second press.
    single_modifier: Option<&'static str>,
    single_modifier_clear: Option<Task<()>>,
}

/// abstractKeybindingService.ts `_repeat`. Check the deadline when resolving, even if a busy window runs timers late.
struct Repeat {
    prefix: Vec<Chord>,
    modifiers: [bool; 4],
    end: Instant,
}

/// keybindingService.ts `_keybindingHoldMode`: what to run when the held key goes up or the window loses focus.
struct HoldMode {
    release: fn(&mut Workbench),
    _blur: Subscription,
}

impl Default for Keybindings {
    fn default() -> Self {
        static NEXT_OWNER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let system_wide_owner = NEXT_OWNER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Keybindings { defaults: Vec::new(), overrides: Vec::new(), user_file: None, watcher: None, reload: None, resolver: Resolver::new(Vec::new(), Vec::new()), generation: 0, chords: Vec::new(), chord_checker: None, repeat: None, system_wide: Rc::default(), system_wide_owner, logging: false, dispatching: None, hold_mode: None, single_modifier: None, single_modifier_clear: None }
    }
}

/// The keys of `Workbench::view_when_context`: the workspace and trust keys over the borrowed keys extensions set.
pub(in crate::workbench) struct ViewWhenContext<'a> {
    workspace: [(&'static str, Value); 7],
    extension: &'a HashMap<String, Value>,
}

impl crate::contextkey::Context for ViewWhenContext<'_> {
    fn value(&self, key: &str) -> Option<&Value> {
        self.workspace.iter().find(|(name, _)| *name == key).map(|(_, value)| value).or_else(|| self.extension.get(key))
    }
}

// The `key_context` builds of this thread, which a test counts per render.
#[cfg(test)]
thread_local! {
    pub(crate) static KEY_CONTEXT_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Workbench {
    /// Sets the default and user keybindings.
    pub fn load_keybindings(&mut self, defaults: Vec<Item>, user_file: PathBuf) {
        self.keybindings.user_file = Some(user_file.clone());
        self.set_default_keybindings(defaults);
        let menu = std::mem::take(&mut self.quick_access.menu);
        self.set_command_palette_menu(menu);
        self.set_user_keybindings(keybindings::user_keybindings(&user_file));
    }

    /// Reloads the user's keybindings.json when it changes on disk. Apart from `load_keybindings`: the watcher's
    /// thread wakes the window from outside the test scheduler.
    pub fn start_keybindings_watcher(&mut self, cx: &mut Context<Self>) {
        let (sender, mut receiver) = mpsc::unbounded::<Vec<Change>>();
        let watcher = match Watcher::new(move |changes| drop(sender.unbounded_send(changes))) {
            Ok(watcher) => watcher,
            Err(error) => return eprintln!("[Keybindings] {error}"),
        };
        watcher.on_error(self.watch_errors.clone());
        self.keybindings.watcher = Some(watcher);
        self.watch_user_keybindings();
        cx.spawn(async move |workbench, cx| {
            while let Some(changes) = receiver.next().await {
                if workbench.update(cx, |workbench, cx| workbench.user_keybindings_changed(&changes, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// keybindingService.ts `UserKeybindings.watch`: the folder of the profile's keybindings.json, which may not exist
    /// yet; a profile switch watches the new one.
    pub(super) fn watch_user_keybindings(&mut self) {
        let (Some(watcher), Some(user_file)) = (self.keybindings.watcher.as_mut(), &self.keybindings.user_file) else { return };
        watcher.unwatch(0);
        let folder = user_file.parent().expect("keybindings.json has a folder");
        if let Err(error) = watcher.watch(0, folder, false, &[]) {
            eprintln!("[Keybindings] {}: {error}", folder.display());
        }
    }

    /// `reloadConfigurationScheduler`: a change of the file reads it again 50 ms after the last one.
    fn user_keybindings_changed(&mut self, changes: &[Change], cx: &mut Context<Self>) {
        let Some(user_file) = self.keybindings.user_file.clone() else { return };
        if !changes.iter().any(|change| change.path == user_file) {
            return;
        }
        self.keybindings.reload = Some(cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(Duration::from_millis(50)).await;
            let overrides = keybindings::user_keybindings(&user_file);
            let _ = workbench.update(cx, |workbench, cx| {
                workbench.set_user_keybindings(overrides);
                cx.notify();
            });
        }));
    }

    /// The keybindings the core and extensions contribute; `set_user_keybindings` puts them in the resolver.
    pub fn set_default_keybindings(&mut self, defaults: Vec<Item>) {
        self.keybindings.defaults = self.with_user_keybindings_resource(defaults);
    }

    /// The default rules with the reference profile's `resource ==` clauses naming the port's keybindings.json.
    pub(super) fn with_user_keybindings_resource(&self, mut defaults: Vec<Item>) -> Vec<Item> {
        let resource = self.keybindings.user_file.as_ref().map(|file| crate::editor::uri_string(files::user_data::SCHEME, file)).unwrap_or_default();
        for item in &mut defaults {
            if keybindings::with_keybindings_resource(&mut item.when, &resource) {
                item.when_text = None;
            }
        }
        defaults
    }

    /// The Command Palette's items, whose `resource ==` clauses of the reference's profile name the port's
    /// keybindings.json once it is known (`with_keybindings_resource`).
    pub fn set_command_palette_menu(&mut self, mut menu: Vec<MenuItem>) {
        if let Some(file) = &self.keybindings.user_file {
            let resource = crate::editor::uri_string(files::user_data::SCHEME, file);
            for item in &mut menu {
                keybindings::with_keybindings_resource(&mut item.when, &resource);
                keybindings::with_keybindings_resource(&mut item.precondition, &resource);
            }
        }
        self.quick_access.menu = menu;
    }

    /// Rebuilds the resolver over the defaults and the user's keybindings, and syncs the system-wide ones.
    pub(super) fn set_user_keybindings(&mut self, overrides: Vec<Item>) {
        let warnings = self.keybindings.system_wide.borrow_mut().set_window_keybindings(self.keybindings.system_wide_owner, &overrides);
        for warning in warnings {
            self.notify_warning(warning);
        }
        self.keybindings.overrides = overrides;
        self.rebuild_resolver();
    }

    fn rebuild_resolver(&mut self) {
        self.keybindings.resolver = Resolver::new(self.keybindings.defaults.clone(), self.keybindings.overrides.clone());
        self.keybindings.generation += 1;
    }

    /// nativeKeyboardLayout.ts: a new keyboard mapper when the input source or `keyboard.dispatch` and
    /// `keyboard.mapAltGrToCtrlAlt` change, and the keybindings resolved again on it.
    pub fn refresh_keyboard_mapper(&mut self) {
        let setting = |key| self.settings.lock().unwrap().get_value(Some(key), &Default::default());
        let dispatch_key_code = setting("keyboard.dispatch") == Some(json!("keyCode"));
        let map_alt_gr_to_ctrl_alt = setting("keyboard.mapAltGrToCtrlAlt") == Some(json!(true));
        if crate::keyboard_mapper::refresh(dispatch_key_code, map_alt_gr_to_ctrl_alt) {
            self.rebuild_resolver();
        }
    }

    /// Registers this window's system-wide keybindings into the app-wide union and runs pressed commands on the
    /// most recently active window that registered the accelerator (`globalKeybindingsMainService.ts`).
    pub fn start_system_wide_keybindings(&mut self, cx: &mut Context<Self>) {
        let owner = self.keybindings.system_wide_owner;
        if let Some(shared) = cx.try_global::<AppSystemWide>().map(|app| app.0.clone()) {
            let warnings = shared.borrow_mut().set_window_keybindings(owner, &self.keybindings.overrides);
            self.keybindings.system_wide = shared.clone();
            let release_shared = shared;
            cx.on_release(move |_, _| {
                release_shared.borrow_mut().remove_window(owner);
            })
            .detach();
            for warning in warnings {
                self.notify_warning(warning);
            }
            return;
        }
        let (sender, mut presses) = mpsc::unbounded();
        let warning = self.keybindings.system_wide.borrow_mut().start(HotKeys::new(sender));
        if let Some(warning) = warning {
            self.notify_warning(warning);
        }
        let shared = self.keybindings.system_wide.clone();
        cx.set_global(AppSystemWide(shared.clone()));
        let release_shared = shared.clone();
        cx.on_release(move |_, _| {
            release_shared.borrow_mut().remove_window(owner);
        })
        .detach();
        // The app's task, not this window's: the registrations outlive the window that made them.
        cx.spawn(async move |_, cx| {
            while let Some(id) = presses.next().await {
                cx.update(|cx| run_system_wide_press(&shared, id, cx));
            }
        })
        .detach();
    }

    pub(super) fn system_wide_window_activated(&self) {
        self.keybindings.system_wide.borrow_mut().note_window_activated(self.keybindings.system_wide_owner);
    }

    /// keybindingService.ts `endKeybindingRepeatOnInput`: pointer down, window blur or input taken by a widget.
    pub(super) fn cancel_keybinding_repeat(&mut self) {
        self.keybindings.repeat = None;
    }

    /// GPUI reports a modifier press as a change and a lone tap as a keystroke on release. Releasing Ctrl/Cmd
    /// after a focus chord does not end the repeat, pressing a different modifier does.
    pub(super) fn repeat_modifiers_changed(&mut self, modifiers: gpui::Modifiers) {
        if let Some(repeat) = &self.keybindings.repeat
            && modifiers.modified() && repeat.modifiers != [modifiers.control, modifiers.shift, modifiers.alt, modifiers.platform]
        {
            self.cancel_keybinding_repeat();
        }
    }

    /// `softDispatch` and `_doDispatch` share resolution. Only dispatch consumes or starts a repeat.
    pub(super) fn resolve_key(&self, chord: Chord, window: &Window, cx: &App, log: &mut Vec<String>) -> (Resolution, Option<&Item>) {
        self.note_knox_focus(window, cx);
        let current: Vec<Chord> = self.keybindings.chords.iter().map(|(chord, _)| *chord).collect();
        // GPUI input boxes include fields without a scoped inputFocus key.
        let prefix = self.keybindings.repeat.as_ref()
            .filter(|repeat| repeat.modifiers == chord.modifiers() && cx.background_executor().now() < repeat.end && self.focused_input(window).is_none())
            .map(|repeat| repeat.prefix.as_slice());
        self.keybindings.resolver.resolve_logged(&DispatchContext(LazyCell::new(|| self.keybinding_context(window))), &current, chord, prefix, log)
    }

    /// `_doDispatch`: runs the command bound to the key and keeps the key from the focused element.
    pub(super) fn dispatch_key(&mut self, keystroke: &Keystroke, can_repeat: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !can_repeat {
            self.cancel_keybinding_repeat();
        }
        if self.keybindings.hold_mode.is_some() {
            // A lone modifier keystroke is that modifier's key up (see below), and every key up ends hold mode.
            if !is_lone_modifier_up(keystroke) {
                return;
            }
            self.reset_keybinding_hold_mode(cx);
        }
        let native_event = crate::keyboard_layout::current_key_event();
        // Windows has no native event to read; its layout check is one GetKeyboardLayout per key. Tests keep the
        // US key codes, as macOS tests have no native event.
        if native_event.is_some() || (keybindings::OS == keybindings::Os::Windows && cfg!(not(test))) {
            self.refresh_keyboard_mapper();
        }
        let chord = crate::keyboard_mapper::event_chord(keystroke);
        if self.keybindings.logging {
            let m = &keystroke.modifiers;
            let modifiers: Vec<&str> = [(m.control, "ctrl"), (m.shift, "shift"), (m.alt, "alt"), (m.platform, "meta")].into_iter().filter(|(on, _)| *on).map(|(_, name)| name).collect();
            let code = native_event.map_or("", |event| event.code);
            let key_code = crate::keybindings::key_codes::EVENT_KEY_CODES[chord.key];
            self.log_keybinding(&format!("/ Received  keydown event - modifiers: [{}], code: {code}, keyCode: {key_code}, key: {}", modifiers.join(","), keystroke.key));
            self.log_keybinding(&format!("| Converted keydown event - modifiers: [{}], code: {code}, keyCode: {} ('{}')", modifiers.join(","), chord.key, crate::keybindings::key_codes::KEY_CODES[chord.key].0));
        }
        // isKeyInComposition: the IME owns the keys while it composes.
        if self.marked_text.is_some() || self.input_composing() || self.terminal_composing(window) || self.knox_composing(window, cx) {
            self.cancel_keybinding_repeat();
            self.log_keybinding("+ Ignoring keybinding dispatch because an IME composition is in progress.");
            return;
        }
        // The menu's own key handlers run before the window's keybindings.
        if self.menubar_key(keystroke, window, cx) || self.context_menu_key(keystroke, window, cx) || self.custom_dialog_key(keystroke, window, cx) || self.update_modal_key(keystroke, window, cx) || self.accessible_view_key(keystroke, window, cx) || self.appearance_editor_key(keystroke, window, cx) || self.icon_select_box_key(keystroke, window, cx) || self.update_tooltip_key(keystroke, window, cx) || self.breadcrumbs_picker_key(keystroke, window, cx) {
            self.cancel_keybinding_repeat();
            cx.stop_propagation();
            return;
        }
        self.find_input_key_down(keystroke, window, cx);
        if self.find_input_keeps_arrow(keystroke, window) {
            self.cancel_keybinding_repeat();
            return;
        }
        // `_doDispatch`: a key with no US key code (Ctrl+§ on an ISO Mac) still dispatches by its scan code.
        if chord.is_modifier_key() && chord.dispatch().is_none() {
            if !is_modifier_name(keystroke) {
                self.cancel_keybinding_repeat();
            }
            // XKB names composed and non-US characters by keysym (aacute, numerosign).
            // Only plain text and Shift belong to the terminal's unknown-key fallback.
            if !is_modifier_name(keystroke)
                && self.keybindings.chords.is_empty()
                && (!cfg!(target_os = "linux") || keystroke.modifiers.is_subset_of(&gpui::Modifiers::shift()))
                && self.terminal_key(keystroke, &Resolution::NoMatchingKb, window, cx)
            {
                cx.stop_propagation();
                return;
            }
            self.log_keybinding("\\ Keyboard event cannot be dispatched in keydown phase.");
            if is_lone_modifier_up(keystroke) {
                if keystroke.key == "alt" {
                    self.menubar_alt_released(window, cx);
                }
                self.single_modifier_dispatch(chord, window, cx);
            }
            return;
        }
        let in_chord_mode = !self.keybindings.chords.is_empty();
        if !in_chord_mode && self.knox_takes_key(keystroke, window, cx) {
            self.cancel_keybinding_repeat();
            if !self.hovers.stays_on_key_down() {
                self.hide_hover_on_key_down(window, cx);
            }
            return;
        }
        let mut log = Vec::new();
        let (resolution, winner) = self.resolve_key(chord, window, cx, &mut log);
        let repeats = can_repeat && winner.is_some_and(|item| item.repeat.is_some() && item.chords.len() > 1) && matches!(resolution, Resolution::KbFound { .. });
        let previous = self.keybindings.repeat.take();
        for line in &log {
            self.log_keybinding(line);
        }
        if !in_chord_mode && self.keybindings_editor_record_key(chord, &resolution, window, cx) {
            cx.stop_propagation();
            return;
        }
        if self.modal_blocks_command(&resolution, window) {
            cx.stop_propagation();
            return;
        }
        if !in_chord_mode && self.terminal_key(keystroke, &resolution, window, cx) {
            cx.stop_propagation();
            return;
        }
        // The list's own keydown listener runs before the window's keybindings.
        if !in_chord_mode && self.list_type_navigation(keystroke, resolution == Resolution::NoMatchingKb, window, cx) {
            cx.stop_propagation();
            return;
        }
        if self.editor_focus.is_focused(window) {
            self.content_hover_key_down(&resolution, cx);
            self.debug_hover_key_down(window, cx);
        }
        if keystroke.key == "escape" && self.debug_hover_focus.contains_focused(window, cx) {
            self.debug_hover_escape(window, cx);
            cx.stop_propagation();
            return;
        }
        // contentHoverWidgetWrapper.ts: the widget's own keydown listener hides it on Escape.
        if keystroke.key == "escape" && self.content_hover_focused(window) {
            self.hide_content_hover(cx);
        }
        if self.content_hover_stop_key_down(keystroke, window, cx) || self.workbench_hover_key_down(keystroke, window, cx) {
            cx.stop_propagation();
            return;
        }
        // Start before execute_command, which may await extension activation. A click meanwhile must end it.
        if repeats {
            let prefix = match previous {
                Some(repeat) => repeat.prefix,
                None => self.keybindings.chords.iter().map(|(chord, _)| *chord).collect(),
            };
            self.keybindings.repeat = Some(Repeat { prefix, modifiers: chord.modifiers(), end: cx.background_executor().now() + Duration::from_secs(1) });
        }
        // hoverService.ts `_keyDown` with hideOnKeyDown, which every workbench hover delegate sets; a sticky hover
        // registers no key listener; QuickInputHoverDelegate turns hideOnKeyDown off.
        if self.finish_dispatch(resolution, chord, in_chord_mode, window, cx) {
            return;
        }
        // menubar.ts's window keydown listener: Alt+mnemonic opens its menu unless a keybinding took the key.
        if self.menubar_mnemonic_key(keystroke, window, cx) {
            cx.stop_propagation();
            return;
        }
        if !self.hovers.stays_on_key_down() {
            self.hide_hover_on_key_down(window, cx);
        }
    }

    /// The end of `_doDispatch`: enters or continues multi-chord mode, runs the command found, or leaves multi-chord
    /// mode when nothing is bound to the sequence; false when the key does none of these.
    fn finish_dispatch(&mut self, resolution: Resolution, chord: Chord, in_chord_mode: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match resolution {
            Resolution::MoreChordsNeeded => {
                cx.stop_propagation();
                self.expect_another_chord(chord, window, cx);
                self.log_keybinding(if in_chord_mode { "+ Continuing multi-chord mode..." } else { "+ Entering multi-chord mode..." });
            }
            // coreCommands.ts: the command acts on the code editor with the focus. In an input the port draws itself the key
            // is the input's own, where the command would act on the active editor.
            Resolution::KbFound { command, .. } if !in_chord_mode && is_text_command(&command) && self.focused_input(window).is_some() => {
                self.log_keybinding(&format!("+ Leaving {command} to the focused input."));
                return false;
            }
            Resolution::KbFound { command, args, bubble } if !command.is_empty() => {
                if in_chord_mode {
                    self.leave_chord_mode(cx);
                }
                if !bubble {
                    cx.stop_propagation();
                }
                self.log_keybinding(&format!("+ Invoking command {command}."));
                self.keybindings.dispatching = Some(command.clone());
                let outcome = self.execute_command(&command, args.into_iter().collect(), window, cx);
                self.keybindings.dispatching = None;
                report_failure(outcome, cx);
            }
            // Nothing bound, or bound to no command: only a chord sequence in progress ends with a message.
            _ if in_chord_mode => {
                let mode = if resolution == Resolution::NoMatchingKb { "multi-chord mode" } else { "chord mode" };
                self.log_keybinding(&format!("+ Leaving {mode}: Nothing bound to \"{}, {}\".", self.chord_labels(), chord.label()));
                let message = crate::nls::localize_args("vs/platform/keybinding/common/abstractKeybindingService#missing.chord", "The key combination ({0}, {1}) is not a command.", &[&self.chord_labels(), &chord.label()]);
                self.show_status(message, Duration::from_secs(10), window, cx);
                self.leave_chord_mode(cx);
                cx.stop_propagation();
            }
            _ => return false,
        }
        true
    }

    /// `_singleModifierDispatch` of a modifier key going up: the second press of the same modifier within 300 ms
    /// dispatches its single modifier chord (`shift shift`).
    fn single_modifier_dispatch(&mut self, chord: Chord, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modifier) = chord.single_modifier_dispatch() else { return };
        let current = self.keybindings.single_modifier.take();
        self.keybindings.single_modifier_clear = None;
        let Some(current) = current else {
            self.log_keybinding(&format!("+ Storing single modifier for possible chord {modifier}."));
            self.keybindings.single_modifier = Some(modifier);
            self.keybindings.single_modifier_clear = Some(cx.spawn(async move |workbench, cx| {
                cx.background_executor().timer(Duration::from_millis(300)).await;
                let _ = workbench.update(cx, |workbench, _| {
                    workbench.log_keybinding("+ Clearing single modifier due to 300ms elapsed.");
                    workbench.keybindings.single_modifier = None;
                });
            }));
            return;
        };
        if modifier != current {
            self.log_keybinding(&format!("+ Clearing single modifier due to modifier mismatch: {current} {modifier}"));
            return;
        }
        self.cancel_keybinding_repeat();
        self.log_keybinding(&format!("/ Dispatching single modifier chord {modifier} {modifier}"));
        let in_chord_mode = !self.keybindings.chords.is_empty();
        let mut log = Vec::new();
        let resolution = self.keybindings.resolver.resolve_dispatch(&self.keybinding_context(window), &[modifier.to_string(), modifier.to_string()], &mut log);
        for line in &log {
            self.log_keybinding(line);
        }
        self.finish_dispatch(resolution, chord, in_chord_mode, window, cx);
        // The keystroke is also the modifier's release, which the elements' `on_modifiers_changed` must still see:
        // upstream's key up listener only prevents the default.
        cx.propagate();
    }

    /// `_singleModifierDispatch` of any other key going up: a modifier waiting for its second press is dropped.
    /// `_ignoreSingleModifiers` has no port: GPUI sends no lone modifier keystroke for a modifier held while another
    /// key went down, so there is no release to ignore.
    fn single_modifier_key_up(&mut self, keystroke: &Keystroke) {
        // The modifier keys themselves come as the keystrokes of `single_modifier_dispatch`.
        if is_lone_modifier_up(keystroke) {
            return;
        }
        if self.keybindings.single_modifier.take().is_some() {
            self.log_keybinding("+ Clearing single modifier due to other key up.");
        }
        self.keybindings.single_modifier_clear = None;
    }

    /// The browser's default action for Tab, after every element's keydown listener let it through.
    pub(super) fn tab_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.key != "tab" || keystroke.modifiers.control || keystroke.modifiers.platform || keystroke.modifiers.alt {
            return;
        }
        if self.move_tab_focus(keystroke.modifiers.shift, window, cx) {
            cx.stop_propagation();
            if !self.hovers.is_sticky() {
                self.dismiss_hover(cx);
                self.hover_focused_action_item(window, cx);
            }
        }
    }

    /// keybindingService.ts `enableKeybindingHoldMode`: while the key that runs `command` stays down, key downs are
    /// ignored; its key up or the window losing focus runs `release`. False when no keybinding runs `command`.
    pub(super) fn enable_keybinding_hold_mode(&mut self, command: &str, release: fn(&mut Workbench), window: &mut Window, cx: &mut Context<Self>) -> bool {
        // shortcut: the key up reaches the workbench only through a focused element, so without one there is no hold mode;
        // a window-level key up listener would lift that.
        if self.keybindings.dispatching.as_deref() != Some(command) || window.focused(cx).is_none() {
            return false;
        }
        let blur = cx.observe_window_activation(window, |workbench, window, cx| {
            if !window.is_window_active() {
                workbench.reset_keybinding_hold_mode(cx);
            }
        });
        self.keybindings.hold_mode = Some(HoldMode { release, _blur: blur });
        self.log_keybinding(&format!("+ Enabled hold-mode for {command}."));
        true
    }

    /// keybindingService.ts's window `KEY_UP` listener.
    pub(super) fn key_up(&mut self, event: &gpui::KeyUpEvent, window: &Window, cx: &mut Context<Self>) {
        self.reset_keybinding_hold_mode(cx);
        self.single_modifier_key_up(&event.keystroke);
        self.terminal_key_up(&event.keystroke, window, cx);
    }

    /// `_resetKeybindingHoldMode`, on every key up.
    pub(super) fn reset_keybinding_hold_mode(&mut self, cx: &mut Context<Self>) {
        if let Some(hold_mode) = self.keybindings.hold_mode.take() {
            (hold_mode.release)(self);
            cx.notify();
        }
    }

    /// abstractKeybindingService.ts `_log`: an Info line of the Window log while troubleshooting.
    fn log_keybinding(&self, line: &str) {
        if self.keybindings.logging {
            self.output.log_window(3, &format!("[KeybindingService]: {line}"));
        }
    }

    fn chord_labels(&self) -> String {
        self.keybindings.chords.iter().map(|(_, label)| label.as_str()).collect::<Vec<_>>().join(", ")
    }

    /// The status bar message of multi-chord mode, shown while it lasts.
    pub(super) fn chord_status(&self) -> Option<String> {
        match self.keybindings.chords.len() {
            0 => None,
            1 => Some(crate::nls::localize_args("vs/platform/keybinding/common/abstractKeybindingService#first.chord", "({0}) was pressed. Waiting for second key of chord...", &[&self.chord_labels()])),
            _ => Some(crate::nls::localize_args("vs/platform/keybinding/common/abstractKeybindingService#next.chord", "({0}) was pressed. Waiting for next key of chord...", &[&self.chord_labels()])),
        }
    }

    fn expect_another_chord(&mut self, chord: Chord, window: &mut Window, cx: &mut Context<Self>) {
        self.keybindings.chords.push((chord, chord.label()));
        cx.notify();
        // _scheduleLeaveChordMode: leave when the window loses focus or 5s after the last chord.
        let entered = Instant::now();
        self.keybindings.chord_checker = Some(cx.spawn_in(window, async move |workbench, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                let left = workbench.update_in(cx, |workbench, window, cx| {
                    let leave = !window.is_window_active() || entered.elapsed() > Duration::from_secs(5);
                    if leave {
                        workbench.leave_chord_mode(cx);
                    }
                    leave
                });
                if left.unwrap_or(true) {
                    return;
                }
            }
        }));
    }

    fn leave_chord_mode(&mut self, cx: &mut Context<Self>) {
        self.keybindings.chords.clear();
        // Dropping the task cancels it; it may be the task running this call, which ends right after.
        self.keybindings.chord_checker.take();
        cx.notify();
    }

    /// `INotificationService.status` with `hideAfter`: a message at the far right of the status bar's left side.
    pub(super) fn show_status(&mut self, message: String, hide_after: Duration, window: &mut Window, cx: &mut Context<Self>) {
        let hide = cx.spawn_in(window, async move |workbench, cx| {
            cx.background_executor().timer(hide_after).await;
            let _ = workbench.update(cx, |workbench, cx| {
                workbench.status_message = None;
                cx.notify();
            });
        });
        self.status_message = Some((message, hide));
        cx.notify();
    }

    /// `key_context` with `listScrollAtBoundary`, which only keybindings read (listCommands.ts,
    /// widgetNavigationCommands.ts). A draw that read it would depend on the focused list's scroll offset, so every
    /// part that evaluates a menu's `when` drew again on each frame of an Explorer scroll.
    pub fn keybinding_context(&self, window: &Window) -> crate::contextkey::KeyContext {
        let mut context = self.key_context(window);
        self.list_scroll_context(window, &mut context);
        context
    }

    /// The workspace and trust keys of `key_context` (contextkeys.ts `WorkbenchContextKeysHandler`, workspace.contribution.ts
    /// `WorkspaceTrustContextKeys`).
    fn workspace_context(&self) -> [(&'static str, Value); 7] {
        let workspace = self.workspace();
        let state = match workspace {
            None => "empty",
            Some(workspace) if workspace.file.is_some() => "workspace",
            Some(_) => "folder",
        };
        let virtual_scheme = workspace.and_then(|workspace| workspace.virtual_location()).map_or("", |uri| uri.scheme.as_str());
        [
            ("workbenchState", json!(state)),
            ("workspaceFolderCount", json!(workspace.map_or(0, |workspace| workspace.folders.len()))),
            ("workspaceHasVirtualContent", json!(workspace.is_some_and(|workspace| workspace.has_virtual_content()))),
            ("virtualWorkspace", json!(virtual_scheme)),
            ("remoteName", json!("")),
            ("isWorkspaceTrustEnabled", json!(self.workspace_trust.enabled)),
            ("isWorkspaceTrusted", json!(self.workspace_trust.is_trusted())),
        ]
    }

    /// The context a contributed view's `when` sees (viewContainerModel.ts evaluates it against the global context key
    /// service): the keys extensions set plus the workspace and trust keys. Not `key_context`, whose focus and part keys
    /// would make every view list depend on the focused part, and which builds keys for every workbench part.
    pub(super) fn view_when_context(&self) -> ViewWhenContext<'_> {
        ViewWhenContext { workspace: self.workspace_context(), extension: &self.context_keys }
    }

    /// The context keys the keybindings' `when` clauses see: the keys extensions set, then the focused part's.
    pub fn key_context(&self, window: &Window) -> crate::contextkey::KeyContext {
        #[cfg(test)]
        KEY_CONTEXT_BUILDS.with(|builds| builds.set(builds.get() + 1));
        let mut context = crate::contextkey::KeyContext::new(self.settings.lock().unwrap().configuration.context_keys());
        context.insert("isEditContextSupported".into(), json!(crate::webview::EDIT_CONTEXT_SUPPORTED));
        context.extend(self.context_keys.clone());
        self.knox_context(window, &mut context);
        // update.ts CONTEXT_UPDATE_STATE.
        context.insert("updateState".into(), json!(self.update_state.type_name()));
        // update.ts MAJOR_MINOR_UPDATE_AVAILABLE, set while an update is ready.
        if let crate::update::State::Ready { update, .. } = &self.update_state {
            let current = crate::product::display_version();
            context.insert("majorMinorUpdateAvailable".into(), json!(super::update::is_major_minor_update(&current, &update.product_version)));
        }
        // contextkeys.ts ProductQualityContext.
        context.insert("productQualityType".into(), json!(crate::product::quality().unwrap_or_default()));
        // extensions.contribution.ts: `CONTEXT_HAS_LOCAL_SERVER` and `CONTEXT_HAS_GALLERY`; no remote or web extension
        // server, so `hasRemoteServer` and `hasWebServer` stay unset.
        context.insert("hasLocalServer".into(), json!(true));
        context.insert("hasGallery".into(), json!(self.stores.enabled().next().is_some()));
        // extensions.contribution.ts `CONTEXT_GALLERY_FILTER_CAPABILITIES` from the default manifest's filters (extensionGalleryManifestService.ts).
        context.insert("galleryFilterCapabilities".into(), json!("_Tag_ExtensionId_Category_ExtensionName_Target_Featured_SearchText_ExcludeWithFlags_"));
        // list.contribution.ts `ListContext`; listSupportsKeyboardNavigation is the deprecated name.
        for key in ["listSupportsTypeNavigation", "listSupportsKeyboardNavigation"] {
            context.insert_if_absent(key.into(), json!(true));
        }
        let editor_focused = self.editor_focus.is_focused(window);
        // The sticky lines, the hover, the find widget and the code action widget are part of the editor's DOM, so their focus is the editor's but not its text's.
        let (find_focused, replace_focused) = (self.find.find_focus.is_focused(window), self.find.replace_focus.is_focused(window));
        let button_focused = self.find.button_focus.values().any(|focus| focus.is_focused(window));
        context.insert("editorFocus".into(), json!(editor_focused || self.sticky_scroll.is_focused(window) || self.content_hover_focused(window) || self.standalone_color_picker_focus.is_focused(window) || find_focused || replace_focused || button_focused || self.rename_input_focused(window) || self.action_widget_in_editor_focused(window)));
        context.insert("editorTextFocus".into(), json!(editor_focused));
        // editorPart.ts `EditorAreaFocusContext`, which a focused webview editor sets too (webview_editor_context).
        // shortcut: only the text editor's and a webview editor's focus count, not the notebook list, tabs or breadcrumbs; follow focused_part when a binding needs them.
        context.insert("editorAreaFocus".into(), context["editorFocus"].clone());
        context.insert("textInputFocus".into(), json!(editor_focused));
        // simpleCommentEditor.ts `ctxCommentEditorFocused`.
        let comment_editor = self.editors.active().is_some_and(|editor| editor.document().scheme == super::comments::INPUT_SCHEME);
        context.insert("commentEditorFocused".into(), json!(editor_focused && comment_editor));
        // codeEditorWidget.ts `editorSimpleInput`: the comment reply editor is the port's one `isSimpleWidget` code
        // editor (simpleCommentEditor.ts).
        context.insert("editorSimpleInput".into(), json!(editor_focused && comment_editor));
        // commentThreadWidget.ts `CommentContextKeys.commentFocused`: the focus is in a thread's comments.
        context.insert("commentFocused".into(), json!(self.comments.thread_focus.is_focused(window)));
        // walkThroughPart.ts WALK_THROUGH_FOCUS: the page's content element, not one of its editors, has the focus.
        if self.playground_focused(window) {
            context.insert("interactivePlaygroundFocus".into(), json!(true));
        }
        // gettingStarted.ts `inWelcomeContext`, set in the page's scoped context: the Welcome page has the focus.
        if self.welcome_page_focused(window) {
            context.insert("inWelcome".into(), json!(true));
        }
        if editor_focused {
            // contextkeys.ts `InputFocusedContext`: the editor's textarea is an editable element.
            context.insert("inputFocus".into(), json!(true));
        }
        self.notifications_context(window, &mut context);
        self.banner_context(window, &mut context);
        self.host_context(window, &mut context);
        self.layout_context(&mut context);
        self.named_layouts_context(&mut context);
        // contextkeys.ts `TitleBarVisibleContext`: the main window's title bar is visible.
        context.insert("titleBarVisible".into(), json!(self.shows_custom_title_bar(window)));
        if let Some(alignment) = self.quick_input_alignment(window) {
            context.insert("quickInputAlignment".into(), json!(alignment));
        }
        // views.ts `FocusedViewContext` is '' while no view has focus, so `focusedView != ''` is false then.
        let focused_view = self.focused_movable_view(window);
        context.insert("focusedView".into(), json!(focused_view.unwrap_or_default()));
        // contextkeys.ts `PanelFocusContext`: the focus is in the panel part. A terminal editor shares the terminal
        // view's focus but sits in the editor part.
        let terminal_editor_focused = self.terminal_view.active_editor.is_some() && self.terminal_view.focus.is_focused(window);
        let panel_focused = self.focused_part_but_editor(focused_view, window) == Some(Some(super::part_navigation::FocusPart::Panel));
        context.insert("panelFocus".into(), json!(panel_focused && !terminal_editor_focused));
        context.insert("statusBarFocused".into(), json!(self.status_bar_focus.is_focused(window)));
        self.editor_groups_context(&mut context);
        self.auxiliary_window_context(window, &mut context);
        self.history_context(&mut context);
        context.insert("editorIsOpen".into(), json!(self.editors.active().is_some()));
        // editorPart.ts: `editorTabsVisible` is `showTabs === 'multiple'`.
        context.insert("editorTabsVisible".into(), json!(self.editor_show_tabs() == "multiple"));
        // viewDescriptorService.ts `<view id>.active`: the Changes view has no `when`, so it is always active.
        context.insert("workbench.scm.active".into(), json!(true));
        context.insert("scm.providerCount".into(), json!(self.scm.model.providers.len()));
        context.insert("dirtyWorkingCopies".into(), json!(self.editors.all_editors().any(|editor| editor.is_dirty())));
        // toggleMultiCursorModifier.ts `MultiCursorModifierContextKeyController`.
        context.insert("multiCursorModifier".into(), json!(if self.global_editor_option(&MULTI_CURSOR_MODIFIER) == "ctrlCmd" { "ctrlCmd" } else { "altKey" }));
        self.word_wrap_context(&mut context);
        self.action_widget_context(&mut context);
        self.problems_context(window, &mut context);
        self.comments_filter_context(window, &mut context);
        self.testing_filter_context(window, &mut context);
        self.view_containers_context(&mut context);
        self.refactor_preview_context(&mut context);
        self.modal_group_context(window, &mut context);
        context.extend(self.workspace_context().map(|(key, value)| (key.to_owned(), value)));
        context.insert("resourceSelectedForCompare".into(), json!(self.resource_to_compare.is_some()));
        for key in ["openFolderWorkspaceSupport", "enterMultiRootWorkspaceSupport", "emptyWorkspaceSupport"] {
            context.insert(key.into(), json!(true));
        }
        // viewDescriptorService.ts: the Explorer, Search and Extensions containers always hold their views.
        context.insert("viewContainer.workbench.view.extensions.enabled".into(), json!(true));
        for (container, view) in [("workbench.view.explorer", "workbench.explorer.fileView"), ("workbench.view.search", "workbench.view.search")] {
            context.insert(format!("viewContainer.{container}.enabled"), json!(true));
            context.insert(format!("{view}.active"), json!(true));
        }
        if let Some(index) = self.editors.active_index() {
            context.insert("activeEditorIsLastInGroup".into(), json!(index == self.editors.editors.len() - 1));
            context.insert("activeEditorIsPinned".into(), json!(self.editors.editors[index].sticky));
        }
        if let Some(editor) = self.editors.active() {
            let breadcrumbs_possible = self.breadcrumbs_possible(editor);
            context.insert("breadcrumbsPossible".into(), json!(breadcrumbs_possible));
            context.insert("breadcrumbsVisible".into(), json!(self.breadcrumbs_visible(editor)));
            context.insert("breadcrumbsActive".into(), json!(self.breadcrumbs_active(window)));
            // The merge result's path is navigable without adding outline work to key dispatch.
            context.insert("breadcrumbsHasSymbols".into(), json!(breadcrumbs_possible && self.editors.active_merge().is_none() && !self.breadcrumb_symbols(editor).is_empty()));
            let pane = match editor.document().scheme.as_str() {
                _ if self.playground_active() => "workbench.editor.walkThroughPart",
                super::welcome_page::WALKTHROUGH_SCHEME => "gettingStartedPage",
                super::disassembly_view::DISASSEMBLY_SCHEME => "workbench.debug.disassemblyView",
                super::knox::KNOX_SCHEME => super::knox::Page::of(editor).map_or("", super::knox::Page::pane_id),
                _ if self.active_notebook_editor().is_some() => "workbench.editor.notebook",
                // editor.contribution.ts: `TextResourceEditor` shows `UntitledTextEditorInput`.
                "untitled" => "workbench.editors.textResourceEditor",
                // textfiles.ts `TEXT_FILE_EDITOR_ID`.
                _ => "workbench.editors.files.textFileEditor",
            };
            context.insert("activeEditor".into(), json!(pane));
            // contextkeys.ts `applyAvailableEditorIds`; every use reads it as a boolean, so the showing editor's id stands in for the list.
            // `getAvailableEditorIds`: none while an untitled file's contents belong to its editor (`canSwitchUntitledEditor`).
            if let Some((_, editor_id)) = self.active_editor_type().filter(|(resource, editor_id)| self.can_switch_untitled_editor(resource, editor_id)) {
                context.insert("activeEditorAvailableEditorIds".into(), json!(editor_id));
            }
            self.webview_editor_context(&mut context);
            self.insert_diff_editor_context(&mut context);
            // diffEditorEditors.ts: set on the side's editor widget focus, cleared on its blur.
            if let Some(diff) = self.editors.active_diff().filter(|diff| diff.custom.is_none()) {
                let widget_focused = context["editorFocus"] == json!(true);
                context.insert("isInDiffLeftEditor".into(), json!(widget_focused && diff.original_focused));
                context.insert("isInDiffRightEditor".into(), json!(widget_focused && !diff.original_focused));
            }
            self.insert_multi_diff_editor_context(&mut context, window);
            self.insert_merge_editor_context(&mut context, window);
            // The port opens only files, never untitled editors (editorGroupView.ts).
            context.insert("activeEditorCanRevert".into(), json!(true));
            let readonly = self.active_editor_readonly().is_some();
            context.insert("editorReadonly".into(), json!(readonly));
            context.insert("activeEditorIsReadonly".into(), json!(readonly));
            context.insert("activeEditorCanToggleReadonly".into(), json!(editor.document().scheme != "untitled"));
            context.insert("messageVisible".into(), json!(self.editor_message_visible()));
            context.insert("markersNavigationVisible".into(), json!(self.markers_navigation_visible()));
            context.insert("dirtyDiffVisible".into(), json!(self.quick_diff_visible()));
            context.insert("quickDiffDecorationCount".into(), json!(self.quick_diff_decoration_count()));
            self.goto_symbol_context(&mut context);
            self.references_peek_context(window, &mut context);
            self.hierarchy_peek_context(editor, window, &mut context);
            self.testing_peek_context(editor, &mut context);
            self.debug_hover_context(window, &mut context);
            context.insert("editorHoverVisible".into(), json!(self.content_hover_visible()));
            context.insert("editorHoverFocused".into(), json!(self.content_hover_focused(window)));
            // wordHighlighter.ts `ctxHasWordHighlights`: the editor shows word highlights.
            context.insert("hasWordHighlights".into(), json!(!editor.highlights.is_empty()));
            // debugEditorContribution.ts `CONTEXT_EXCEPTION_WIDGET_VISIBLE`: the exception widget shows in this editor.
            context.insert("exceptionWidgetVisible".into(), json!(self.debug_view.exception.as_ref().is_some_and(|widget| widget.model_uri == editor.document().uri_string())));
            self.suggest_context(&mut context);
            self.snippet_context(&mut context);
            self.tab_completion_context(&mut context);
            self.parameter_hints_context(&mut context);
            self.code_actions_context(&mut context);
            self.paste_edits_context(&mut context);
            self.commenting_context(&mut context);
            self.code_lens_context(&mut context);
            self.inline_diff_context(&mut context);
            self.standalone_color_picker_context(&mut context, window);
            self.inline_completions_context(&mut context);
            self.inlay_hints_accessibility_context(&mut context);
            self.rename_context(&mut context);
            self.format_context(&mut context);
            self.linked_editing_context(&mut context);
            context.insert("editorHasSelection".into(), json!(editor.selections.iter().any(|selection| !selection.is_empty())));
            context.insert("editorHasMultipleSelections".into(), json!(editor.selections.len() > 1));
            context.insert("selectionAnchorSet".into(), json!(editor.selection_anchor.is_some()));
            context.insert("emptyEditorHintVisible".into(), json!(self.empty_editor_hint_visible()));
            context.insert("editorTabMovesFocus".into(), json!(self.tab_focus_mode()));
            context.insert("editorColumnSelection".into(), json!(self.editor_option(editor, &COLUMN_SELECTION)));
            context.insert("foldingEnabled".into(), json!(self.editor_option(editor, &FOLDING)));
            // A custom editor diff has no code editor.
            if self.editors.active_diff().is_none_or(|diff| diff.custom.is_none()) {
                context.insert("editorLangId".into(), json!(editor.document().language_id));
            }
            // ResourceContextKey follows the editor input, not a focused comment editor in it.
            let resource = self.editors.pane_editor().expect("an active editor is in a pane").document();
            context.insert("resourceLangId".into(), json!(resource.language_id));
            self.sticky_scroll_context(window, &mut context);
            self.cancellable_operation_context(&mut context);
            // findModel.ts CONTEXT_FIND_WIDGET_VISIBLE, CONTEXT_FIND_INPUT_FOCUSED, CONTEXT_REPLACE_INPUT_FOCUSED.
            context.insert("findWidgetVisible".into(), json!(self.find.controller.state.is_revealed));
            context.insert("findInputFocussed".into(), json!(find_focused));
            context.insert("replaceInputFocussed".into(), json!(replace_focused));
            if find_focused || replace_focused {
                context.insert("inputFocus".into(), json!(true));
                // contextScopedHistoryWidget.ts: the inputs are history widgets, navigable both ways.
                context.insert("historyNavigationWidgetFocus".into(), json!(true));
                context.insert("historyNavigationForwardsEnabled".into(), json!(true));
                context.insert("historyNavigationBackwardsEnabled".into(), json!(true));
            }
            context.insert("isFileSystemResource".into(), json!(crate::editor::on_disk(&resource.scheme)));
            let path = &resource.path;
            context.insert("resource".into(), json!(crate::editor::uri_string(&resource.scheme, path)));
            context.insert("resourceScheme".into(), json!(resource.scheme));
            context.insert("resourceFilename".into(), json!(path.file_name().map(|name| name.to_string_lossy()).unwrap_or_default()));
            context.insert("resourceExtname".into(), json!(path.extension().map(|ext| format!(".{}", ext.to_string_lossy())).unwrap_or_default()));
            // A notebook editor's resource keys are its notebook's (ResourceContextKey of the editor input), not a cell's.
            if let Some((scheme, path)) = self.active_notebook_resource() {
                context.insert("isFileSystemResource".into(), json!(crate::editor::on_disk(&scheme)));
                context.insert("resource".into(), json!(crate::editor::uri_string(&scheme, &path)));
                context.insert("resourceScheme".into(), json!(scheme));
                context.insert("resourceFilename".into(), json!(path.file_name().map(|name| name.to_string_lossy()).unwrap_or_default()));
                context.insert("resourceExtname".into(), json!(path.extension().map(|ext| format!(".{}", ext.to_string_lossy())).unwrap_or_default()));
                context.insert("resourceLangId".into(), json!(self.languages.guess_language(&path, "")));
                self.notebook_context(editor, editor_focused, window, &mut context);
            }
        }
        // notebookEditorServiceImpl.ts: `mostRecentReplEditor` and `interactiveWindowOpen` are global.
        if let Some(repl) = &self.host.notebooks.most_recent_repl {
            context.insert("mostRecentReplEditor".into(), json!(repl));
        }
        context.insert("interactiveWindowOpen".into(), json!(self.host.notebooks.interactive_window_open));
        self.quick_input_context(window, &mut context);
        match self.side_bar_view {
            SideBarView::Explorer => self.explorer_context(window, &mut context),
            SideBarView::Search => self.search_context(window, &mut context),
            SideBarView::Scm => {}
            SideBarView::Extensions => self.extensions_context(true, window, &mut context),
            SideBarView::Debug | SideBarView::Testing | SideBarView::Contributed(_) | SideBarView::Generated(_) => {}
        }
        if self.container_location(super::extensions_view::VIEWLET_ID) != super::layout::Part::SideBar {
            self.extensions_context(false, window, &mut context);
        }
        self.open_editors_context(window, &mut context);
        self.outline_context(window, &mut context);
        // After the side bar's keys, whose list is not focused: the notebook's cell list (notebookCellList.ts) and the breadcrumbs picker are lists.
        if self.notebook_views.list_focus.is_focused(window) || self.breadcrumbs.picker.as_ref().is_some_and(|picker| picker.focus.is_focused(window)) {
            context.insert("listFocus".into(), json!(true));
        }
        self.scm_key_context(window, &mut context);
        self.debug_context(window, &mut context);
        self.input_snippet_context(window, &mut context);
        self.testing_service_context(&mut context);
        self.testing_results_list_context(window, &mut context);
        self.testing_continuous_context(&mut context);
        self.keybindings_editor_context(window, &mut context);
        self.settings_editor_context(window, &mut context);
        self.search_editor_context(window, &mut context);
        self.output_context(window, &mut context);
        self.terminal_context(window, &mut context);
        self.task_context(&mut context);
        self.timeline_context(window, &mut context);
        self.accessibility_context(&mut context);
        context
    }

    /// `openGlobalKeybindingSettings(textual: true)`: opens keybindings.json, created with upstream's header first;
    /// with `workbench.settings.openDefaultKeybindings` the default keybindings stay in the active group and
    /// keybindings.json opens in a group added to its right.
    pub(super) fn open_keybindings_file(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let Some(file) = self.keybindings.user_file.clone() else { return Outcome::error("no keybindings.json") };
        if !file.exists() {
            let created = file.parent().map_or(Ok(()), std::fs::create_dir_all);
            if let Err(error) = created.and_then(|_| std::fs::write(&file, "// Place your key bindings in this file to override the defaults\n[\n]")) {
                return Outcome::error(format!("writing {}: {error}", file.display()));
            }
        }
        if self.setting("workbench.settings.openDefaultKeybindings") == json!(true) {
            let source = self.editors.group_ids_mru().into_iter().find(|group| *group != crate::editor::MODAL_GROUP).expect("the part has a group");
            self.activate_group(source);
            let side = self.add_group_beside(crate::editor_grid::Direction::Right);
            self.open_default_keybindings(window, cx);
            self.activate_group(side);
            self.open_file_in_active_group(files::user_data::SCHEME, file, true, window, cx);
            return Outcome::done();
        }
        self.open_preferences_file(files::user_data::SCHEME, file, window, cx);
        Outcome::done()
    }

    /// `editorService.openEditor({ resource: undefined, contents, options: { pinned: true } })` of inspectKeybindings.ts.
    pub(super) fn open_untitled_with_contents(&mut self, contents: &str, window: &mut Window, cx: &mut Context<Self>) {
        let path = (1..).map(|n| PathBuf::from(format!("Untitled-{n}"))).find(|path| self.editors.model("untitled", path).is_none()).expect("a free name");
        let document = TextDocument::untitled(&path, contents, None, &self.languages, &self.settings.lock().unwrap());
        self.leave_locked_group("untitled", &path);
        self.editors.open(document, false);
        window.focus(&self.editor_focus, cx);
        self.editors_changed(cx);
    }

    /// The `_setContext` command (extensions call it as `setContext`): `createKey(String(key), value)`.
    pub(super) fn register_context_commands(&mut self) {
        self.commands.register("workbench.action.openGlobalKeybindingsFile", |workbench, _, window, cx| workbench.open_keybindings_file(window, cx));
        self.commands.register("workbench.action.inspectKeyMappings", |workbench, _, window, cx| {
            let resolved = keybindings::dump_resolve_keybinding_debug_info(&workbench.keybindings.defaults, &workbench.keybindings.overrides);
            let mapper_info = crate::keyboard_mapper::current().map(|mapper| mapper.dump_debug_info()).or_else(|| crate::keyboard_mapper::current_windows().map(|mapper| mapper.dump_debug_info()));
            workbench.open_untitled_with_contents(&crate::keyboard_layout::dump_debug_info(mapper_info, &resolved), window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.inspectKeyMappingsJSON", |workbench, _, window, cx| {
            workbench.open_untitled_with_contents(&crate::keyboard_layout::dump_debug_info_json(), window, cx);
            Outcome::done()
        });
        self.commands.register("_setContext", |workbench, args, _, cx| {
            let mut args = args.into_iter();
            let key = match args.next() {
                Some(Value::String(key)) => key,
                Some(key) => key.to_string(),
                None => return Outcome::error("setContext needs a key"),
            };
            let value = stringify_uris(args.next().unwrap_or(Value::Null));
            // contextKeyService.ts `setValue` fires `onDidChangeContext` only for a value not `equals` the old one: menus and views with `when` clauses update.
            if workbench.context_keys.insert(key, value.clone()).as_ref() != Some(&value) {
                cx.notify();
            }
            Outcome::done()
        });
        // contextKeyService.ts `getContextKeyInfo`: the reference's RawContextKey.all() (port/tools/reference/ref-commands).
        self.commands.register("getContextKeyInfo", |_, _, _, _| Outcome::Ready(Ok(serde_json::from_str(include_str!("../contextkey/reference-context-keys.json")).expect("valid JSON"))));
        // mainThreadLogService.ts: `loggerService.setLogLevel(parseLogLevel(level))` and `logService.getLevel()`.
        self.commands.register("_extensionTests.setLogLevel", |workbench, args, _, _| {
            if let Some(level) = args.first().and_then(Value::as_str).and_then(crate::output::log_levels::parse_log_level) {
                workbench.set_log_level(level);
            }
            Outcome::done()
        });
        self.commands.register("_extensionTests.getLogLevel", |workbench, _, _, _| Outcome::Ready(Ok(Value::from(crate::output::log_level_name(workbench.output.log_level)))));
    }
}

/// The commands bound under `textInputFocus` that move the cursor, edit or scroll in the focused code editor (coreCommands.ts,
/// cursorUndo.ts, wordOperations.ts, wordPartOperations.ts, linesOperations.ts, multicursor.ts).
fn is_text_command(command: &str) -> bool {
    command.starts_with("cursor")
        || ["deleteAll", "deleteWord", "scrollLine", "scrollPage"].iter().any(|prefix| command.starts_with(prefix))
        || matches!(command, "deleteLeft" | "deleteRight" | "lineBreakInsert" | "expandLineSelection" | "cancelSelection" | "removeSecondaryCursors")
        || matches!(command, "editor.action.deleteLines" | "editor.action.transposeLetters" | "editor.action.organizeImports" | "editor.action.autoFix" | "editor.action.quickFix" | "editor.action.refactor")
}

/// GPUI reports a modifier key once, as a keystroke with no modifiers when it goes up with no other key pressed while
/// it was down.
fn is_lone_modifier_up(keystroke: &Keystroke) -> bool {
    matches!(keystroke.key.as_str(), "shift" | "control" | "alt" | "platform" | "function") && keystroke.modifiers == gpui::Modifiers::default()
}

/// contextKeyService.ts `stringifyURIs`: a context value's URIs become their `toString()`, which `in` compares.
fn stringify_uris(value: Value) -> Value {
    match value {
        Value::Object(uri) if uri.get("$mid") == Some(&json!(1)) => Value::String(crate::debug::uri_string(&Value::Object(uri))),
        Value::Object(map) => Value::Object(map.into_iter().map(|(key, value)| (key, stringify_uris(value))).collect()),
        Value::Array(items) => Value::Array(items.into_iter().map(stringify_uris).collect()),
        other => other,
    }
}

/// The system-wide keybindings every workbench window shares (`start_system_wide_keybindings`).
struct AppSystemWide(Rc<RefCell<SystemWide>>);

impl Global for AppSystemWide {}

/// globalKeybindingsMainService.ts `onTrigger`: the press runs its current binding in the most recently active
/// open workbench window that bound the accelerator.
fn run_system_wide_press(system_wide: &RefCell<SystemWide>, id: u32, cx: &mut App) {
    let windows: Vec<(u64, gpui::WindowHandle<Workbench>)> = cx
        .window_stack()
        .unwrap_or_else(|| cx.windows())
        .into_iter()
        .filter_map(|handle| handle.downcast::<Workbench>())
        .filter_map(|handle| handle.read_with(cx, |workbench, _| workbench.keybindings.system_wide_owner).ok().map(|owner| (owner, handle)))
        .collect();
    let open_owners: Vec<u64> = windows.iter().map(|(owner, _)| *owner).collect();
    let Some((target_owner, binding)) = system_wide.borrow().pressed_target(id, &open_owners) else { return };
    let Some((_, window)) = windows.into_iter().find(|(owner, _)| *owner == target_owner) else { return };
    let _ = window.update(cx, |workbench, window, cx| {
        let outcome = workbench.execute_command(&binding.command, binding.args.into_iter().collect(), window, cx);
        report_failure(outcome, cx);
    });
}

/// `notificationService.warn(err)` of a failed keybinding command; the caller holds the workbench, so the warning waits a tick.
pub(super) fn report_failure(outcome: Outcome, cx: &mut Context<Workbench>) {
    cx.spawn(async move |workbench, cx| {
        let result = match outcome {
            Outcome::Ready(result) => result,
            Outcome::Pending(pending) => pending.await.unwrap_or(Ok(Value::Null)),
        };
        if let Err(error) = result {
            let _ = workbench.update(cx, |workbench, cx| {
                workbench.notify_warning(error["message"].as_str().unwrap_or_default());
                cx.notify();
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests;

/// A keystroke GPUI names after a modifier key, pressed or released.
fn is_modifier_name(keystroke: &Keystroke) -> bool {
    matches!(keystroke.key.as_str(), "shift" | "control" | "alt" | "platform" | "function")
}
