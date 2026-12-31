//! unusualLineTerminators.ts `UnusualLineTerminatorsDetector`: LS and PS in the shown model are removed, after a
//! confirmation unless `editor.unusualLineTerminators` is `auto`.

use std::cell::Cell;
use std::collections::HashSet;
use std::path::PathBuf;

use config::configuration::Overrides;
use gpui::{Context, PromptLevel, Window};

use super::Workbench;
use crate::editor::OpenEditor;
use crate::editor::unusual_line_terminators::has_unusual_line_terminators;

/// unusualLineTerminators.ts `unusualLineTerminators.message`, `.detail`, `.fix` and `.ignore` of `name`.
fn unusual_line_terminators_prompt(name: &str) -> (String, String, String, String) {
    let message = crate::nls::localize_key(Some("vs/editor/contrib/unusualLineTerminators/browser/unusualLineTerminators#unusualLineTerminators.message"), "Detected unusual line terminators").into_owned();
    let detail = crate::nls::localize_args("vs/editor/contrib/unusualLineTerminators/browser/unusualLineTerminators#unusualLineTerminators.detail", "The file '{0}' contains one or more unusual line terminator characters, like Line Separator (LS) or Paragraph Separator (PS).\n\nIt is recommended to remove them from the file. This can be configured via `editor.unusualLineTerminators`.", &[name]);
    // The dialog draws the `&&` mnemonic itself; this one passes no mnemonic, as before.
    let fix = crate::menus::mnemonic_menu_label(&crate::nls::localize_key(Some("vs/editor/contrib/unusualLineTerminators/browser/unusualLineTerminators#unusualLineTerminators.fix"), "Remove Unusual Line Terminators"));
    let ignore = crate::nls::localize_key(Some("vs/editor/contrib/unusualLineTerminators/browser/unusualLineTerminators#unusualLineTerminators.ignore"), "Ignore").into_owned();
    (message, detail, fix, ignore)
}

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct UnusualLineTerminators {
    /// The model, version and setting last checked: a check runs when the code editor shows another model, the
    /// model changes or the setting changes.
    checked: Cell<Option<(u32, u32, &'static str)>>,
    /// `_isPresentingDialog`.
    presenting_dialog: bool,
    /// The `ignoreUnusualLineTerminators` model property, kept by resource as `codeEditorService.setModelProperty` does.
    ignored: HashSet<(String, PathBuf)>,
}

impl Workbench {
    /// Schedules `_checkForUnusualLineTerminators` from the frame that shows another model, version or setting.
    pub(super) fn schedule_unusual_line_terminators_check(&self, editor: &OpenEditor, window: &mut Window, cx: &mut Context<Self>) {
        let setting = self.unusual_line_terminators_setting(editor);
        let key = (editor.model_id, editor.text_model().version_id, setting);
        let Some(previous) = self.unusual_line_terminators.checked.replace(Some(key)) else {
            return self.defer_unusual_line_terminators_check(window, cx);
        };
        // Content changed by an undo is not checked (`e.isUndoing`).
        let undone = previous.0 == key.0 && previous.2 == key.2 && editor.last_change_was_undo();
        if previous != key && !undone {
            self.defer_unusual_line_terminators_check(window, cx);
        }
    }

    fn defer_unusual_line_terminators_check(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.defer_in(window, |workbench, window, cx| workbench.check_unusual_line_terminators(window, cx));
    }

    fn unusual_line_terminators_setting(&self, editor: &OpenEditor) -> &'static str {
        let (resource, language) = (editor.document().path.clone(), editor.document().language_id.clone());
        let overrides = Overrides { resource: Some(&resource), override_identifier: Some(&language) };
        let value = self.settings.lock().unwrap().get_value(Some("editor.unusualLineTerminators"), &overrides);
        match value.as_ref().and_then(|value| value.as_str()) {
            Some("auto") => "auto",
            Some("off") => "off",
            _ => "prompt",
        }
    }

    /// `_checkForUnusualLineTerminators`. The port has no read-only text editors, so that exit never applies.
    fn check_unusual_line_terminators(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editors.active() else { return };
        let setting = self.unusual_line_terminators_setting(editor);
        let resource = (editor.document().scheme.clone(), editor.document().path.clone());
        if setting == "off" || !has_unusual_line_terminators(&editor.document().lines) || self.unusual_line_terminators.ignored.contains(&resource) {
            return;
        }
        if self.readonly(&resource.0, &resource.1).is_some() {
            return;
        }
        if setting == "auto" {
            self.remove_unusual_line_terminators(&resource, cx);
            return cx.notify();
        }
        if self.unusual_line_terminators.presenting_dialog {
            return;
        }
        let name = editor.document().path.file_name().map_or(String::new(), |name| name.to_string_lossy().into_owned());
        let (message, detail, fix, ignore) = unusual_line_terminators_prompt(&name);
        let answer = match self.skip_dialogs {
            true => None,
            false => Some(crate::dialog::show_message_box(window, crate::dialog::InTests::Confirm, PromptLevel::Info, &message, Some(&detail), &[&fix, &ignore], None, cx)),
        };
        self.unusual_line_terminators.presenting_dialog = true;
        cx.spawn_in(window, async move |workbench, cx| {
            let confirmed = match answer {
                Some(answer) => matches!(answer.await, Ok((0, _))),
                None => true,
            };
            let _ = workbench.update(cx, |workbench, cx| {
                workbench.unusual_line_terminators.presenting_dialog = false;
                match confirmed {
                    true => workbench.remove_unusual_line_terminators(&resource, cx),
                    false => _ = workbench.unusual_line_terminators.ignored.insert(resource),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `model.removeUnusualLineTerminators`, then the host hears of the change.
    fn remove_unusual_line_terminators(&mut self, (scheme, path): &(String, PathBuf), cx: &mut Context<Self>) {
        let Some(model) = self.editors.model_mut(scheme, path) else { return };
        if let Some(change) = model.remove_unusual_line_terminators() {
            self.model_content_changed(Some(change), crate::workbench::model_events::Cursor::model_change(), cx);
        }
    }
}
