// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The editor as the tools of an agent in a worktree see it. 2.x moved the paths of nine methods and let the others answer for the
//! workspace of the user.

use super::Worktree;
use crate::folders::display;
use crate::layer::{IdeLayer, Layered};
use anyhow::Result;
use async_trait::async_trait;
use indexmap::IndexMap;
use knox_types::*;
use knox_util::{git, uri};
use std::path::Path;
use std::sync::Arc;

pub(super) fn in_worktree(worktree: Worktree, editor: Arc<dyn Ide>, shows_files: bool) -> Arc<dyn Ide> {
    Arc::new(Layered(Moved { worktree, editor, shows_files }))
}

struct Moved {
    worktree: Worktree,
    editor: Arc<dyn Ide>,
    /// Whether the user sees the files that the agent opens.
    shows_files: bool,
}

impl Moved {
    fn map(&self, path_or_uri: &str) -> String {
        self.worktree.map(path_or_uri)
    }

    fn location(&self, Location { filepath, position }: Location) -> Location {
        Location { filepath: self.map(&filepath), position }
    }

    /// A language server that works in the workspace of the user names the files there.
    fn ranges(&self, found: Vec<RangeInFile>) -> Vec<RangeInFile> {
        found.into_iter().map(|RangeInFile { filepath, range }| RangeInFile { filepath: self.map(&filepath), range }).collect()
    }

    fn symbols(&self, found: Vec<LspSymbol>) -> Vec<LspSymbol> {
        let moved = |symbol: LspSymbol| LspSymbol {
            filepath: symbol.filepath.as_deref().map(|path| self.map(path)),
            children: symbol.children.map(|children| self.symbols(children)),
            ..symbol
        };
        found.into_iter().map(moved).collect()
    }

    fn callable(&self, item: CallHierarchyItem) -> CallHierarchyItem {
        CallHierarchyItem { filepath: self.map(&item.filepath), ..item }
    }

    fn calls(&self, found: Vec<CallHierarchyCall>) -> Vec<CallHierarchyCall> {
        let moved = |call: CallHierarchyCall| CallHierarchyCall {
            from: call.from.map(|item| self.callable(item)),
            to: call.to.map(|item| self.callable(item)),
            from_ranges: call.from_ranges,
        };
        found.into_iter().map(moved).collect()
    }
}

#[async_trait]
impl IdeLayer for Moved {
    fn inner(&self) -> &Arc<dyn Ide> {
        &self.editor
    }

    async fn workspace_dirs(&self) -> Result<Vec<String>> {
        Ok(vec![self.worktree.worktree_uri.clone()])
    }

    async fn file_exists(&self, uri: &str) -> Result<bool> {
        self.editor.file_exists(&self.map(uri)).await
    }
    async fn read_file(&self, uri: &str) -> Result<String> {
        self.editor.read_file(&self.map(uri)).await
    }
    async fn read_range_in_file(&self, uri: &str, range: Range) -> Result<String> {
        self.editor.read_range_in_file(&self.map(uri), range).await
    }
    async fn open_document_text(&self, uri: &str) -> Result<Option<String>> {
        self.editor.open_document_text(&self.map(uri)).await
    }
    async fn write_file(&self, uri: &str, contents: &str) -> Result<()> {
        self.editor.write_file(&self.worktree.to_write(uri)?, contents).await
    }
    async fn save_file(&self, uri: &str) -> Result<()> {
        self.editor.save_file(&self.worktree.to_write(uri)?).await
    }
    async fn remove_file(&self, path: &str) -> Result<()> {
        self.editor.remove_file(&self.worktree.to_write(path)?).await
    }
    async fn open_file(&self, path: &str) -> Result<()> {
        if self.shows_files { self.editor.open_file(&self.map(path)).await } else { Ok(()) }
    }
    async fn show_lines(&self, uri: &str, start_line: u32, end_line: u32) -> Result<()> {
        if self.shows_files { self.editor.show_lines(&self.map(uri), start_line, end_line).await } else { Ok(()) }
    }
    async fn list_dir(&self, dir: &str) -> Result<Vec<(String, FileType)>> {
        self.editor.list_dir(&self.map(dir)).await
    }
    /// The caller finds them under the names it asked for.
    async fn file_stats(&self, files: &[String]) -> Result<IndexMap<String, FileStats>> {
        let moved: Vec<String> = files.iter().map(|file| self.map(file)).collect();
        let mut stats = self.editor.file_stats(&moved).await?;
        Ok(files.iter().zip(&moved).filter_map(|(file, moved)| Some((file.clone(), stats.shift_remove(moved)?))).collect())
    }

    async fn open_files(&self) -> Result<Vec<String>> {
        Ok(self.editor.open_files().await?.iter().map(|file| self.map(file)).collect())
    }
    async fn pinned_files(&self) -> Result<Vec<String>> {
        Ok(self.editor.pinned_files().await?.iter().map(|file| self.map(file)).collect())
    }
    /// The user looks at the file in the workspace; the agent has another version of it.
    async fn current_file(&self) -> Result<Option<CurrentFile>> {
        let Some(file) = self.editor.current_file().await? else { return Ok(None) };
        let path = self.map(&file.path);
        if file.is_untitled || path == file.path || !self.editor.file_exists(&path).await? {
            return Ok(Some(file));
        }
        Ok(Some(CurrentFile { contents: self.editor.read_file(&path).await?, path, ..file }))
    }

    async fn search_results(&self, query: &str, options: SearchOptions) -> Result<String> {
        let path = Some(self.map(options.path.as_deref().filter(|path| !path.is_empty()).unwrap_or(".")));
        self.editor.search_results(query, SearchOptions { path, ..options }).await
    }
    async fn subprocess(&self, command: &str, cwd: Option<&str>) -> Result<(String, String)> {
        let cwd = cwd.filter(|cwd| !cwd.is_empty()).map_or_else(|| self.worktree.worktree_path.clone(), |cwd| self.map(cwd));
        self.editor.subprocess(command, Some(&uri::to_path(&cwd).to_string_lossy())).await
    }

    async fn diff(&self, include_unstaged: bool) -> Result<Vec<String>> {
        Ok(git::file_diffs(&[self.worktree.path().into()], include_unstaged).await)
    }
    async fn git_changed_files(&self) -> Result<Vec<GitChangedFile>> {
        Ok(git::changed_files(&[self.worktree.path().into()], std::slice::from_ref(&self.worktree.worktree_uri)).await)
    }
    async fn branch(&self, dir: &str) -> Result<String> {
        Ok(git::branch(&uri::to_path(&self.map(dir))).await)
    }
    async fn repo_name(&self, dir: &str) -> Result<Option<String>> {
        self.editor.repo_name(&self.map(dir)).await
    }
    async fn git_root_path(&self, _dir: &str) -> Result<Option<String>> {
        Ok(Some(self.worktree.worktree_uri.clone()))
    }
    /// The editor knows the repository of the user only; the tools then ask git.
    async fn git_status_porcelain(&self) -> Result<Option<String>> {
        Ok(None)
    }
    async fn git_diff_cached(&self, _cached: bool) -> Result<Option<Vec<String>>> {
        Ok(None)
    }

    /// Those of all open files are about other versions of them.
    async fn problems(&self, uri: Option<&str>) -> Result<Vec<Problem>> {
        let found = self.editor.problems(uri.map(|uri| self.map(uri)).as_deref()).await?;
        Ok(found.into_iter().filter(|problem| self.map(&problem.filepath) == problem.filepath).collect())
    }
    async fn run_post_edit_verification(&self, request: PostEditVerification) -> Result<Vec<ContextItem>> {
        let file_path = request.file_path.as_deref().map(|path| self.map(path));
        self.editor.run_post_edit_verification(PostEditVerification { file_path, ..request }).await
    }
    async fn goto_definition(&self, location: Location) -> Result<Vec<RangeInFile>> {
        Ok(self.ranges(self.editor.goto_definition(self.location(location)).await?))
    }
    async fn goto_implementation(&self, location: Location) -> Result<Vec<RangeInFile>> {
        Ok(self.ranges(self.editor.goto_implementation(self.location(location)).await?))
    }
    async fn find_references(&self, location: Location) -> Result<Vec<RangeInFile>> {
        Ok(self.ranges(self.editor.find_references(self.location(location)).await?))
    }
    async fn hover(&self, location: Location) -> Result<Option<String>> {
        self.editor.hover(self.location(location)).await
    }
    async fn document_symbols(&self, filepath: &str) -> Result<Vec<LspSymbol>> {
        Ok(self.symbols(self.editor.document_symbols(&self.map(filepath)).await?))
    }
    async fn workspace_symbols(&self, query: &str) -> Result<Vec<LspSymbol>> {
        Ok(self.symbols(self.editor.workspace_symbols(query).await?))
    }
    async fn prepare_call_hierarchy(&self, location: Location) -> Result<Vec<CallHierarchyItem>> {
        let found = self.editor.prepare_call_hierarchy(self.location(location)).await?;
        Ok(found.into_iter().map(|item| self.callable(item)).collect())
    }
    async fn incoming_calls(&self, location: Location) -> Result<Vec<CallHierarchyCall>> {
        Ok(self.calls(self.editor.incoming_calls(self.location(location)).await?))
    }
    async fn outgoing_calls(&self, location: Location) -> Result<Vec<CallHierarchyCall>> {
        Ok(self.calls(self.editor.outgoing_calls(self.location(location)).await?))
    }

    /// The program is the one that was built here; a bare name may be one of the system.
    async fn debug_control(&self, request: DebugControlRequest) -> Result<DebugControlResult> {
        let map = |path: Option<String>| path.filter(|path| !path.is_empty()).map(|path| self.map(&path));
        let cwd = map(request.cwd).or_else(|| (request.op == "launch").then(|| self.worktree.worktree_path.clone()));
        let folder = cwd.as_deref().map_or_else(|| self.worktree.path().into(), uri::to_path);
        let program = request.program.filter(|program| !program.is_empty()).map(|program| {
            let built = folder.join(&program);
            match Path::new(&program).is_absolute() || program.contains("://") {
                true => self.map(&program),
                false if built.is_file() => display(&built),
                false => program,
            }
        });
        let request = DebugControlRequest { program, file_path: map(request.file_path), cwd, ..request };
        self.editor.debug_control(request).await
    }

    /// They are about the files of the user, which this agent does not change, and restoring one would.
    fn checkpoints(&self) -> Option<Arc<dyn WorkspaceCheckpoints>> {
        None
    }
}
