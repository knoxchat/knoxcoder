//! filesConfigurationService.ts `isReadonly` with its session overrides (fileActions.ts
//! `BaseSetActiveEditorReadonlyInSession`), and readOnlyMessage/contribution.ts: an edit attempted in a read-only
//! editor shows why it is read-only.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::Context;
use serde_json::{Value, json};

use super::Workbench;
use super::editor_message::MessagePart;
use crate::commands::Outcome;

#[cfg(test)]
mod tests;

/// Why a file is read-only (`READONLY_MESSAGES`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Readonly {
    /// A file system provider with the `Readonly` capability: `vscode` (settingsFilesystemProvider.ts), the local history's and an extension's.
    Provider,
    Session,
    Configured,
    Locked,
    /// The editor itself is read-only (`readOnly` without `readOnlyMessage`): the Output view.
    Editor,
}

const SET_WRITEABLE: &str = "workbench.action.files.setActiveEditorWriteableInSession";
const TOGGLE: &str = "workbench.action.files.toggleActiveEditorReadonlyInSession";

impl Readonly {
    /// The `readOnlyMessage` markdown, its `command:` links as parts.
    pub fn message(self) -> Vec<MessagePart> {
        use crate::notifications::{Node, parse_linked_text};

        let message = match self {
            Readonly::Provider => return vec![MessagePart::text(crate::nls::localize_key(Some("vs/workbench/services/filesConfiguration/common/filesConfigurationService#providerReadonly"), "Editor is read-only because the file system of the file is read-only."))],
            Readonly::Editor => return vec![MessagePart::text(crate::nls::localize_key(Some("vs/editor/contrib/readOnlyMessage/browser/contribution#editor.readonly"), "Cannot edit in read-only editor"))],
            Readonly::Session => crate::nls::localize_key(
                Some("vs/workbench/services/filesConfiguration/common/filesConfigurationService#sessionReadonly"),
                "Editor is read-only because the file was set read-only in this session. [Click here](command:{0}) to set writeable.",
            ),
            Readonly::Configured => crate::nls::localize_key(
                Some("vs/workbench/services/filesConfiguration/common/filesConfigurationService#configuredReadonly"),
                "Editor is read-only because the file was set read-only via settings. [Click here](command:{0}) to configure or [toggle for this session](command:{1}).",
            ),
            Readonly::Locked => crate::nls::localize_key(
                Some("vs/workbench/services/filesConfiguration/common/filesConfigurationService#fileLocked"),
                "Editor is read-only because of file permissions. [Click here](command:{0}) to set writeable anyway.",
            ),
        };
        // The pack may reorder links. Only the original command placeholders carry actions.
        parse_linked_text(&message)
            .into_iter()
            .map(|node| match node {
                Node::Text(text) => MessagePart::text(text),
                Node::Link { label, href, .. } => match (self, href.as_str()) {
                    (Readonly::Session | Readonly::Locked, "command:{0}") => MessagePart::link(label, SET_WRITEABLE, vec![]),
                    (Readonly::Configured, "command:{0}") => MessagePart::link(label, "workbench.action.openSettings", vec![json!("files.readonly")]),
                    (Readonly::Configured, "command:{1}") => MessagePart::link(label, TOGGLE, vec![]),
                    _ => MessagePart::text(label),
                },
            })
            .collect()
    }
}

/// `sessionReadonlyOverrides`: by scheme and path, `true` read-only and `false` writeable.
pub(super) type SessionOverrides = HashMap<(String, PathBuf), bool>;

/// `applyReadonly`: sets (`Some`) or resets (`None`) the override; answers whether it changed, which is when
/// `onDidChangeReadonly` fires. The custom reasons and resource arrays have only removed callers (chat, inline
/// chat, the issue reporter).
fn apply_readonly(overrides: &mut SessionOverrides, resource: (String, PathBuf), readonly: Option<bool>) -> bool {
    match readonly {
        Some(readonly) => overrides.insert(resource, readonly) != Some(readonly),
        None => overrides.remove(&resource).is_some(),
    }
}

impl Workbench {
    pub(super) fn register_readonly_commands(&mut self) {
        for (id, state) in [
            ("workbench.action.files.setActiveEditorReadonlyInSession", Some(Some(true))),
            (SET_WRITEABLE, Some(Some(false))),
            (TOGGLE, None),
            ("workbench.action.files.resetActiveEditorReadonlyInSession", Some(None)),
        ] {
            self.commands.register(id, move |workbench, _, _, cx| workbench.update_active_editor_readonly(state, cx));
        }
    }

    /// `updateReadonly` of the active editor's file: `Some` sets the override (`None` resets it), `None` toggles
    /// from the state it has now.
    fn update_active_editor_readonly(&mut self, state: Option<Option<bool>>, cx: &mut Context<Self>) -> Outcome {
        let Some(editor) = self.editors.active().filter(|editor| editor.document().scheme != "untitled") else { return Outcome::done() };
        let resource = (editor.document().scheme.clone(), editor.document().path.clone());
        let state = state.unwrap_or_else(|| Some(self.readonly(&resource.0, &resource.1).is_none()));
        if apply_readonly(&mut self.readonly_overrides, resource, state) {
            self.send_readonly_states();
            cx.notify();
        }
        Outcome::done()
    }

    /// `isReadonly`: a read-only file system provider wins over all; then the session override; the user data and the workspace file are never read-only; then
    /// `files.readonlyInclude` minus `files.readonlyExclude`; then a file without the owner's write permission
    /// under `files.readonlyFromPermissions`. Untitled models are never read-only.
    pub(super) fn readonly(&self, scheme: &str, path: &Path) -> Option<Readonly> {
        if scheme == "untitled" {
            return None;
        }
        if scheme == crate::output::OUTPUT_SCHEME || scheme == crate::testing::TEST_DATA_SCHEME {
            return Some(Readonly::Editor);
        }
        // The interactive window's and REPL editor's lists are read-only (`isReadOnly: true`), their input is not.
        if scheme == crate::notebook::CELL_SCHEME && self.is_composite_history_cell(path) {
            return Some(Readonly::Editor);
        }
        if scheme == "vscode" || scheme == super::local_history_actions::LOCAL_HISTORY_SCHEME || scheme == super::perf_view::PERF_SCHEME || scheme == super::knox::VIRTUAL_SCHEME || scheme == knox_host::checkpoints::SCHEME || self.file_system_providers.get(scheme) == Some(&true) {
            return Some(Readonly::Provider);
        }
        if let Some(&readonly) = self.readonly_overrides.get(&(scheme.to_owned(), path.to_path_buf())) {
            return readonly.then_some(Readonly::Session);
        }
        let settings = self.settings.lock().unwrap();
        let workspace_file = settings.workspace.as_ref().and_then(|workspace| workspace.file.as_deref());
        if path.starts_with(settings.user_home()) || workspace_file == Some(path) {
            return None;
        }
        drop(settings);
        let expression = |key: &'static str| move |setting: search::query::Setting, _: Option<&Path>| setting(Path::new(""), key).as_object().cloned().unwrap_or_default();
        if self.resource_glob_matcher(&expression("files.readonlyInclude"))(path, None) {
            return (!self.resource_glob_matcher(&expression("files.readonlyExclude"))(path, None)).then_some(Readonly::Configured);
        }
        let locked = || std::fs::metadata(path).is_ok_and(|stat| files::disk::write_locked(&stat));
        (scheme == "file" && self.setting("files.readonlyFromPermissions") == Value::Bool(true) && locked()).then_some(Readonly::Locked)
    }

    /// mainThreadDocuments.ts `isDocumentReadonly`: the file's read-only state, not the editor's (`Readonly::Editor`).
    pub(super) fn document_readonly(&self, editor: &crate::editor::OpenEditor) -> bool {
        self.readonly(&editor.document().scheme, &editor.document().path).is_some_and(|readonly| readonly != Readonly::Editor)
    }

    /// mainThreadDocuments.ts `_updateReadonlyState` on `onDidChangeReadonly`.
    pub(crate) fn send_readonly_states(&mut self) {
        let readonly = self.readonly_documents(|host, editor| host.has_document(editor));
        self.host.send_readonly_states(&self.editors, &|editor| readonly.contains(&editor.document().uri_string()));
    }

    /// The URI strings of the editors' documents that `include` picks and that are read-only.
    pub(super) fn readonly_documents(&self, include: impl Fn(&crate::host_sync::HostSync, &crate::editor::OpenEditor) -> bool) -> std::collections::HashSet<String> {
        self.editors.all_editors().filter(|editor| include(&self.host, editor) && self.document_readonly(editor)).map(|editor| editor.document().uri_string()).collect()
    }

    pub(super) fn active_editor_readonly(&self) -> Option<Readonly> {
        // diffEditorOptions.ts `originalEditable` defaults to false: the original editor is read-only.
        if self.editors.active_diff().is_some_and(|diff| diff.original_focused) {
            return Some(Readonly::Editor);
        }
        // mergeEditor.ts `applyOptions`: the inputs are `readOnly` without a `readOnlyMessage`.
        if self.editors.active_merge().is_some_and(|merge| merge.focused_input.is_some()) {
            return Some(Readonly::Editor);
        }
        let editor = self.editors.active()?;
        // callStackWidget.ts `editorOptions`: `readOnly: true`.
        if self.call_stack_frame(editor).is_some() {
            return Some(Readonly::Editor);
        }
        // commentReply.ts `setFormBusy`: `readOnly` while an action of the reply's form runs.
        if editor.document().scheme == super::comments::INPUT_SCHEME && self.comments.forms.iter().any(|form| form.busy.is_some() && editor.document().path == form.path) {
            return Some(Readonly::Editor);
        }
        self.readonly(&editor.document().scheme, &editor.document().path)
    }

    /// Whether an edit of the active editor must not run because it is read-only. An edit command's
    /// `precondition: EditorContextKeys.writable` fails silently; a cursor edit (viewModelImpl.ts
    /// `_executeCursorEdit`: typing, paste, cut, deleteLeft, deleteRight) fires `onDidAttemptReadOnlyEdit`, which
    /// shows the editor's read-only message.
    pub(super) fn edit_blocked(&mut self, cursor_edit: bool, cx: &mut Context<Self>) -> bool {
        let Some(readonly) = self.active_editor_readonly() else { return false };
        if cursor_edit {
            self.show_editor_message(readonly.message(), cx);
        }
        true
    }
}
