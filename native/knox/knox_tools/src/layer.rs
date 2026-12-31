// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! An editor in front of an editor: staged review keeps writes to itself, a worktree moves paths. 2.x used a `Proxy`.

use anyhow::Result;
use async_trait::async_trait;
use indexmap::IndexMap;
use knox_types::*;
use std::sync::Arc;

/// Writes [`IdeLayer`] with methods that ask the inner editor, and [`Ide`] for [`Layered`]: `open` methods can be replaced by a layer,
/// `closed` ones always go to the inner editor.
macro_rules! ide_layer {
    (
        open { $(async fn $open:ident(&self $(, $open_arg:ident: $open_type:ty)*) -> $open_result:ty;)* }
        closed { $(async fn $closed:ident(&self $(, $closed_arg:ident: $closed_type:ty)*) -> $closed_result:ty;)* }
    ) => {
        /// What a layer changes; the rest goes to [`inner`](IdeLayer::inner).
        #[async_trait]
        pub trait IdeLayer: Send + Sync {
            fn inner(&self) -> &Arc<dyn Ide>;
            $(async fn $open(&self $(, $open_arg: $open_type)*) -> $open_result {
                self.inner().$open($($open_arg),*).await
            })*
            fn checkpoints(&self) -> Option<Arc<dyn WorkspaceCheckpoints>> {
                self.inner().checkpoints()
            }
        }

        #[async_trait]
        impl<T: IdeLayer> Ide for Layered<T> {
            $(async fn $open(&self $(, $open_arg: $open_type)*) -> $open_result {
                self.0.$open($($open_arg),*).await
            })*
            $(async fn $closed(&self $(, $closed_arg: $closed_type)*) -> $closed_result {
                self.0.inner().$closed($($closed_arg),*).await
            })*
            fn on_did_change_active_text_editor(&self, callback: Arc<dyn Fn(String) + Send + Sync>) {
                self.0.inner().on_did_change_active_text_editor(callback);
            }
            fn checkpoints(&self) -> Option<Arc<dyn WorkspaceCheckpoints>> {
                self.0.checkpoints()
            }
        }
    };
}

/// The editor that a layer makes.
pub struct Layered<T>(pub T);

ide_layer! {
    open {
        async fn workspace_dirs(&self) -> Result<Vec<String>>;
        async fn file_exists(&self, uri: &str) -> Result<bool>;
        async fn read_file(&self, uri: &str) -> Result<String>;
        async fn read_range_in_file(&self, uri: &str, range: Range) -> Result<String>;
        async fn open_document_text(&self, uri: &str) -> Result<Option<String>>;
        async fn write_file(&self, uri: &str, contents: &str) -> Result<()>;
        async fn save_file(&self, uri: &str) -> Result<()>;
        async fn remove_file(&self, path: &str) -> Result<()>;
        async fn open_file(&self, path: &str) -> Result<()>;
        async fn show_lines(&self, uri: &str, start_line: u32, end_line: u32) -> Result<()>;
        async fn list_dir(&self, dir: &str) -> Result<Vec<(String, FileType)>>;
        async fn file_stats(&self, files: &[String]) -> Result<IndexMap<String, FileStats>>;
        async fn current_file(&self) -> Result<Option<CurrentFile>>;
        async fn search_results(&self, query: &str, options: SearchOptions) -> Result<String>;
        async fn subprocess(&self, command: &str, cwd: Option<&str>) -> Result<(String, String)>;
        async fn diff(&self, include_unstaged: bool) -> Result<Vec<String>>;
        async fn git_root_path(&self, dir: &str) -> Result<Option<String>>;
        async fn problems(&self, uri: Option<&str>) -> Result<Vec<Problem>>;
        async fn run_post_edit_verification(&self, request: PostEditVerification) -> Result<Vec<ContextItem>>;
        async fn goto_definition(&self, location: Location) -> Result<Vec<RangeInFile>>;
        async fn goto_implementation(&self, location: Location) -> Result<Vec<RangeInFile>>;
        async fn find_references(&self, location: Location) -> Result<Vec<RangeInFile>>;
        async fn hover(&self, location: Location) -> Result<Option<String>>;
        async fn document_symbols(&self, filepath: &str) -> Result<Vec<LspSymbol>>;
        async fn workspace_symbols(&self, query: &str) -> Result<Vec<LspSymbol>>;
        async fn prepare_call_hierarchy(&self, location: Location) -> Result<Vec<CallHierarchyItem>>;
        async fn incoming_calls(&self, location: Location) -> Result<Vec<CallHierarchyCall>>;
        async fn outgoing_calls(&self, location: Location) -> Result<Vec<CallHierarchyCall>>;
        async fn recipe_control(&self, request: RecipeControlRequest) -> Result<RecipeControlResult>;
        async fn open_files(&self) -> Result<Vec<String>>;
        async fn pinned_files(&self) -> Result<Vec<String>>;
        async fn git_changed_files(&self) -> Result<Vec<GitChangedFile>>;
        async fn branch(&self, dir: &str) -> Result<String>;
        async fn repo_name(&self, dir: &str) -> Result<Option<String>>;
        async fn git_status_porcelain(&self) -> Result<Option<String>>;
        async fn git_diff_cached(&self, cached: bool) -> Result<Option<Vec<String>>>;
        async fn debug_control(&self, request: DebugControlRequest) -> Result<DebugControlResult>;
        async fn ide_settings(&self) -> Result<IdeSettings>;
        async fn show_toast(&self, kind: ToastType, message: &str, actions: &[String]) -> Result<Option<String>>;
        async fn run_command(&self, command: &str, options: TerminalOptions) -> Result<()>;
        async fn terminal_contents(&self) -> Result<String>;
        async fn debug_locals(&self, thread_index: usize) -> Result<String>;
        async fn call_stack_sources(&self, thread_index: usize, stack_depth: usize) -> Result<Vec<String>>;
        async fn available_threads(&self) -> Result<Vec<DebugThread>>;
    }
    closed {
        async fn ide_info(&self) -> Result<IdeInfo>;
        async fn unique_id(&self) -> Result<String>;
        async fn show_virtual_file(&self, title: &str, contents: &str) -> Result<()>;
        async fn open_url(&self, url: &str) -> Result<()>;
        async fn clipboard_content(&self) -> Result<ClipboardContent>;
        async fn read_secrets(&self, keys: &[String]) -> Result<IndexMap<String, String>>;
        async fn write_secrets(&self, secrets: IndexMap<String, String>) -> Result<()>;
    }
}
