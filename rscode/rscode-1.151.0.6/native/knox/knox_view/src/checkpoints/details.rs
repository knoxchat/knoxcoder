// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The details of a checkpoint (`checkpointDetails.ts`, `details.ts`): what it is, its files, and what changed since
//! another one.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use knox_types::checkpoint::CheckpointRef;
use knox_types::protocol::host::{CheckpointContent, CheckpointSnapshot, CompareCatalogEntry};
use knox_util::js;
use serde_json::Value;

use super::Node;
use super::diff::{CheckpointDiff, Content, DiffFile};
use super::diff_view::DiffView;
use super::tree::{Tree, folders_of};
use crate::session_list::parse_time;
use crate::text::Text;

/// The name of a checkpoint where one is chosen.
const NAME: usize = 48;

/// `1.5 KB`
pub fn format_size(bytes: u64) -> String {
    let mut size = bytes as f64;
    let mut unit = 0;
    let units = ["B", "KB", "MB", "GB"];
    while size >= 1024.0 && unit + 1 < units.len() {
        size /= 1024.0;
        unit += 1;
    }
    format!("{} {}", js::number_to_string(js::round(size * 10.0) / 10.0), units[unit])
}

/// The type of an image that is stored as bytes.
pub fn image_mime(path: &str, encoding: Option<&str>) -> Option<&'static str> {
    let extension = path.rsplit('.').next().filter(|_| encoding == Some("base64"))?.to_lowercase();
    Some(match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        _ => return None,
    })
}

/// A name of a checkpoint that fits in a list.
pub(crate) fn cut_name(name: &str) -> &str {
    js::truncate(name, NAME)
}

/// A checkpoint that others can be compared with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogEntry {
    pub id: String,
    pub description: String,
    pub time: Option<i64>,
}

impl CatalogEntry {
    /// Its description, or its id.
    pub fn name(&self) -> &str {
        if self.description.is_empty() { &self.id } else { &self.description }
    }
}

impl From<CompareCatalogEntry> for CatalogEntry {
    fn from(entry: CompareCatalogEntry) -> Self {
        Self { time: parse_time(&entry.date_created), id: entry.id, description: entry.description }
    }
}

impl From<&Node> for CatalogEntry {
    fn from(node: &Node) -> Self {
        Self { id: node.id.clone(), description: node.description.clone(), time: node.time }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DetailsTab {
    #[default]
    Basic,
    Files,
    Diff,
}

/// What the checkpoint is compared with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CompareTarget {
    #[default]
    Previous,
    Workspace,
    Checkpoint(String),
}

impl CompareTarget {
    /// The choices for the checkpoint `id`: the one before, the workspace, and every other one, the newest first.
    pub fn choices(id: &str, catalog: Vec<CatalogEntry>) -> Vec<(Self, Text)> {
        let mut others: Vec<CatalogEntry> = catalog.into_iter().filter(|entry| entry.id != id).collect();
        others.sort_by_key(|entry| std::cmp::Reverse(entry.time));
        let choice = |entry: CatalogEntry| {
            let name = cut_name(entry.name());
            let label = if name.len() < entry.name().len() { format!("{name}…") } else { name.to_string() };
            (Self::Checkpoint(entry.id), Text::Plain(label))
        };
        let first = [(Self::Previous, Text::key("previousCheckpointOption")), (Self::Workspace, Text::key("currentWorkspaceOption"))];
        first.into_iter().chain(others.into_iter().map(choice)).collect()
    }
}

/// A file as the checkpoint has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub path: String,
    pub text: Arc<str>,
    encoding: Option<String>,
    is_deleted: bool,
    size: u64,
    pub modified: Option<i64>,
}

impl Snapshot {
    fn new(file: CheckpointSnapshot, created: Option<i64>) -> Self {
        let text: Arc<str> = file.content.unwrap_or_default().into();
        Self {
            path: file.relative_path,
            encoding: file.encoding,
            is_deleted: file.deleted == Some(true),
            size: file.size.unwrap_or_else(|| js::len(&text) as u64),
            modified: file.last_modified.map_or(created, |modified| parse_time(&modified)),
            text,
        }
    }

    /// It has no text to show or copy.
    pub fn is_binary(&self) -> bool {
        self.encoding.as_deref() == Some("base64")
    }

    pub fn image_mime(&self) -> Option<&'static str> {
        image_mime(&self.path, self.encoding.as_deref())
    }

    pub fn size_label(&self) -> String {
        format_size(self.size)
    }

    /// Below an image, or instead of a binary file.
    pub fn binary_label(&self) -> Text {
        let key = if self.image_mime().is_some() { "binaryImagePreview" } else { "binaryFileSize" };
        Text::with(key, &[("size", &self.size_label())])
    }

    pub fn kind_label(&self) -> Text {
        let extension = self.path.rsplit('.').next().unwrap_or_default().to_lowercase();
        match extension {
            _ if self.is_binary() => Text::key("binaryLabel"),
            extension if extension.is_empty() => Text::Plain("plaintext".into()),
            extension => Text::Plain(extension),
        }
    }

    fn content(&self) -> Option<Content> {
        (!self.is_deleted).then(|| Content { text: self.text.clone(), encoding: self.encoding.clone() })
    }
}

/// The message that the checkpoint was made for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Context {
    pub is_user: bool,
    pub text: String,
    /// Its place in the chat, from 1.
    pub number: u32,
    pub time: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Description {
    None,
    Plain(String),
    /// Pretty-printed.
    Json(String),
    /// It looks like JSON that was cut.
    BrokenJson(String),
}

impl Description {
    fn new(text: &str) -> Self {
        if text.is_empty() {
            return Self::None;
        }
        if let Some(json) = serde_json::from_str::<Value>(text).ok().and_then(|value| js::stringify_pretty(&value).ok()) {
            return Self::Json(json);
        }
        let is_broken = text.contains(r#""type""#) || text.contains(r#""text""#) || text.starts_with('{');
        if is_broken { Self::BrokenJson(text.into()) } else { Self::Plain(text.into()) }
    }
}

#[derive(Clone, Debug)]
pub struct Details {
    pub id: String,
    pub description: Description,
    pub created: Option<i64>,
    pub workspace_path: Option<String>,
    pub message_id: Option<String>,
    pub context: Option<Context>,
    pub files: Vec<Snapshot>,
    pub tree: Tree,
    own: CheckpointRef,
}

impl From<CheckpointContent> for Details {
    fn from(content: CheckpointContent) -> Self {
        let created = parse_time(&content.created);
        let files = content.file_snapshots.into_iter().filter(|file| !file.relative_path.is_empty());
        let files: Vec<Snapshot> = files.map(|file| Snapshot::new(file, created)).collect();
        let context = content.conversation_context.map(|context| Context {
            is_user: context.role == "user",
            text: context.message_content,
            number: context.index + 1,
            time: parse_time(&context.timestamp),
        });
        Self {
            description: Description::new(&content.description),
            tree: Tree::new(&files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>()),
            created,
            workspace_path: content.workspace_path.filter(|path| !path.is_empty()),
            message_id: content.message_id.filter(|id| !id.is_empty()),
            context,
            files,
            own: CheckpointRef { id: content.id.clone(), description: content.description, created: content.created },
            id: content.id,
        }
    }
}

impl Details {
    /// What changed since `old`, from the files they hold, for a host that cannot rebuild both sides (K-12).
    pub(crate) fn diff_from(&self, old: &Self) -> CheckpointDiff {
        fn by_path(details: &Details) -> HashMap<&str, &Snapshot> {
            details.files.iter().map(|file| (file.path.as_str(), file)).collect()
        }
        let (before, after) = (by_path(old), by_path(self));
        let paths: BTreeSet<&str> = before.keys().chain(after.keys()).copied().collect();
        let content = |files: &HashMap<&str, &Snapshot>, path: &str| files.get(path).and_then(|file| file.content());
        let files = paths.into_iter().map(|path| DiffFile::new(path.into(), "", None, content(&before, path), content(&after, path)));
        CheckpointDiff::new(old.own.clone(), self.own.clone(), files)
    }
}

/// The dialog. It shows as soon as `details` are there.
#[derive(Clone, Debug, Default)]
pub struct DetailsDialog {
    pub id: String,
    pub details: Option<Arc<Details>>,
    pub tab: DetailsTab,
    selected: Option<usize>,
    open_folders: HashSet<String>,
    /// The entries of the file tree that are not in a closed folder.
    pub tree_rows: Arc<Vec<usize>>,
    pub target: CompareTarget,
    pub is_diff_loading: bool,
    /// `None` after loading: there is nothing before this checkpoint.
    pub diff: Option<DiffView>,
    /// The file that is restored alone.
    pub restoring: Option<String>,
    pub wraps: bool,
    /// The file was copied just now.
    pub is_copied: bool,
}

impl DetailsDialog {
    pub(crate) fn new(id: &str) -> Self {
        Self { id: id.into(), ..Self::default() }
    }

    pub(crate) fn show(&mut self, details: Details) {
        self.tab = if details.files.is_empty() { DetailsTab::Basic } else { DetailsTab::Files };
        self.selected = (!details.files.is_empty()).then_some(0);
        self.open_folders = details.files.first().map(|file| folders_of(&file.path)).unwrap_or_default().into_iter().collect();
        self.details = Some(Arc::new(details));
        self.lay_out();
    }

    fn lay_out(&mut self) {
        let rows = self.details.as_ref().map(|details| details.tree.visible(|path| self.open_folders.contains(path)));
        self.tree_rows = Arc::new(rows.unwrap_or_default());
    }

    pub fn is_enabled(&self, tab: DetailsTab) -> bool {
        match tab {
            DetailsTab::Basic => true,
            DetailsTab::Files => self.details.as_ref().is_some_and(|details| !details.files.is_empty()),
            DetailsTab::Diff => self.diff.is_some() || self.is_diff_loading,
        }
    }

    pub fn file(&self) -> Option<&Snapshot> {
        self.details.as_ref()?.files.get(self.selected?)
    }

    pub fn is_selected(&self, file: usize) -> bool {
        self.selected == Some(file)
    }

    pub fn is_folder_open(&self, path: &str) -> bool {
        self.open_folders.contains(path)
    }

    /// Selects a file, or opens or closes a folder.
    pub(crate) fn click(&mut self, entry: usize) {
        let Some(entry) = self.details.as_ref().and_then(|details| details.tree.entries().get(entry)) else { return };
        if entry.file.is_some() {
            (self.selected, self.is_copied) = (entry.file, false);
            return;
        }
        let path = entry.path.clone();
        if !self.open_folders.remove(&path) {
            self.open_folders.insert(path);
        }
        self.lay_out();
    }
}

/// The width of the file tree beside a file.
pub const TREE_WIDTH: f64 = 320.0;
const LEAST_TREE_WIDTH: f64 = 200.0;
const MOST_TREE_WIDTH: f64 = 500.0;

/// While the user drags: at most 60 % of the dialog, and 15 % or more.
pub fn tree_width(width: f64, dialog: f64) -> f64 {
    let (least, most) = (LEAST_TREE_WIDTH.max(dialog * 0.15), MOST_TREE_WIDTH.min(dialog * 0.6));
    js::round(width.min(most).max(least))
}

/// As it was saved.
pub(crate) fn saved_tree_width(saved: Option<String>) -> f64 {
    saved.and_then(|width| width.parse().ok()).filter(|width: &f64| width.is_finite()).unwrap_or(TREE_WIDTH).clamp(LEAST_TREE_WIDTH, MOST_TREE_WIDTH)
}

#[cfg(test)]
mod tests {
    use knox_types::protocol::host::ConversationContext;

    use super::*;
    use crate::checkpoints::diff::FileStatus;
    use crate::text::assert_translated;

    fn content(id: &str, files: &[(&str, &str)]) -> CheckpointContent {
        let file = |(path, text): &(&str, &str)| CheckpointSnapshot { relative_path: (*path).into(), content: Some((*text).into()), ..Default::default() };
        CheckpointContent {
            id: id.into(),
            description: "d".into(),
            created: "2026-01-01T00:00:00.000Z".into(),
            file_snapshots: files.iter().map(file).collect(),
            ..Default::default()
        }
    }

    /// K-07
    #[test]
    fn what_the_host_answers() {
        let details = Details::from(content("cp", &[("src/lib/a.ts", "abc"), ("", "")]));
        assert_eq!(details.files.len(), 1);
        assert_eq!((details.files[0].size_label().as_str(), details.files[0].modified), ("3 B", Some(1_767_225_600_000)));
        assert_eq!(details.files[0].kind_label(), Text::Plain("ts".into()));
        let context = ConversationContext { message_content: "Hi".into(), role: "user".into(), timestamp: "bad".into(), index: 4 };
        let details = Details::from(CheckpointContent { conversation_context: Some(context), workspace_path: Some(String::new()), ..content("cp", &[]) });
        assert_eq!((details.context, details.workspace_path), (Some(Context { is_user: true, text: "Hi".into(), number: 5, time: None }), None));
    }

    #[test]
    fn the_dialog() {
        let mut dialog = DetailsDialog::default();
        dialog.show(Details::from(content("cp", &[("src/lib/a.ts", "abc"), ("src/b.ts", ""), ("docs/c.md", "")])));
        assert_eq!((dialog.tab, dialog.file().unwrap().path.as_str()), (DetailsTab::Files, "src/lib/a.ts"));
        let names = |dialog: &DetailsDialog| {
            let details = dialog.details.clone().unwrap();
            dialog.tree_rows.iter().map(|row| details.tree.entries()[*row].name.clone()).collect::<Vec<_>>()
        };
        assert_eq!(names(&dialog), ["docs", "src", "lib", "a.ts", "b.ts"], "the first file shows in its folders");
        dialog.click(0);
        assert_eq!(names(&dialog)[1], "c.md");
        dialog.click(1);
        assert_eq!((dialog.file().unwrap().path.as_str(), dialog.is_selected(2)), ("docs/c.md", true));
        dialog.click(2);
        assert_eq!((names(&dialog).len(), dialog.is_folder_open("src")), (3, false));
        let is_enabled = |dialog: &DetailsDialog| [DetailsTab::Basic, DetailsTab::Files, DetailsTab::Diff].map(|tab| dialog.is_enabled(tab));
        assert_eq!(is_enabled(&dialog), [true, true, false]);
        dialog.show(Details::from(content("cp", &[])));
        dialog.is_diff_loading = true;
        assert_eq!((dialog.tab, dialog.file(), is_enabled(&dialog)), (DetailsTab::Basic, None, [true, false, true]));
    }

    /// K-12
    #[test]
    fn a_diff_of_the_files_that_two_checkpoints_hold() {
        let old = Details::from(content("old", &[("a.ts", "x\n"), ("gone.ts", "y"), ("removed.ts", "z")]));
        let mut new = content("new", &[("a.ts", "x\nz\n"), ("b.ts", "b"), ("removed.ts", "")]);
        new.file_snapshots[2].deleted = Some(true);
        let diff = Details::from(new).diff_from(&old);
        let files: Vec<_> = diff.files.iter().map(|file| (file.path.as_str(), file.status)).collect();
        assert_eq!(files, [("a.ts", FileStatus::Modified), ("b.ts", FileStatus::Added), ("gone.ts", FileStatus::Deleted), ("removed.ts", FileStatus::Deleted)]);
        assert_eq!((diff.old.id.as_str(), diff.new.id.as_str(), diff.files[0].additions), ("old", "new", 1));
    }

    #[test]
    fn choices_to_compare_with() {
        let entry = |id: &str, description: String, time| CatalogEntry { id: id.into(), description, time: Some(time) };
        let catalog = vec![entry("a", "A".into(), 1), entry("b", String::new(), 2), entry("c", "é".repeat(50), 3), entry("d", "D".repeat(48), 0)];
        let choices = CompareTarget::choices("a", catalog);
        let labels: Vec<_> = choices.iter().map(|(_, label)| label.clone()).collect();
        assert_translated(["previousCheckpointOption", "currentWorkspaceOption"]);
        assert_eq!(labels[2..], [format!("{}…", "é".repeat(48)), "b".into(), "D".repeat(48)].map(Text::Plain));
        assert_eq!(choices[2].0, CompareTarget::Checkpoint("c".into()));
    }

    #[test]
    fn descriptions() {
        for (text, expected) in [
            ("", Description::None),
            ("Before edit", Description::Plain("Before edit".into())),
            (r#"{"b":1,"a":[]}"#, Description::Json("{\n  \"b\": 1,\n  \"a\": []\n}".into())),
            (r#"{"type":"te"#, Description::BrokenJson(r#"{"type":"te"#.into())),
            (r#"x "text" y"#, Description::BrokenJson(r#"x "text" y"#.into())),
        ] {
            assert_eq!(Description::new(text), expected);
        }
    }

    #[test]
    fn sizes_images_and_widths() {
        assert_eq!([0, 512, 1536, 1024 * 1024, 5_000_000_000_000].map(format_size), ["0 B", "512 B", "1.5 KB", "1 MB", "4656.6 GB"]);
        assert_eq!(
            [image_mime("logo.PNG", Some("base64")), image_mime("logo.png", Some("utf8")), image_mime("a.bin", Some("base64"))],
            [Some("image/png"), None, None]
        );
        assert_eq!([tree_width(50.0, 1000.0), tree_width(900.0, 1000.0), tree_width(450.0, 600.0)], [200.0, 500.0, 360.0]);
        assert_eq!([None, Some("50"), Some("410"), Some("x")].map(|saved| saved_tree_width(saved.map(String::from))), [320.0, 200.0, 410.0, 320.0]);
        let file = |path: &str, encoding: &str| {
            Snapshot::new(CheckpointSnapshot { relative_path: path.into(), encoding: Some(encoding.into()), size: Some(2048), ..Default::default() }, None)
        };
        assert_translated(["binaryImagePreview", "binaryFileSize", "binaryLabel"]);
        assert_eq!(file("a.png", "base64").binary_label(), Text::with("binaryImagePreview", &[("size", &"2 KB")]));
        assert_eq!((file("a.zip", "base64").kind_label(), file("Makefile", "utf8").kind_label()), (Text::key("binaryLabel"), Text::Plain("makefile".into())));
    }
}
