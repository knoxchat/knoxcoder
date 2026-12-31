//! The terminal's platform text input: xterm.js `CompositionHelper` (src/browser/input/CompositionHelper.ts).
//! Linux XIM/IBus commits can arrive without a KeyDown; ordinary keys consumed by dispatch_key stop propagation,
//! so GPUI doesn't also deliver their text here. On macOS `terminal_key` leaves text-only keys to the input
//! method (`leaves_to_ime`), so typed text arrives here, and a composition is kept as the instance's preedit,
//! drawn at the cursor and written to the shell only when committed.

use std::ops::Range;

use gpui::{App, Bounds, InputHandler, Pixels, Point, UTF16Selection, WeakEntity, Window, point, px, size};

use super::{TerminalInstance, Workbench, grid};
use crate::workbench::menubar::MenubarState;

/// A focus handle can appear in several windows and follow several panes in one frame.
#[cfg(target_os = "macos")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Owner {
    window: gpui::WindowId,
    id: u32,
    generation: u64,
}

#[cfg(target_os = "macos")]
impl super::TerminalView {
    pub(super) fn ime_in_window(&self, id: u32, generation: u64, window: &Window) -> bool {
        self.ime_blur.as_ref().is_none_or(|(owner, _)| {
            owner.id != id || owner.generation != generation || owner.window == window.window_handle().window_id()
        })
    }
}

#[cfg(target_os = "macos")]
impl Owner {
    fn blur(self, workbench: &mut Workbench, cx: &mut gpui::Context<Workbench>) {
        let view = &mut workbench.terminal_view;
        // GPUI can retain the focus id after the focused pane leaves the rendered focus path.
        // The subscription belongs to a specific window, terminal and session.
        if view.ime_blur.as_ref().is_none_or(|(owner, _)| *owner != self) {
            return;
        }
        view.ime_blur = None;
        if let Some(instance) = view.instance_mut(self.id) && instance.ime_generation == self.generation {
            let composing = instance.preedit.is_some();
            instance.reset_ime();
            if composing {
                workbench.notify_terminal_parts(self.id, cx);
            }
        }
    }
}

/// A pane is not an editable document. Do not expose scrollback, shell input
/// (which could be a password), or the contents of the editor behind it.
pub(super) struct TerminalIme {
    workbench: WeakEntity<Workbench>,
    id: u32,
    #[cfg(target_os = "macos")]
    generation: u64,
    caret: Bounds<Pixels>,
}

impl TerminalIme {
    pub(super) fn new(workbench: WeakEntity<Workbench>, instance: &TerminalInstance, bounds: Bounds<Pixels>) -> Self {
        let term = &instance.term;
        let cursor = term.cursor().point;
        let col = cursor.column.0.min(term.columns().saturating_sub(1));
        let row = (cursor.line.0 + term.display_offset() as i32).clamp(0, term.screen_lines().saturating_sub(1) as i32);
        let (width, height) = instance.cell_size;
        let origin = grid::grid_origin(bounds, instance) + point(px(col as f32 * width), px(row as f32 * height));
        Self {
            workbench,
            id: instance.id,
            #[cfg(target_os = "macos")]
            generation: instance.ime_generation,
            caret: Bounds::new(origin, size(px(width), px(height))),
        }
    }

    fn current(&self, instance: &TerminalInstance) -> bool {
        #[cfg(target_os = "macos")]
        return self.generation == instance.ime_generation;
        #[cfg(not(target_os = "macos"))]
        return self.id == instance.id;
    }

    // Both panel splits and editor terminals share a FocusHandle. Re-check the
    // exact recipient at commit time, even between a focus change and repaint.
    fn focused(&self, workbench: &Workbench, window: &Window) -> bool {
        let view = &workbench.terminal_view;
        window.is_window_active()
            && view.focus.is_focused(window)
            && view.active_instance_id() == Some(self.id)
            && (if view.active_editor.is_some() { workbench.active_terminal_editor() == Some(self.id) } else { workbench.terminal_view_visible() })
            && workbench.dialogs.is_empty()
            && !workbench.update_modal_shown()
            && workbench.context_menu.is_none()
            && workbench.menubar_focus.state < MenubarState::Focused
            && workbench.quick_inputs.current().is_none()
            && !workbench.action_widget_visible()
            && !workbench.modal_group_open()
            && workbench.marked_text.is_none()
            && !workbench.input_composing()
            && workbench.chord_status().is_none()
            && window.pending_input().is_none()
    }
}

// Reject the whole commit rather than joining fragments across a line break.
// Only the key and explicit paste paths may send controls to the shell.
// A commit replaces nothing, or exactly the text being composed (insertText: over the marked range).
fn printable_insert(range: Option<Range<usize>>, text: &str, marked: Option<Range<usize>>) -> bool {
    range.is_none_or(|range| range == (0..0) || Some(&range) == marked.as_ref())
        && !text.is_empty()
        && !text.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
}

fn marked_range(preedit: Option<&str>) -> Option<Range<usize>> {
    preedit.map(|text| 0..text.encode_utf16().count())
}

/// macOS: a key that only types text, which the input method turns into `insertText:` or `setMarkedText:`, as
/// xterm.js takes typed text from its textarea's input events rather than from keydown.
#[cfg(target_os = "macos")]
pub(super) fn leaves_to_ime(keystroke: &gpui::Keystroke, mac_option_is_meta: bool) -> bool {
    let m = &keystroke.modifiers;
    !m.control && !m.platform && !m.function
        && (!m.alt || crate::terminal::keys::is_third_level_shift(keystroke, mac_option_is_meta))
        && keystroke.key_char.as_deref().is_some_and(|text| !text.is_empty() && !text.chars().any(char::is_control))
}

impl InputHandler for TerminalIme {
    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, window: &mut Window, cx: &mut App) {
        let _ = self.workbench.update(cx, |workbench, cx| {
            #[cfg(target_os = "macos")]
            if !workbench.terminal_view.ime_in_window(self.id, self.generation, window) {
                return;
            }
            let focused = self.focused(workbench, window);
            let Some(instance) = workbench.terminal_view.instance_mut(self.id) else { return };
            if !self.current(instance) {
                return;
            }
            // insertText: ends the marked text even if the insertion is refused.
            let marked = marked_range(instance.preedit());
            #[cfg(target_os = "macos")]
            let had_preedit = instance.preedit.take().is_some();
            if !focused || instance.waiting_on_exit || instance.exit_code.is_some() || !printable_insert(range, text, marked) {
                #[cfg(target_os = "macos")]
                if had_preedit {
                    workbench.notify_terminal_parts(self.id, cx);
                }
                return;
            }
            instance.input(text);
            workbench.terminal_view.cursor_blink_off = false;
            workbench.terminal_did_type(self.id, text);
            workbench.sync_terminals_to_host();
            #[cfg(target_os = "macos")]
            workbench.notify_terminal_parts(self.id, cx);
            #[cfg(target_os = "linux")]
            cx.notify();
        });
    }

    // Preedit can be changed or cancelled; bytes already written to the PTY cannot. So on macOS it stays on the
    // instance until a commit. Linux keeps commit-only input.
    #[cfg_attr(not(target_os = "macos"), allow(unused_variables, reason = "Linux keeps commit-only input: the marked text is not stored"))]
    fn replace_and_mark_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, _: Option<Range<usize>>, window: &mut Window, cx: &mut App) {
        #[cfg(target_os = "macos")]
        let _ = self.workbench.update(cx, |workbench, cx| {
            if !self.focused(workbench, window) || !workbench.terminal_view.ime_in_window(self.id, self.generation, window) {
                return;
            }
            let Some(instance) = workbench.terminal_view.instance_mut(self.id) else { return };
            if !self.current(instance) || instance.waiting_on_exit || instance.exit_code.is_some() {
                return;
            }
            instance.preedit = printable_insert(range, text, marked_range(instance.preedit())).then(|| text.to_owned());
            // The old pane may never draw unfocused. Keep one listener for this session across updates and repaints.
            let composing = instance.preedit.is_some();
            let view = &mut workbench.terminal_view;
            let owner = Owner { window: window.window_handle().window_id(), id: self.id, generation: self.generation };
            if composing && view.ime_blur.as_ref().is_none_or(|(current, _)| *current != owner) {
                let blur = cx.on_blur(&view.focus, window, move |workbench, _, cx| owner.blur(workbench, cx));
                // GPUI delivers focus-path changes after drawing. Deactivation can be followed by reactivation before then.
                let activation = cx.observe_window_activation(window, move |workbench, window, cx| {
                    if !window.is_window_active() {
                        owner.blur(workbench, cx);
                    }
                });
                view.ime_blur = Some((owner, [blur, activation]));
            }
            workbench.notify_terminal_parts(self.id, cx);
        });
    }

    #[cfg(target_os = "linux")]
    fn unmark_text(&mut self, _: &mut Window, _: &mut App) {}

    /// NSTextInputClient `unmarkText` accepts the marked text as if inserted.
    #[cfg(target_os = "macos")]
    fn unmark_text(&mut self, window: &mut Window, cx: &mut App) {
        let preedit = self.workbench.update(cx, |workbench, _| {
            if !workbench.terminal_view.ime_in_window(self.id, self.generation, window) {
                return None;
            }
            workbench.terminal_view.instance_mut(self.id).filter(|instance| self.current(instance)).and_then(|instance| instance.preedit.take())
        });
        if let Ok(Some(text)) = preedit {
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn marked_text_range(&mut self, window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        #[cfg(target_os = "macos")]
        {
            let workbench = self.workbench.upgrade()?;
            let view = &workbench.read(cx).terminal_view;
            if !view.ime_in_window(self.id, self.generation, window) {
                return None;
            }
            let instance = view.instance(self.id).filter(|instance| self.current(instance))?;
            return marked_range(instance.preedit());
        }
        #[cfg(target_os = "linux")]
        {
            let _ = (window, cx);
            None
        }
    }

    /// A key that ends a composition goes on to the terminal once the input method has committed it: an Enter runs
    /// the line and an Escape is sent, as VS Code 1.151.0 does on macOS (measured with Korean 2-Set and Vietnamese
    /// Telex: `한\e\r`). xterm.js's `CompositionHelper.keydown` finalizes the composition and lets the key go on "so
    /// that the composition is sent before the command is executed".
    #[cfg(target_os = "macos")]
    fn dispatches_key_ending_composition(&mut self, _: &gpui::Keystroke, window: &mut Window, cx: &mut App) -> bool {
        self.workbench.upgrade().is_some_and(|entity| {
            let workbench = entity.read(cx);
            self.focused(workbench, window) && workbench.terminal_view.ime_in_window(self.id, self.generation, window)
                && workbench.terminal_view.instance(self.id).is_some_and(|instance| self.current(instance))
        })
    }

    /// A held key repeats in a terminal (vim, less) rather than opening the accent menu.
    #[cfg(target_os = "macos")]
    fn apple_press_and_hold_enabled(&mut self) -> bool {
        false
    }

    fn text_for_range(&mut self, _: Range<usize>, _: &mut Option<Range<usize>>, _: &mut Window, _: &mut App) -> Option<String> {
        None
    }

    /// The caret sits at the end of the text being composed, as in xterm.js's textarea.
    fn selected_text_range(&mut self, _: bool, window: &mut Window, cx: &mut App) -> Option<UTF16Selection> {
        let end = self.marked_text_range(window, cx).map_or(0, |range| range.end);
        Some(UTF16Selection { range: end..end, reversed: false })
    }

    fn bounds_for_range(&mut self, _: Range<usize>, _: &mut Window, _: &mut App) -> Option<Bounds<Pixels>> {
        Some(self.caret)
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut App) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::Path;
    use std::rc::Rc;

    use super::*;
    use crate::terminal::ShellLaunchConfig;
    use crate::workbench::terminal_editor::EditorTarget;
    #[cfg(target_os = "macos")]
    use crate::workbench::terminal_view::TerminalLocation;

    #[test]
    fn committed_text_is_a_single_printable_insertion() {
        for text in ["Привет, Ёж!", "ёЁ №", "abc", "е\u{308}", "こんにちは", "🙂"] {
            assert!(printable_insert(None, text, None));
            assert!(printable_insert(Some(0..0), text, None));
        }
        for text in ["", "\r", "\n", "команда\r\n", "a\tb", "x\0", "\x1b[A", "\u{85}", "\u{2028}", "\u{2029}"] {
            assert!(!printable_insert(None, text, None));
        }
        assert!(!printable_insert(Some(0..1), "ё", None));
        assert!(!printable_insert(Some(1..1), "ё", None));
        assert!(printable_insert(Some(0..1), "ấ", Some(0..1)), "AppKit commits over the marked range");
        assert!(!printable_insert(Some(0..2), "ấ", Some(0..1)));
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn linux_terminal_ime_commits_only_to_its_focused_pane(cx: &mut gpui::TestAppContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root, None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(1024.), px(768.)));
        let received = Rc::new(RefCell::new(Vec::new()));
        let (mut first, mut second) = workbench.update_in(cx, |workbench, window, cx| {
            let mut add = |parent| {
                let launch = ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
                let id = workbench.add_terminal(launch, parent, window, cx);
                let instance = workbench.terminal_view.instance_mut(id).unwrap();
                let sink = received.clone();
                instance.process_input = Some(Box::new(move |text| sink.borrow_mut().push((id, text.to_owned()))));
                TerminalIme::new(cx.weak_entity(), instance, Bounds::default())
            };
            let first = add(None);
            let second = add(Some(first.id));
            workbench.show_terminal_tab(window, cx);
            (first, second)
        });
        cx.run_until_parked();

        cx.update(|window, cx| {
            first.replace_text_in_range(None, "inactive split", window, cx);
            second.replace_and_mark_text_in_range(None, "Пред", None, window, cx);
            second.unmark_text(window, cx);
            second.replace_text_in_range(None, "команда\n", window, cx);
            assert!(second.text_for_range(0..9, &mut None, window, cx).is_none());
            assert!(received.borrow().is_empty());
            second.replace_text_in_range(None, "Привет, Ёж!", window, cx);
        });
        assert_eq!(*received.borrow(), [(second.id, "Привет, Ёж!".to_string())]);
        received.borrow_mut().clear();

        workbench.update_in(cx, |workbench, window, cx| workbench.move_terminal_to_editor(first.id, EditorTarget::Active, window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            second.replace_text_in_range(None, "old panel", window, cx);
            first.replace_text_in_range(None, "№1", window, cx);
        });
        assert_eq!(*received.borrow(), [(first.id, "№1".to_string())]);
        received.borrow_mut().clear();

        cx.update(|window, cx| {
            workbench.update(cx, |workbench, _| workbench.menubar_focus.state = MenubarState::Open);
            first.replace_text_in_range(None, "menu", window, cx);
            assert!(received.borrow().is_empty(), "a menu owns the keyboard");
            workbench.update(cx, |workbench, _| workbench.menubar_focus.state = MenubarState::Visible);
            // A terminal editor redirects editor_focus to its own pane on repaint.
            // Blur and deliver a queued commit before that pane can repaint.
            window.blur(cx);
            assert!(!workbench.read(cx).terminal_view.focus.is_focused(window));
            first.replace_text_in_range(None, "late commit", window, cx);
            assert!(received.borrow().is_empty(), "late commit after focus loss");
        });
    }

    /// A focused terminal whose input goes to the returned sink, and its input handler.
    #[cfg(target_os = "macos")]
    fn macos_terminal(cx: &mut gpui::TestAppContext) -> (gpui::Entity<Workbench>, &mut gpui::VisualTestContext, TerminalIme, Rc<RefCell<Vec<String>>>) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root, None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(1024.), px(768.)));
        let received = Rc::new(RefCell::new(Vec::new()));
        let sink = received.clone();
        let ime = workbench.update_in(cx, |workbench, window, cx| {
            let launch = ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
            let id = workbench.add_terminal(launch, None, window, cx);
            let instance = workbench.terminal_view.instance_mut(id).unwrap();
            instance.process_input = Some(Box::new(move |text| sink.borrow_mut().push(text.to_owned())));
            let ime = TerminalIme::new(cx.weak_entity(), instance, Bounds::default());
            workbench.show_terminal_tab(window, cx);
            ime
        });
        cx.run_until_parked();
        (workbench, cx, ime, received)
    }

    #[cfg(target_os = "macos")]
    fn preedit(workbench: &gpui::Entity<Workbench>, id: u32, cx: &mut gpui::VisualTestContext) -> Option<String> {
        workbench.read_with(cx, |workbench, _| workbench.terminal_view.instance(id).unwrap().preedit.clone())
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn marked_text_is_shown_and_not_written_until_commit(cx: &mut gpui::TestAppContext) {
        let (workbench, cx, mut ime, received) = macos_terminal(cx);
        cx.update(|window, cx| ime.replace_and_mark_text_in_range(None, "tiế", None, window, cx));
        assert!(received.borrow().is_empty(), "a preedit never reaches the shell");
        assert_eq!(preedit(&workbench, ime.id, cx).as_deref(), Some("tiế"));
        assert_eq!(cx.update(|window, cx| ime.marked_text_range(window, cx)), Some(0..3));
        assert_eq!(cx.update(|window, cx| ime.selected_text_range(false, window, cx)).map(|selection| selection.range), Some(3..3), "the caret is at the end of the preedit");
        cx.update(|window, cx| ime.replace_text_in_range(None, "tiếng", window, cx));
        assert_eq!(*received.borrow(), ["tiếng"]);
        assert_eq!(preedit(&workbench, ime.id, cx), None);
        assert_eq!(cx.update(|window, cx| ime.marked_text_range(window, cx)), None);
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn unmark_commits_and_blur_drops_the_preedit(cx: &mut gpui::TestAppContext) {
        let (workbench, cx, mut ime, received) = macos_terminal(cx);
        cx.update(|window, cx| {
            ime.replace_and_mark_text_in_range(None, "Việt", None, window, cx);
            ime.unmark_text(window, cx);
        });
        assert_eq!(*received.borrow(), ["Việt"], "unmarkText accepts the marked text");
        assert_eq!(preedit(&workbench, ime.id, cx), None);
        received.borrow_mut().clear();
        cx.update(|window, cx| {
            ime.replace_and_mark_text_in_range(None, "한", None, window, cx);
            window.blur(cx);
            window.refresh();
        });
        cx.run_until_parked();
        assert_eq!(preedit(&workbench, ime.id, cx), None, "the unfocused repaint dropped the composition");
        cx.update(|window, cx| ime.unmark_text(window, cx));
        assert!(received.borrow().is_empty(), "a composition the focus left is dropped");
        assert_eq!(preedit(&workbench, ime.id, cx), None);
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn insert_replacing_the_marked_range_commits(cx: &mut gpui::TestAppContext) {
        let (_, cx, mut ime, received) = macos_terminal(cx);
        cx.update(|window, cx| {
            ime.replace_and_mark_text_in_range(None, "â", None, window, cx);
            ime.replace_text_in_range(Some(0..1), "ấ", window, cx);
            ime.replace_text_in_range(Some(0..1), "x", window, cx);
        });
        assert_eq!(*received.borrow(), ["ấ"], "only the marked range may be replaced");
    }

    /// AppKit's insertText: always ends the marked text, even when the port refuses to write the commit.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn a_rejected_commit_still_ends_the_composition(cx: &mut gpui::TestAppContext) {
        let (workbench, cx, mut ime, received) = macos_terminal(cx);
        cx.update(|window, cx| {
            ime.replace_and_mark_text_in_range(None, "한", None, window, cx);
            ime.replace_text_in_range(None, "", window, cx);
        });
        assert_eq!(preedit(&workbench, ime.id, cx), None, "an empty commit ends the composition");
        assert_eq!(cx.update(|window, cx| ime.marked_text_range(window, cx)), None);
        cx.update(|window, cx| {
            ime.replace_and_mark_text_in_range(None, "â", None, window, cx);
            ime.replace_text_in_range(Some(0..2), "ấ", window, cx);
        });
        assert_eq!(preedit(&workbench, ime.id, cx), None, "a commit over another range ends the composition");
        assert!(received.borrow().is_empty(), "a rejected commit is not written");
    }

    /// After AppKit commits a composition for an Enter or an Escape, the key itself: Enter runs the line, Escape is
    /// sent (VS Code 1.151.0 with Korean 2-Set and Vietnamese Telex: `한\e\r`).
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn a_key_ending_a_composition_reaches_the_shell(cx: &mut gpui::TestAppContext) {
        let (_, cx, mut ime, received) = macos_terminal(cx);
        for (key, dispatched) in [("enter", true), ("escape", true), ("backspace", true), ("left", true)] {
            let keystroke = gpui::Keystroke::parse(key).unwrap();
            assert_eq!(cx.update(|window, cx| ime.dispatches_key_ending_composition(&keystroke, window, cx)), dispatched, "{key}");
        }
        cx.update(|window, cx| {
            ime.replace_and_mark_text_in_range(None, "한", None, window, cx);
            ime.replace_text_in_range(None, "한", window, cx);
        });
        cx.simulate_keystrokes("enter");
        cx.update(|window, cx| {
            ime.replace_and_mark_text_in_range(None, "한", None, window, cx);
            ime.replace_text_in_range(None, "한", window, cx);
        });
        cx.simulate_keystrokes("escape");
        assert_eq!(*received.borrow(), ["한", "\r", "한", "\x1b"]);
    }

    /// A commit the focus gate refuses (a menu owns the keyboard) still ends the composition, so keybindings no
    /// longer wait on it.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn a_commit_refused_by_the_focus_gate_ends_the_composition(cx: &mut gpui::TestAppContext) {
        let (workbench, cx, mut ime, received) = macos_terminal(cx);
        cx.update(|window, cx| {
            ime.replace_and_mark_text_in_range(None, "한", None, window, cx);
            workbench.update(cx, |workbench, _| workbench.menubar_focus.state = MenubarState::Open);
            ime.replace_text_in_range(None, "한", window, cx);
        });
        assert!(received.borrow().is_empty(), "a menu owns the keyboard");
        assert_eq!(preedit(&workbench, ime.id, cx), None);
        assert!(!cx.update(|window, cx| workbench.read(cx).terminal_composing(window)));
    }

    /// mainThreadTerminalService.ts $show and terminalService.ts activeInstance: showing a panel
    /// without taking focus keeps the terminal editor's input method and keyboard together.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn revealing_the_panel_preserves_the_focused_editor_composition(cx: &mut gpui::TestAppContext) {
        use crate::workbench::terminal_editor::EditorTarget;
        use crate::workbench::terminal_view::TerminalLocation;

        let (workbench, cx, panel, panel_input) = macos_terminal(cx);
        let editor_input = Rc::new(RefCell::new(Vec::new()));
        let sink = editor_input.clone();
        let mut ime = workbench.update_in(cx, |workbench, window, cx| {
            let launch = ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
            let id = workbench.add_terminal_at(launch, TerminalLocation::Editor, window, cx);
            workbench.open_terminal_editor(id, EditorTarget::Active, window, cx);
            let instance = workbench.terminal_view.instance_mut(id).unwrap();
            instance.process_input = Some(Box::new(move |text| sink.borrow_mut().push(text.to_owned())));
            TerminalIme::new(cx.weak_entity(), instance, Bounds::default())
        });
        cx.run_until_parked();
        let show = |preserve: bool, cx: &mut gpui::VisualTestContext| {
            workbench.update_in(cx, |workbench, window, cx| {
                let request = exthost::session::ForwardedRequest {
                    req: 2,
                    proxy: "MainThreadTerminalService",
                    method: "$show".into(),
                    args: vec![panel.id.into(), preserve.into()],
                };
                drop(workbench.handle_terminal_request(request, window, cx));
            });
            cx.run_until_parked();
        };
        cx.update(|window, cx| ime.replace_and_mark_text_in_range(None, "한", None, window, cx));
        assert_eq!(preedit(&workbench, ime.id, cx).as_deref(), Some("한"));
        show(true, cx);
        cx.update(|window, cx| {
            assert_eq!(ime.marked_text_range(window, cx), Some(0..1));
            ime.replace_text_in_range(None, "한", window, cx);
        });
        cx.simulate_keystrokes("x");
        assert_eq!(*editor_input.borrow(), ["한", "x"]);
        assert!(panel_input.borrow().is_empty());
        cx.update(|window, cx| ime.replace_and_mark_text_in_range(None, "글", None, window, cx));
        show(false, cx);
        cx.update(|window, cx| ime.replace_text_in_range(None, "글", window, cx));
        cx.simulate_keystrokes("y");
        assert_eq!(*editor_input.borrow(), ["한", "x"]);
        assert_eq!(*panel_input.borrow(), ["y"]);
    }

    #[cfg(target_os = "macos")]
    fn handler(workbench: &gpui::Entity<Workbench>, id: u32, cx: &App) -> TerminalIme {
        TerminalIme::new(workbench.downgrade(), workbench.read(cx).terminal_view.instance(id).unwrap(), Bounds::default())
    }

    /// terminalView.ts onDidChangeBodyVisibility resets focus when another view hides the terminal.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn opening_output_without_focus_ends_hidden_panel_composition(cx: &mut gpui::TestAppContext) {
        let (workbench, cx, mut ime, received) = macos_terminal(cx);
        cx.update(|window, cx| ime.replace_and_mark_text_in_range(None, "한", None, window, cx));
        cx.run_until_parked();
        assert_eq!(preedit(&workbench, ime.id, cx).as_deref(), Some("한"));
        workbench.update(cx, |workbench, cx| {
            workbench.open_panel_view(crate::workbench::output_view::OUTPUT_VIEW_ID, cx);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(!workbench.read(cx).terminal_view_visible());
            assert!(!workbench.read(cx).terminal_composing(window), "hidden composition must not block keybindings");
            assert_eq!(ime.marked_text_range(window, cx), None);
            workbench.update(cx, |workbench, cx| workbench.show_terminal_tab(window, cx));
            ime.replace_text_in_range(None, "한", window, cx);
        });
        assert!(received.borrow().is_empty(), "a hidden pane cannot accept a delayed commit");
    }

    /// terminalEditorService.ts onDidActiveEditorChange: the outgoing editor may never draw unfocused.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn switching_to_text_invalidates_the_terminal_editor_before_repaint(cx: &mut gpui::TestAppContext) {
        let (workbench, cx, panel, received) = macos_terminal(cx);
        let id = panel.id;
        workbench.update_in(cx, |workbench, window, cx| workbench.move_terminal_to_editor(id, EditorTarget::Active, window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let mut old = handler(&workbench, id, cx);
            old.replace_and_mark_text_in_range(None, "한", None, window, cx);
            assert_eq!(old.marked_text_range(window, cx), Some(0..1));
            workbench.update(cx, |workbench, cx| {
                workbench.execute_command("workbench.action.files.newUntitledFile", vec![], window, cx);
                assert_eq!(workbench.terminal_view.active_editor, None);
                assert!(workbench.terminal_view.instance(id).unwrap().preedit.is_none());
                workbench.editors.activate(0);
                workbench.editors_changed(cx);
                window.focus(&workbench.terminal_view.focus, cx);
            });
            let mut fresh = handler(&workbench, id, cx);
            fresh.replace_and_mark_text_in_range(None, "tiế", None, window, cx);
            old.replace_text_in_range(None, "한", window, cx);
            old.unmark_text(window, cx);
            assert_eq!(fresh.marked_text_range(window, cx), Some(0..3));
            fresh.unmark_text(window, cx);
        });
        assert_eq!(*received.borrow(), ["tiế"]);
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn terminal_blur_follows_composition_into_another_window(cx: &mut gpui::TestAppContext) {
        let (workbench, main, mut first, received) = macos_terminal(cx);
        main.update(|window, cx| first.replace_and_mark_text_in_range(None, "한", None, window, cx));
        assert_eq!(preedit(&workbench, first.id, main).as_deref(), Some("한"));
        let id = workbench.update_in(main, |workbench, window, cx| {
            workbench.auxiliary_windows.main_window = Some(window.window_handle());
            let launch = ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
            let id = workbench.add_terminal_at(launch, TerminalLocation::Editor, window, cx);
            let sink = received.clone();
            workbench.terminal_view.instance_mut(id).unwrap().process_input = Some(Box::new(move |text| sink.borrow_mut().push(text.to_owned())));
            workbench.open_terminal_editor(id, EditorTarget::NewWindow, window, cx);
            id
        });
        main.run_until_parked();
        let handle = workbench.read_with(main, |workbench, _| workbench.group_window(workbench.editors.id).unwrap());
        let mut other = gpui::VisualTestContext::from_window(handle, main);
        other.update(|window, cx| {
            window.activate_window();
            window.focus(&workbench.read(cx).terminal_view.focus.clone(), cx);
        });
        other.run_until_parked();
        let mut second = other.update(|window, cx| {
            let mut second = handler(&workbench, id, cx);
            second.replace_and_mark_text_in_range(None, "tiế", None, window, cx);
            window.refresh();
            second
        });
        other.run_until_parked();
        main.update(|window, cx| {
            first.unmark_text(window, cx);
            first.replace_text_in_range(None, "한", window, cx);
            // Even a handler for the same pane in the wrong window cannot consume its preedit.
            let mut wrong_window = handler(&workbench, id, cx);
            assert_eq!(wrong_window.marked_text_range(window, cx), None);
            wrong_window.unmark_text(window, cx);
            wrong_window.replace_text_in_range(None, "stale", window, cx);
            window.blur(cx);
            window.refresh();
        });
        main.run_until_parked();
        assert_eq!(preedit(&workbench, id, main).as_deref(), Some("tiế"), "the previous window cannot cancel this pane");
        main.update(|window, _| window.activate_window());
        main.run_until_parked();
        assert_eq!(preedit(&workbench, id, main), None, "deactivating the editor window ends its composition");
        other.update(|window, _| window.activate_window());
        other.run_until_parked();
        other.update(|window, cx| {
            let mut fresh = handler(&workbench, id, cx);
            fresh.replace_and_mark_text_in_range(None, "글", None, window, cx);
            second.replace_text_in_range(None, "tiế", window, cx);
            second.unmark_text(window, cx);
            fresh.unmark_text(window, cx);
        });
        assert_eq!(*received.borrow(), ["글"]);
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn reusing_a_terminal_rejects_callbacks_from_the_previous_session(cx: &mut gpui::TestAppContext) {
        let (workbench, cx, mut old, received) = macos_terminal(cx);
        let id = old.id;
        cx.update(|window, cx| {
            old.replace_and_mark_text_in_range(None, "한", None, window, cx);
            workbench.update(cx, |workbench, cx| {
                let launch = ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
                workbench.reuse_terminal(id, launch, "", window, cx);
                let sink = received.clone();
                workbench.terminal_view.instance_mut(id).unwrap().process_input = Some(Box::new(move |text| sink.borrow_mut().push(text.to_owned())));
            });
            let mut fresh = handler(&workbench, id, cx);
            assert_eq!(fresh.marked_text_range(window, cx), None);
            fresh.replace_and_mark_text_in_range(None, "글", None, window, cx);
            old.replace_and_mark_text_in_range(None, "한", None, window, cx);
            old.replace_text_in_range(None, "한", window, cx);
            old.unmark_text(window, cx);
            fresh.unmark_text(window, cx);
        });
        assert_eq!(*received.borrow(), ["글"]);
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn revealing_an_editor_preserves_composition_only_while_the_panel_keeps_focus(cx: &mut gpui::TestAppContext) {
        use crate::workbench::terminal_editor::EditorTarget;
        use crate::workbench::terminal_view::TerminalLocation;

        let (workbench, cx, _, received) = macos_terminal(cx);
        let (id, mut ime) = workbench.update_in(cx, |workbench, window, cx| {
            let launch = ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
            let id = workbench.add_terminal_at(launch, TerminalLocation::Editor, window, cx);
            workbench.open_terminal_editor(id, EditorTarget::Active, window, cx);
            workbench.open_untitled(None, window, cx);
            workbench.show_terminal_tab(window, cx);
            let panel = workbench.terminal_view.active_instance_id().unwrap();
            assert_ne!(panel, id);
            (id, TerminalIme::new(cx.weak_entity(), workbench.terminal_view.instance(panel).unwrap(), Bounds::default()))
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            ime.replace_and_mark_text_in_range(None, "한", None, window, cx);
            workbench.update(cx, |workbench, cx| workbench.reveal_terminal_editor(id, true, window, cx));
            assert_eq!(ime.marked_text_range(window, cx), Some(0..1));
            ime.replace_text_in_range(None, "한", window, cx);
            ime.replace_and_mark_text_in_range(None, "글", None, window, cx);
            workbench.update(cx, |workbench, cx| workbench.reveal_terminal_editor(id, false, window, cx));
            assert_eq!(ime.marked_text_range(window, cx), None);
            ime.replace_text_in_range(None, "글", window, cx);
        });
        assert_eq!(*received.borrow(), ["한"]);
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn switching_terminals_discards_marked_text_before_repaint(cx: &mut gpui::TestAppContext) {
        let (workbench, cx, mut ime, received) = macos_terminal(cx);
        let id = ime.id;
        for split in [false, true] {
            cx.update(|window, cx| {
                ime.replace_and_mark_text_in_range(None, "한", None, window, cx);
                workbench.update(cx, |workbench, cx| {
                    let launch = ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
                    workbench.add_terminal(launch, split.then_some(id), window, cx);
                    let view = &mut workbench.terminal_view;
                    assert_ne!(view.active_instance_id(), Some(id));
                    assert!(view.instance(id).unwrap().preedit.is_none(), "the old pane may never repaint");
                    view.set_active(id);
                });
                assert!(!workbench.read(cx).terminal_composing(window));
                let mut fresh = TerminalIme::new(workbench.downgrade(), workbench.read(cx).terminal_view.instance(id).unwrap(), Bounds::default());
                fresh.replace_and_mark_text_in_range(None, "tiế", None, window, cx);
                ime.replace_text_in_range(None, "한", window, cx);
                assert!(!ime.dispatches_key_ending_composition(&gpui::Keystroke::parse("enter").unwrap(), window, cx));
                ime.unmark_text(window, cx);
                assert_eq!(fresh.marked_text_range(window, cx), Some(0..3), "late callbacks cannot end a newer composition");
                fresh.replace_and_mark_text_in_range(None, "", None, window, cx);
                ime = fresh;
            });
        }
        assert!(received.borrow().is_empty());
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn hangul_and_telex_send_only_the_final_text_once(cx: &mut gpui::TestAppContext) {
        let (_, cx, mut ime, received) = macos_terminal(cx);
        cx.update(|window, cx| {
            for marked in ["ㅎ", "하", "한", "한ㄱ"] {
                ime.replace_and_mark_text_in_range(None, marked, None, window, cx);
            }
            ime.replace_text_in_range(None, "한", window, cx);
            for marked in ["ㄱ", "그", "글"] {
                ime.replace_and_mark_text_in_range(None, marked, None, window, cx);
            }
            ime.unmark_text(window, cx);
            for marked in ["a", "â", "ấ"] {
                ime.replace_and_mark_text_in_range(None, marked, None, window, cx);
            }
            ime.replace_text_in_range(Some(0..1), "ấ", window, cx);
            ime.unmark_text(window, cx);
            for invalid in ["\r", "x\n", "\x1b[A", "x\u{2028}"] {
                ime.replace_and_mark_text_in_range(None, invalid, None, window, cx);
                assert_eq!(ime.marked_text_range(window, cx), None);
                ime.unmark_text(window, cx);
                ime.replace_text_in_range(None, invalid, window, cx);
            }
        });
        assert_eq!(*received.borrow(), ["한", "글", "ấ"]);
    }
}
