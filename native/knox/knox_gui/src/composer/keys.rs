// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The keys that work everywhere in the view, and what Escape closes.

use gpui::{App, Context, KeyDownEvent, Keystroke, Window};
use knox_view::chrome::turn_is_active;
use knox_view::code_block::pending;
use knox_view::state::{ChatMode, Route, Target};

use crate::field;
use crate::view::KnoxView;

/// Keys that only the Checkpoint Graph knows: reload, go to the head or along the branch, search, delete, the menu of a row.
fn takes_checkpoint_key(keystroke: &Keystroke, is_text: bool) -> bool {
    let modifiers = keystroke.modifiers;
    match (modifiers.platform || modifiers.control, keystroke.key.as_str()) {
        (true, key) => !modifiers.shift && matches!(key, "r" | "h" | "up" | "down"),
        (false, "f10") => modifiers.shift,
        (false, key) => !is_text && matches!(key, "/" | "backspace" | "menu"),
    }
}

impl KnoxView {
    /// Whether this key means something here while the view has the keyboard. The shortcuts of the window may not have it then.
    pub fn takes_key(&self, keystroke: &Keystroke, window: &Window, cx: &App) -> bool {
        let modifiers = keystroke.modifiers;
        let (main, alt, shift) = (modifiers.platform || modifiers.control, modifiers.alt, modifiers.shift);
        let is_text = field::focused(window, cx).is_some();
        let has_pending = || self.controller().store.read(|state| pending(&state.chat.apply_states).next().is_some());
        if !is_text && self.is_history_key(keystroke) {
            return true;
        }
        let is_taken = match keystroke.key.as_str() {
            "enter" | "backspace" if main && shift => has_pending(),
            "backspace" => main || is_text,
            "enter" => is_text || !main && !alt,
            // A Mac moves by words with Option; elsewhere Alt with an arrow goes through the history of the editor.
            "left" | "right" | "up" | "down" | "home" | "end" | "delete" => !main && !alt || is_text && (cfg!(target_os = "macos") || !alt),
            "pageup" | "pagedown" | "tab" | "escape" | "space" => !main && !alt,
            "." | "f" => main && !alt && !shift,
            "'" | "\"" => main && !alt,
            _ => false,
        };
        let selects_memories = || main && !alt && !shift && !is_text && keystroke.key == "a" && self.selects_memories();
        let is_in_graph = || self.controller().store.read(|state| state.route == Route::CheckpointGraph);
        is_taken || selects_memories() || !alt && takes_checkpoint_key(keystroke, is_text) && is_in_graph()
    }

    /// A key that nothing below the view took. `false`: it means nothing here either.
    pub(crate) fn root_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // The key belongs to what is being composed.
        if field::focused(window, cx).is_some_and(|field| field.read(cx).is_composing()) {
            return false;
        }
        if self.history_key(event, window, cx) {
            return true;
        }
        let modifiers = event.keystroke.modifiers;
        let (main, shift) = (modifiers.platform || modifiers.control, modifiers.shift);
        let controller = self.controller().clone();
        let state = controller.store.snapshot();
        let has_pending = || pending(&state.chat.apply_states).next().is_some();
        // Stopping the answer goes before deleting a checkpoint.
        let stops = main && event.keystroke.key == "backspace";
        if state.route == Route::CheckpointGraph && !stops && self.checkpoint_key(event, window, cx) {
            return true;
        }
        match event.keystroke.key.as_str() {
            // Else it would open the quick fixes of the editor.
            "." if main => {}
            "tab" if !main && shift => {
                let changes_mode = state.chat.mode != ChatMode::Edit && !state.chat.is_streaming && state.composer.picker.is_none();
                if changes_mode {
                    controller.cycle_permission_mode();
                } else {
                    crate::widgets::tab(true, window, cx);
                }
            }
            "tab" if !main => crate::widgets::tab(false, window, cx),
            "a" if main && !shift && field::focused(window, cx).is_none() && self.selects_memories() => controller.select_all_memories(),
            "f" if main && !shift => controller.update_find(|find| find.open = true),
            "'" | "\"" if main => controller.cycle_model(!shift),
            "enter" if main && shift && has_pending() => controller.accept_all(),
            "backspace" if main && shift && has_pending() => controller.reject_all(),
            "enter" | "backspace" if main && shift => return false,
            // Else it deletes a word, where there is one.
            "backspace" if main && turn_is_active(&state) => controller.cancel(),
            "escape" => self.escape(window, cx),
            _ => return false,
        }
        true
    }

    /// Closes one thing at a time, from the top.
    pub(crate) fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let controller = self.controller().clone();
        let state = controller.store.snapshot();
        cx.notify();
        if state.chat.milestone_open {
            controller.store.update(|state| state.chat.milestone_open = false);
        } else if self.composer.images.close() || self.composer.overlays.close_dialog(&controller) || self.escape_memory() {
        } else if state.chat.stream_error.is_some() {
            controller.clear_error();
        } else if state.chat.find.open {
            controller.update_find(|find| find.open = false);
            if state.route == Route::Chat {
                self.focus_editor_of(Target::Composer, window, cx);
            }
        } else if state.composer.picker.is_some() {
            controller.close_picker();
            controller.focus_editor();
        } else if controller.close_add_file() || self.escape_history(window, cx) {
        } else if state.chat.mode == ChatMode::Edit {
            controller.run(|this| async move { this.exit_edit_mode(true).await });
        } else {
            // From there it goes on to the end of the chat.
            let ui = self.ui(cx);
            self.transcript.escape(&ui);
            controller.focus_editor();
        }
    }
}
