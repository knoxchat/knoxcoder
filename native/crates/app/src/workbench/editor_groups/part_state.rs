//! editorPart.ts `saveState` and `doCreateGridControlWithPreviousState`: the grid and each group's file editors in
//! the workspace memento `memento/workbench.parts.editor` under `editorpart.state`, in upstream's shape
//! (`ISerializedGrid` of `ISerializedEditorGroupModel` leaves, file editors as `workbench.editors.files.fileEditorInput`).
//! Upstream saves on shutdown; the port saves on each editor change, as the editor history does.
// Not ported yet: editors other than file, untitled text, webview panel, notebook, interactive and REPL editors
// (upstream serializes every editor with a serializer), locked groups.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::super::Workbench;
use super::super::notebooks::{NotebookInput, NotebookRestore};
use super::super::terminal_editor::{TERMINAL_EDITOR_INPUT, TERMINAL_EDITOR_SCHEME};
use super::super::webview_panels::WEBVIEW_INPUT;
use super::MAIN_PART;
use crate::editor_grid::{EditorGrid, Orientation, SerializedNode};

const MEMENTO_KEY: &str = "memento/workbench.parts.editor";
const STATE_KEY: &str = "editorpart.state";
/// editorParts.ts `EDITOR_PARTS_UI_STATE_STORAGE_KEY`.
const PARTS_STATE_KEY: &str = "editorparts.state";
/// editorsObserver.ts `EditorsObserver.STORAGE_KEY`.
const EDITORS_MRU_KEY: &str = "editors.mru";
const FILE_EDITOR_INPUT: &str = "workbench.editors.files.fileEditorInput";
/// untitledTextEditorInput.ts `UntitledTextEditorInput.ID`.
const UNTITLED_EDITOR_INPUT: &str = "workbench.editors.untitledEditorInput";
/// editorWalkThrough.ts `EditorWalkThroughInputSerializer.ID`.
const PLAYGROUND_INPUT: &str = "workbench.editors.walkThroughInput";

impl Workbench {
    /// The main part's state, and the editor windows' (editorParts.ts `saveState`: none without editor windows).
    pub(in crate::workbench) fn save_editor_part_state(&mut self) {
        let state = self.in_part(MAIN_PART, |workbench| workbench.part_state(MAIN_PART));
        let parts = self.auxiliary_parts_state();
        let editors_mru = self.in_part(MAIN_PART, |workbench| workbench.serialized_editors_mru(MAIN_PART));
        let mut storage = self.workspace_storage.lock().unwrap();
        let mut memento: Value = storage.get(MEMENTO_KEY).and_then(|stored| serde_json::from_str(stored).ok()).unwrap_or_else(|| json!({}));
        if memento[STATE_KEY] != state || memento.get(PARTS_STATE_KEY) != parts.as_ref() {
            memento[STATE_KEY] = state;
            match parts {
                Some(parts) => memento[PARTS_STATE_KEY] = parts,
                None => drop(memento.as_object_mut().and_then(|memento| memento.remove(PARTS_STATE_KEY))),
            }
            storage.set(MEMENTO_KEY, memento.to_string());
        }
        let stored_mru: Option<Value> = storage.get(EDITORS_MRU_KEY).and_then(|stored| serde_json::from_str(stored).ok());
        if stored_mru.as_ref() != Some(&editors_mru) {
            storage.set(EDITORS_MRU_KEY, editors_mru.to_string());
        }
    }

    /// editorsObserver.ts `saveState`: the interleaved cross-group MRU order of serializable editors.
    fn serialized_editors_mru(&self, part: u32) -> Value {
        let untitled = self.setting("files.hotExit") != "off";
        let mut entries: Vec<(u64, u32, usize)> = Vec::new();
        for group in self.part_groups(part) {
            let mut serialized_index = 0usize;
            for editor in self.editors.group_tabs(group).0 {
                if self.serialized_editor(editor, untitled).is_none() {
                    continue;
                }
                entries.push((editor.last_active, group, serialized_index));
                serialized_index += 1;
            }
        }
        entries.sort_by(|a, b| b.0.cmp(&a.0));
        json!({ "entries": entries.into_iter().map(|(_, group, index)| json!({ "groupId": group, "index": index })).collect::<Vec<_>>() })
    }

    /// The stored editor windows' state.
    pub(in crate::workbench) fn stored_editor_parts_state(&self) -> Option<Value> {
        let stored = self.workspace_storage.lock().unwrap().get(MEMENTO_KEY).and_then(|stored| serde_json::from_str::<Value>(stored).ok())?;
        stored.get(PARTS_STATE_KEY).cloned()
    }

    /// `EditorPart.createState` of `part`, whose layout is in the fields.
    pub(in crate::workbench) fn part_state(&self, part: u32) -> Value {
        let groups: Vec<u32> = self.part_groups(part);
        let (root, orientation, width, height) = match &self.editor_groups.grid {
            Some(grid) => grid.serialize(),
            None => {
                let size = self.editor_groups.part_bounds.get().size;
                (SerializedNode::Branch { children: vec![SerializedNode::Leaf { group: groups[0], size: size.height }], size: size.width }, Orientation::Vertical, size.width, size.height)
            }
        };
        let mru: Vec<u32> = self.editors.group_ids_mru().into_iter().filter(|group| self.part_of_group(*group) == Some(part)).collect();
        json!({
            "serializedGrid": { "root": self.serialized_node(&root), "orientation": orientation_number(orientation), "width": width, "height": height },
            "activeGroup": mru[0],
            "mostRecentActiveGroups": mru,
        })
    }

    fn serialized_node(&self, node: &SerializedNode) -> Value {
        match node {
            SerializedNode::Leaf { group, size } => json!({ "type": "leaf", "data": self.serialized_group(*group), "size": size }),
            SerializedNode::Branch { children, size } => json!({ "type": "branch", "data": children.iter().map(|child| self.serialized_node(child)).collect::<Vec<_>>(), "size": size }),
        }
    }

    /// `EditorGroupModel.serialize`: the file editors, with hot exit on (untitledTextEditorHandler.ts
    /// `canSerialize`) the untitled ones, and the webview panels that persist, in tab order, their MRU and the
    /// preview editor and the last sticky one by index.
    fn serialized_group(&self, group: u32) -> Value {
        let untitled = self.setting("files.hotExit") != "off";
        let mut editors = Vec::new();
        let mut serialized = Vec::new();
        for editor in self.editors.group_tabs(group).0 {
            let Some(entry) = self.serialized_editor(editor, untitled) else { continue };
            editors.push(editor);
            serialized.push(entry);
        }
        let by_recency = self.editors.group_editors_by_recency(group);
        let mru: Vec<usize> = by_recency.iter().filter_map(|recent| editors.iter().position(|editor| editor.model_id == recent.model_id)).collect();
        let preview = editors.iter().position(|editor| editor.preview);
        let sticky = editors.iter().filter(|editor| editor.sticky).count().checked_sub(1);
        let locked = self.editors.locked.contains(&group).then_some(true);
        json!({ "id": group, "editors": serialized, "mru": mru, "preview": preview, "sticky": sticky, "locked": locked })
    }

    /// `IEditorSerializer.serialize` of one editor; `None` for one that is not restored.
    pub(in crate::workbench) fn serialized_editor(&self, editor: &crate::editor::OpenEditor, untitled: bool) -> Option<Value> {
        if let Some(notebook) = self.notebook_editor_input(editor) {
            return Some(notebook);
        }
        if let Some(page) = crate::workbench::knox::Page::of(editor) {
            return Some(self.serialized_knox_page(page));
        }
        let document = editor.document();
        match document.scheme.as_str() {
            scheme if crate::editor::on_disk(scheme) => Some(json!({ "id": FILE_EDITOR_INPUT, "value": json!({ "resourceJSON": document.uri() }).to_string() })),
            // `EditorWalkThroughInputSerializer.serialize` is ''.
            super::super::welcome_page::WALKTHROUGH_SCHEME if self.is_playground(editor) => Some(json!({ "id": PLAYGROUND_INPUT, "value": "" })),
            TERMINAL_EDITOR_SCHEME => self.serialized_terminal_editor(editor),
            "untitled" if untitled => {
                let resource = json!({ "$mid": 1, "scheme": "untitled", "path": document.path.to_string_lossy() });
                Some(json!({ "id": UNTITLED_EDITOR_INPUT, "value": json!({ "resourceJSON": resource, "modeId": document.language_id }).to_string() }))
            }
            _ => self.serialized_webview_editor(editor).map(|webview| json!({ "id": WEBVIEW_INPUT, "value": webview.to_string() })),
        }
    }

    /// The stored grid and its groups' file editors, in place of the one empty group a window starts with. layout.ts
    /// `shouldRestoreEditors`: never with `workbench.editor.restoreEditors` off (rscode#93).
    pub(in crate::workbench) fn restore_editor_part_state(&mut self) {
        if self.setting("workbench.editor.restoreEditors") == false {
            return;
        }
        let stored = self.workspace_storage.lock().unwrap().get(MEMENTO_KEY).and_then(|stored| serde_json::from_str::<Value>(stored).ok());
        let Some(state) = stored.map(|memento| memento[STATE_KEY].clone()).filter(|state| !state["serializedGrid"].is_null()) else { return };
        if self.editors.has_several_groups() || !self.editors.editors.is_empty() {
            return;
        }
        self.restore_part_state(MAIN_PART, &state);
        self.editors.columns = if self.part_groups(MAIN_PART).len() > 1 { self.groups_in_grid_order() } else { Vec::new() };
        self.send_host_changes();
    }

    /// `doCreateGridControlWithPreviousState` of `part`, whose one empty group is the active one.
    pub(in crate::workbench) fn restore_part_state(&mut self, part: u32, state: &Value) {
        let grid = &state["serializedGrid"];
        let mut leaves = Vec::new();
        let root = parse_node(&grid["root"], &mut leaves);
        // Group ids are the port's: the first leaf takes the part's group, the others new ones.
        let mut ids = Vec::new();
        for (index, _) in leaves.iter().enumerate() {
            ids.push(if index == 0 { self.editors.id } else { self.editors.add_group(false) });
        }
        let root = remap(root, &ids);
        // The grid goes in first: it tells the groups' part as they activate.
        if ids.len() > 1 || part != MAIN_PART {
            let orientation = if grid["orientation"] == 1 { Orientation::Horizontal } else { Orientation::Vertical };
            let (width, height) = (grid["width"].as_f64().unwrap_or(0.) as f32, grid["height"].as_f64().unwrap_or(0.) as f32);
            self.in_part(part, |workbench| workbench.editor_groups.grid = Some(EditorGrid::deserialize(root, orientation, width, height)));
        }
        let mut opened_by_leaf = Vec::with_capacity(leaves.len());
        for (leaf, id) in leaves.iter().zip(&ids) {
            self.activate_group(*id);
            opened_by_leaf.push(self.restore_group(leaf));
        }
        let editors_mru_entries: Option<Vec<(u64, usize)>> = (part == MAIN_PART)
            .then(|| {
                let stored = self.workspace_storage.lock().unwrap().get(EDITORS_MRU_KEY).and_then(|stored| serde_json::from_str::<Value>(stored).ok())?;
                let entries: Vec<(u64, usize)> = stored["entries"]
                    .as_array()?
                    .iter()
                    .filter_map(|entry| Some((entry["groupId"].as_u64()?, entry["index"].as_u64()? as usize)))
                    .collect();
                (!entries.is_empty()).then_some(entries)
            })
            .flatten();
        let stored_mru: Vec<u32> = state["mostRecentActiveGroups"].as_array().into_iter().flatten().filter_map(|group| group.as_u64()).map(|group| group as u32).collect();
        // Restore active group order; when `editors.mru` is absent, fall back to editorsObserver.ts `loadState`
        // by replaying each group's MRU from least recently active group to most recent.
        for stored in stored_mru.iter().rev() {
            if let Some(index) = leaves.iter().position(|leaf| leaf["id"].as_u64() == Some(*stored as u64)) {
                self.activate_group(ids[index]);
                if editors_mru_entries.is_none() && stored_mru.len() > 1 {
                    self.editors.restore_group_recency();
                }
            }
        }
        if let Some(entries) = editors_mru_entries {
            for (stored_group, stored_index) in entries.into_iter().rev() {
                if let Some(leaf_index) = leaves.iter().position(|leaf| leaf["id"].as_u64() == Some(stored_group))
                    && let Some(live_index) = opened_by_leaf[leaf_index].iter().position(|&opened| opened == stored_index)
                {
                    self.editors.mark_editor_recent(ids[leaf_index], live_index);
                }
            }
        }
    }

    fn restore_group(&mut self, group: &Value) -> Vec<usize> {
        let mut opened = Vec::new();
        let active = group["mru"][0].as_u64();
        // `deserialize`: the editors up to index `sticky` are sticky.
        let is_sticky = |index: usize| group["sticky"].as_u64().is_some_and(|sticky| index as u64 <= sticky);
        for (index, editor) in group["editors"].as_array().into_iter().flatten().enumerate() {
            let value: Value = editor["value"].as_str().and_then(|value| serde_json::from_str(value).ok()).unwrap_or_default();
            // Notebook, interactive and REPL editors resolve their notebook first (notebooks.rs).
            if let Some(input) = NotebookInput::parse(editor["id"].as_str().unwrap_or_default(), &value) {
                let preview = group["preview"].as_u64() == Some(index as u64);
                self.notebook_views.restores.push(NotebookRestore { group: self.editors.id, index, preview, sticky: is_sticky(index), active: active == Some(index as u64), input });
                continue;
            }
            let resource = &value["resourceJSON"];
            let path = match resource["scheme"] == "file" {
                true => resource["path"].is_string().then(|| PathBuf::from(crate::uri::json_fs_path(resource))),
                false => resource["path"].as_str().map(PathBuf::from),
            };
            let document = match (editor["id"].as_str(), path) {
                // A file deleted since is left out, as `FileEditorInput` would show its error placeholder.
                (Some(FILE_EDITOR_INPUT), Some(path)) => match self.read_document(value["resourceJSON"]["scheme"].as_str().unwrap_or("file"), &path) {
                    Ok(document) => document,
                    Err(_) => continue,
                },
                // Its text comes from its backup (backup_tracker.rs `restore_backups`).
                (Some(UNTITLED_EDITOR_INPUT), Some(path)) => crate::editor::TextDocument::untitled(&path, "", value["modeId"].as_str(), &self.languages, &self.settings.lock().unwrap()),
                (Some(PLAYGROUND_INPUT), _) => self.new_playground_document(),
                (Some(input), _) if self.knox_is_on() && let Some(page) = crate::workbench::knox::Page::of_input(input) => self.new_knox_document(page),
                (Some(TERMINAL_EDITOR_INPUT), _) => match self.revive_terminal_editor(&value) {
                    Some(document) => document,
                    None => continue,
                },
                (Some(WEBVIEW_INPUT), _) => match self.restore_webview_editor(&value) {
                    Some(document) => document,
                    None => continue,
                },
                _ => continue,
            };
            self.editors.open(document, group["preview"].as_u64() == Some(index as u64));
            if is_sticky(index) {
                let active = self.editors.active_index().expect("the editor just opened");
                self.editors.stick(active);
            }
            opened.push(index);
        }
        let mru = group["mru"].as_array().into_iter().flatten().filter_map(|index| index.as_u64());
        let mru: Vec<usize> = mru.filter_map(|index| opened.iter().position(|opened| *opened as u64 == index)).collect();
        for index in mru.into_iter().rev() {
            self.editors.activate(index);
        }
        // EditorsObserver starts listening for opens after restoration. A restored group locks as stored.
        self.editors.opened_editor = None;
        self.editors.opened_first_editor = None;
        if group["locked"] == true {
            self.editors.locked.insert(self.editors.id);
        }
        opened
    }
}

fn orientation_number(orientation: Orientation) -> u8 {
    match orientation {
        Orientation::Vertical => 0,
        Orientation::Horizontal => 1,
    }
}

/// sash.ts `Orientation`: VERTICAL 0, HORIZONTAL 1.
/// The node with its leaves numbered in order; `leaves` gets each leaf's group data.
fn parse_node(node: &Value, leaves: &mut Vec<Value>) -> SerializedNode {
    let size = node["size"].as_f64().unwrap_or(0.) as f32;
    match node["type"].as_str() {
        Some("branch") => SerializedNode::Branch { children: node["data"].as_array().into_iter().flatten().map(|child| parse_node(child, leaves)).collect(), size },
        _ => {
            leaves.push(node["data"].clone());
            SerializedNode::Leaf { group: leaves.len() as u32 - 1, size }
        }
    }
}

fn remap(node: SerializedNode, ids: &[u32]) -> SerializedNode {
    match node {
        SerializedNode::Leaf { group, size } => SerializedNode::Leaf { group: ids[group as usize], size },
        SerializedNode::Branch { children, size } => SerializedNode::Branch { children: children.into_iter().map(|child| remap(child, ids)).collect(), size },
    }
}
