//! windowTitle.ts `getWindowTitle` with labels.ts `template`: the window title from `window.title` and
//! `window.titleSeparator` (rscode#1441).

use std::path::PathBuf;

use config::configuration::Overrides;
use config::registry::{DEFAULT_WINDOW_TITLE, DEFAULT_WINDOW_TITLE_SEPARATOR};
use config::workspace::{WorkspaceFolder, is_untitled_workspace};

use super::Workbench;
use crate::quick_input::path_label;

/// windowTitle.ts `TITLE_DIRTY`.
const TITLE_DIRTY: &str = "\u{25cf} ";

/// A value of labels.ts `template`: text, or the conditional `${separator}` (`ISeparator`).
pub(super) enum TemplateValue {
    Text(String),
    Separator(String),
}

#[derive(PartialEq)]
enum Segment {
    Text,
    Variable,
    Separator,
}

/// labels.ts `template`: `${name}` replaced by its value, unknown or empty names dropped, and a separator kept only
/// between two non-empty values or texts.
pub(super) fn template(template: &str, value: impl Fn(&str) -> Option<TemplateValue>) -> String {
    let mut segments: Vec<(Segment, String)> = Vec::new();
    let mut in_variable = false;
    let mut current = String::new();
    for char in template.chars() {
        if char == '$' || (in_variable && char == '{') {
            if !current.is_empty() {
                segments.push((Segment::Text, std::mem::take(&mut current)));
            }
            in_variable = true;
        } else if char == '}' && in_variable {
            match value(&current) {
                Some(TemplateValue::Text(text)) if !text.is_empty() => segments.push((Segment::Variable, text)),
                Some(TemplateValue::Separator(label)) if segments.last().is_none_or(|(segment, _)| *segment != Segment::Separator) => {
                    segments.push((Segment::Separator, label));
                }
                _ => {}
            }
            current.clear();
            in_variable = false;
        } else {
            current.push(char);
        }
    }
    if !current.is_empty() && !in_variable {
        segments.push((Segment::Text, current));
    }
    let kept = |index: usize| {
        let around = [index.checked_sub(1).and_then(|left| segments.get(left)), segments.get(index + 1)];
        around.iter().all(|segment| segment.is_some_and(|(segment, value)| *segment != Segment::Separator && !value.is_empty()))
    };
    segments.iter().enumerate().filter(|(index, (segment, _))| *segment != Segment::Separator || kept(*index)).map(|(_, (_, value))| value.as_str()).collect()
}

impl Workbench {
    /// windowTitle.ts `getFullWindowTitle`: `getWindowTitle`, or `nameLong` when it is empty, with the title
    /// decorations, other whitespace than spaces made spaces.
    pub(crate) fn window_title(&self) -> String {
        let title = self.templated_title();
        let title = match title.is_empty() {
            true => crate::product::name_long().to_string(),
            false => title,
        };
        // A workspace may set `window.title`: Wayland's `set_title` panics on a NUL and drops the connection on a request
        // over 4096 bytes, which 1000 characters stay under.
        self.title_decorated(title).chars().take(1000).map(|char| if char.is_whitespace() || char == '\0' { ' ' } else { char }).collect()
    }

    /// windowTitle.ts `getWindowTitle`.
    pub(super) fn templated_title(&self) -> String {
        let title = self.setting("window.title");
        let separator = self.setting("window.titleSeparator");
        let separator = separator.as_str().unwrap_or(DEFAULT_WINDOW_TITLE_SEPARATOR);
        template(title.as_str().unwrap_or(DEFAULT_WINDOW_TITLE), |name| match name {
            "separator" => Some(TemplateValue::Separator(separator.to_owned())),
            _ => self.window_title_variable(name).map(TemplateValue::Text),
        })
    }

    /// windowTitle.ts `isCustomTitleFormat`: `window.title` or `window.titleSeparator` is configured, or an extension's
    /// `configurationDefaults` changes the default title.
    pub(super) fn is_custom_title_format(&self) -> bool {
        let settings = self.settings.lock().unwrap();
        ["window.title", "window.titleSeparator"].iter().any(|key| {
            let inspected = settings.configuration.inspect(key, &Overrides::default());
            [inspected.application, inspected.user_local, inspected.workspace, inspected.workspace_folder, inspected.layout].iter().any(|layer| layer.value.is_some())
                || (*key == "window.title" && inspected.default_value.is_some_and(|value| value != DEFAULT_WINDOW_TITLE))
        })
    }

    /// A variable of `getWindowTitle` the port can supply. `folderLocation`, `remoteName`, `focusedView`,
    /// `activeEditorState` and the variables views register stay empty.
    pub(super) fn window_title_variable(&self, name: &str) -> Option<String> {
        let workspace = self.workspace();
        let editor = self.title_editor();
        let active_editor_short = || editor.map(|editor| self.editor_name(editor));
        Some(match name {
            "activeEditorShort" => active_editor_short()?,
            "activeEditorMedium" => match self.title_file() {
                Some(file) => path_label(&file, workspace),
                None => active_editor_short()?,
            },
            "activeEditorLong" => match self.title_file() {
                Some(file) => path_label(&file, None),
                None => active_editor_short()?,
            },
            "activeEditorLanguageId" => self.editors.active().filter(|editor| editor.document().scheme != super::webview_panels::WEBVIEW_PANEL_SCHEME)?.document().language_id.clone(),
            "activeFolderShort" => self.title_file()?.parent()?.file_name()?.to_string_lossy().into_owned(),
            "activeFolderMedium" => path_label(self.title_file()?.parent()?, workspace),
            "activeFolderLong" => path_label(self.title_file()?.parent()?, None),
            "rootName" => workspace?.label(),
            "rootNameShort" => match workspace?.file.as_deref() {
                Some(file) if !is_untitled_workspace(file) => file.file_stem()?.to_string_lossy().into_owned(),
                _ => workspace?.label(),
            },
            "rootPath" => match workspace?.file.as_deref() {
                Some(file) => path_label(file, None),
                None => path_label(workspace?.folders.first()?.fs_path(), None),
            },
            "folderName" => self.title_folder()?.name.clone(),
            "folderPath" => path_label(self.title_folder()?.fs_path(), None),
            "dirty" => editor.filter(|editor| self.editor_shows_dirty(editor)).map(|_| TITLE_DIRTY.to_owned())?,
            "appName" => crate::product::name_long().to_string(),
            "profileName" => self.user_data_profiles.state.as_ref().filter(|state| !state.current.is_default)?.current.name.clone(),
            _ => return None,
        })
    }

    /// EditorResourceAccessor `getOriginalUri` of the title's editor: a notebook's or custom editor's tab stands for its file.
    fn title_file(&self) -> Option<PathBuf> {
        let resource = self.active_notebook_resource().or_else(|| self.title_editor().map(|editor| self.breadcrumbs_resource(editor, None)));
        resource.filter(|(scheme, _)| scheme == "file").map(|(_, path)| path)
    }

    /// WorkbenchState.FOLDER: the window's one folder; otherwise the folder of the active file.
    fn title_folder(&self) -> Option<&WorkspaceFolder> {
        let workspace = self.workspace()?;
        match workspace.file {
            None => workspace.folders.first(),
            Some(_) => workspace.folder_of(&self.title_file()?),
        }
    }
}

/// What `window.title`'s default makes of `title`: off macOS the product's name ends it.
#[cfg(test)]
pub(super) fn default_title(title: &str) -> String {
    if cfg!(target_os = "macos") { title.to_owned() } else { format!("{title} - KnoxCoder") }
}

#[cfg(test)]
mod tests;
