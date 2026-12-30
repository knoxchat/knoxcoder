//! multiEditorTabsControl.ts `computeTabLabels` and `shortenTabLabels`: each file tab's description under
//! `workbench.editor.labelFormat`, computed once per change to the group's tabs, the label format or the workspace
//! folders, and read while drawing (rscode#1076).

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use super::super::Workbench;
use crate::editor::OpenEditor;

/// `Verbosity` of `EditorInput.getDescription`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Verbosity {
    Short,
    Medium,
    Long,
}

/// A tab's name and its descriptions, as `IEditorInputLabel` holds them while they are shortened.
#[derive(Debug)]
pub(super) struct TabLabel {
    pub(super) name: String,
    pub(super) description: String,
    pub(super) long_description: String,
}

/// `getLabelConfigFlags`: the verbosity of the descriptions and whether only repeated names keep theirs.
pub(super) fn label_config(label_format: Option<&str>) -> (Verbosity, bool) {
    match label_format {
        Some("short") => (Verbosity::Short, false),
        Some("medium") => (Verbosity::Medium, false),
        Some("long") => (Verbosity::Long, false),
        _ => (Verbosity::Medium, true),
    }
}

/// `shortenTabLabels`: a name no other tab has loses its description; tabs that share a name keep the shortest part of
/// their descriptions that tells them apart, long ones when two medium ones are the same but their long ones are not.
pub(super) fn shorten_tab_labels(labels: &mut [TabLabel], separator: &str) {
    let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, label) in labels.iter().enumerate() {
        by_name.entry(label.name.as_str()).or_default().push(index);
    }
    let groups: Vec<Vec<usize>> = by_name.into_values().collect();
    for duplicates in groups {
        if duplicates.len() == 1 {
            labels[duplicates[0]].description.clear();
            continue;
        }
        let distinct = |labels: &[TabLabel]| -> Vec<String> {
            let mut descriptions: Vec<String> = Vec::new();
            for &index in &duplicates {
                if !descriptions.contains(&labels[index].description) {
                    descriptions.push(labels[index].description.clone());
                }
            }
            descriptions
        };
        let use_long = distinct(labels).iter().any(|description| {
            let mut longs = duplicates.iter().filter(|&&index| &labels[index].description == description).map(|&index| &labels[index].long_description);
            let first = longs.next();
            longs.any(|long| Some(long) != first)
        });
        if use_long {
            for &index in &duplicates {
                labels[index].description = labels[index].long_description.clone();
            }
        }
        let descriptions = distinct(labels);
        if descriptions.len() == 1 {
            for &index in &duplicates {
                labels[index].description.clear();
            }
            continue;
        }
        let shortened = crate::quick_input::shorten_with(&descriptions, separator);
        for &index in &duplicates {
            let position = descriptions.iter().position(|description| *description == labels[index].description).unwrap();
            labels[index].description = shortened[position].clone();
        }
    }
}

impl Workbench {
    /// fileEditorInput.ts `getDescription(verbosity)`: a file's folder, short as its name, medium as the workspace
    /// relative path (after the folder's name in a multi-root workspace), long as the whole tildified path. `None` for
    /// an editor that is not a file's own (diff, untitled, notebook, ...).
    pub(super) fn file_description(&self, tab: &OpenEditor, verbosity: Verbosity, folders: &[std::path::PathBuf]) -> Option<String> {
        let document = tab.document();
        if document.scheme != "file" || self.editors.diffs.contains_key(&tab.model_id) {
            return None;
        }
        let parent = document.path.parent()?;
        Some(match verbosity {
            Verbosity::Short => parent.file_name()?.to_string_lossy().into_owned(),
            Verbosity::Long => self.tildify(parent),
            Verbosity::Medium => match folders.iter().find(|folder| parent.starts_with(folder)) {
                Some(folder) => {
                    let relative = parent.strip_prefix(folder).ok()?.to_string_lossy().into_owned();
                    match (folders.len() > 1, relative.is_empty()) {
                        (true, true) => folder.file_name()?.to_string_lossy().into_owned(),
                        (true, false) => format!("{} \u{2022} {relative}", folder.file_name()?.to_string_lossy()),
                        (false, _) => relative,
                    }
                }
                None => self.tildify(parent),
            },
        })
    }

    /// `computeTabLabels` for the drawing group, redone only when its tabs change: a new label format or new workspace
    /// folders clear every group's (configuration.rs `configuration_changed`, `workspace_folders_changed`). A frame
    /// only hashes the tabs' ids and paths.
    pub(super) fn refresh_tab_descriptions(&self) {
        let mut hasher = DefaultHasher::new();
        for tab in &self.editors.editors {
            (tab.model_id, &tab.document().scheme, &tab.document().path).hash(&mut hasher);
        }
        let key = hasher.finish();
        let group = self.editors.id;
        if self.editor_groups.tab_descriptions.borrow().get(&group).is_some_and(|(cached, _)| *cached == key) {
            return;
        }
        let label_format = self.setting("workbench.editor.labelFormat");
        let folders = self.workspace_folders();
        let (verbosity, shorten_duplicates) = label_config(label_format.as_str());
        // shortcut: only a file's own editors get a description, upgrade when other inputs port `getDescription`.
        let mut ids = Vec::new();
        let mut labels = Vec::new();
        for tab in &self.editors.editors {
            let Some(description) = self.file_description(tab, verbosity, &folders) else { continue };
            let long_description = match shorten_duplicates {
                true => self.file_description(tab, Verbosity::Long, &folders).unwrap_or_default(),
                false => String::new(),
            };
            ids.push(tab.model_id);
            labels.push(TabLabel { name: self.editor_name(tab), description, long_description });
        }
        if shorten_duplicates {
            shorten_tab_labels(&mut labels, std::path::MAIN_SEPARATOR_STR);
        }
        let descriptions = ids.into_iter().zip(labels).filter(|(_, label)| !label.description.is_empty()).map(|(id, label)| (id, label.description)).collect();
        self.editor_groups.tab_descriptions.borrow_mut().insert(group, (key, descriptions));
    }

    /// The tab's description as `refresh_tab_descriptions` last computed it for the drawing group.
    pub(super) fn tab_description(&self, model_id: u32) -> Option<String> {
        self.editor_groups.tab_descriptions.borrow().get(&self.editors.id).and_then(|(_, descriptions)| descriptions.get(&model_id).cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::editor_groups::tests::workbench_with;

    fn labels(tabs: &[(&str, &str, &str)]) -> Vec<TabLabel> {
        tabs.iter().map(|(name, description, long)| TabLabel { name: name.to_string(), description: description.to_string(), long_description: long.to_string() }).collect()
    }

    fn descriptions(labels: &[TabLabel]) -> Vec<&str> {
        labels.iter().map(|label| label.description.as_str()).collect()
    }

    #[test]
    fn tab_labels_describe_only_repeated_names() {
        let mut tabs = labels(&[("Cargo.toml", "demo", "~/p/demo"), ("Cargo.toml", "lib", "~/p/lib"), ("main.rs", "src", "~/p/src")]);
        shorten_tab_labels(&mut tabs, "/");
        assert_eq!(descriptions(&tabs), ["demo", "lib", ""]);
    }

    #[test]
    fn tab_labels_keep_the_part_of_the_path_that_differs() {
        let mut tabs = labels(&[("mod.rs", "crates/one/src", ""), ("mod.rs", "crates/two/src", "")]);
        shorten_tab_labels(&mut tabs, "/");
        assert_eq!(descriptions(&tabs), ["…/one/…", "…/two/…"]);
    }

    #[test]
    fn tab_labels_mark_the_workspace_root_as_dot() {
        let mut tabs = labels(&[("Cargo.toml", "", "~/p"), ("Cargo.toml", "demo", "~/p/demo")]);
        shorten_tab_labels(&mut tabs, "/");
        assert_eq!(descriptions(&tabs), ["./", "demo"]);
    }

    #[test]
    fn tab_labels_use_long_descriptions_when_medium_ones_clash() {
        // Two folders whose medium descriptions are the same, as `a.ts` in `src` of two folders of a multi-root workspace
        // with the same name.
        let mut tabs = labels(&[("a.ts", "src", "~/one/src"), ("a.ts", "src", "~/two/src")]);
        shorten_tab_labels(&mut tabs, "/");
        assert_eq!(descriptions(&tabs), ["~/one/…", "~/two/…"]);
    }

    #[test]
    fn tab_labels_drop_identical_descriptions() {
        let mut tabs = labels(&[("a.ts", "src", "~/p/src"), ("a.ts", "src", "~/p/src")]);
        shorten_tab_labels(&mut tabs, "/");
        assert_eq!(descriptions(&tabs), ["", ""]);
    }

    #[test]
    fn label_format_picks_verbosity_and_shortening() {
        assert_eq!(label_config(None), (Verbosity::Medium, true));
        assert_eq!(label_config(Some("default")), (Verbosity::Medium, true));
        assert_eq!(label_config(Some("short")), (Verbosity::Short, false));
        assert_eq!(label_config(Some("medium")), (Verbosity::Medium, false));
        assert_eq!(label_config(Some("long")), (Verbosity::Long, false));
    }

    /// Two `Cargo.toml` tabs draw the part of their paths that differs and a lone `main.rs` nothing; `labelFormat: short` gives every file tab its
    /// folder, after the change clears the cached descriptions.
    #[gpui::test]
    fn repeated_tab_names_draw_their_distinguishing_folder(cx: &mut gpui::TestAppContext) {
        let (dir, workbench, cx) = workbench_with("tab-descriptions", &[], cx);
        let files = ["demo/Cargo.toml", "lib/Cargo.toml", "src/main.rs"];
        workbench.update_in(cx, |workbench, window, cx| {
            for file in files {
                let path = dir.join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, "").unwrap();
                workbench.open_file(path, true, window, cx);
            }
        });
        cx.run_until_parked();
        let described = |workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| drop(window.draw(cx)));
            workbench.read_with(cx, |workbench, _| workbench.editors.editors.iter().map(|tab| workbench.tab_description(tab.model_id)).collect::<Vec<_>>())
        };
        // No workspace folder: the medium descriptions are whole paths, cut to their last folder (`…/demo`).
        let first = described(&workbench, cx);
        let ends = |description: &Option<String>, folder: &str| description.as_deref().is_some_and(|description| description.ends_with(folder));
        assert!(ends(&first[0], "demo") && ends(&first[1], "lib") && first[2].is_none(), "{first:?}");
        assert!(cx.debug_bounds("tab-description-0").is_some() && cx.debug_bounds("tab-description-2").is_none());
        workbench.update(cx, |workbench, cx| {
            let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
            workbench.settings = std::sync::Arc::new(std::sync::Mutex::new(settings));
            std::fs::create_dir_all(dir.join("User")).unwrap();
            std::fs::write(dir.join("User/settings.json"), r#"{ "workbench.editor.labelFormat": "short" }"#).unwrap();
            workbench.reload_changed_settings_files(cx);
        });
        assert_eq!(described(&workbench, cx), [Some("demo".to_owned()), Some("lib".to_owned()), Some("src".to_owned())]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
