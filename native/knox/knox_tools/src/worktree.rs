// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! An agent in a git worktree of its own (`core/tools/worktree.ts`): its tools see the workspace there, and the files of the user change
//! only when the work is applied.
//!
//! [`Worktree::enter`] makes the folder and the branch, [`Worktree::context`] gives the tools that place, and [`Worktree::apply`] or
//! [`Worktree::discard`] ends it. Trees that somebody else made (tickets of the Department) start with [`Worktree::at`].

mod editor;

pub use crate::tools::git::{Ran, git};

use crate::context::{CallOptions, ToolContext};
use crate::folders::{display, resolve};
use crate::tools::git::Repository;
use anyhow::{Context as _, Result, bail};
use knox_config::policy::paths::{home_dir, is_outside_workspace, real_path_or_self};
use knox_types::Ide;
use knox_types::protocol::core::{WorktreeResponse, WorktreeState};
use knox_util::i18n::t;
use knox_util::log::Logger;
use knox_util::{atomic, clock, crypto, js, uri};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::runtime::Handle;
use tokio::sync::Mutex;
use tokio::task::spawn_blocking;

const LOG: Logger = Logger("Worktree");

/// Above this many files a checkout takes long (`WORKTREE_FILE_COUNT_WARN`).
const MANY_FILES: usize = 20_000;

/// Where an agent works (`AgentWorktreeState`), in the form that 2.x saved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Worktree {
    pub enabled: bool,
    pub session_id: String,
    /// The root of the user's repository.
    pub workspace_uri: String,
    pub worktree_path: String,
    pub worktree_uri: String,
    pub branch: String,
    pub created_at: i64,
    /// For the user: the checkout was expensive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// Only these folders are checked out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sparse_paths: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default)]
pub struct EnterOptions {
    pub sparse_paths: Vec<String>,
    /// Its folder, for the tickets of the Department (ORG-021); `None`: one in the temporary folder for each session.
    pub path: Option<PathBuf>,
    /// `None`: `knox/agent-…` with the session.
    pub branch: Option<String>,
    /// The repository (ORG-141); `None`: that of the first workspace folder.
    pub root: Option<PathBuf>,
    /// The `post-checkout` hook of the user does not run.
    pub without_hooks: bool,
}

/// `suggestWorktreePath`: the same folder for the same repository and session.
pub fn default_path(repository: &Path, session_id: &str) -> PathBuf {
    let id = |text: &str| crypto::sha256_hex(text)[..12].to_string();
    std::env::temp_dir().join("knox-worktrees").join(id(&display(repository))).join(id(session_id))
}

/// `suggestWorktreeBranch`.
pub fn default_branch(session_id: &str) -> String {
    let name: String = session_id.chars().filter(char::is_ascii_alphanumeric).take(8).collect();
    format!("knox/agent-{}", if name.is_empty() { "session" } else { &name })
}

/// Results of a build, which are never applied (HL-42).
pub fn is_build_output(path: &str) -> bool {
    re!(r"(?:^|\/)(?:vmlinux(?:\.bin)?|qemu-system-[\w.-]+)$|(?:^|\/).+\.(?:ko|o|dtb|a)$|(?:^|\/)pc-bios\/|modules\.order").is_match(&path.replace('\\', "/"))
}

/// A path of a change is only applied when it stays in both trees, also by the links in it: an agent can commit a link that leads out.
pub fn is_safe_to_apply(path: &str, workspace: &Path, worktree: &Path) -> bool {
    let is_plain = !path.is_empty() && !path.starts_with(['/', '\\']) && !Path::new(path).is_absolute() && !path.contains('\0');
    is_plain
        && !path.split(['/', '\\']).any(|part| part == "..")
        && [worktree, workspace].iter().all(|root| below(&real(&root.join(path)), &real(root)).is_some())
}

fn real(path: &Path) -> PathBuf {
    real_path_or_self(&path.to_string_lossy()).into()
}

/// Two names of one folder. Git gives the real path, and the temporary folder of macOS is a link.
pub fn is_same_folder(one: &Path, other: &Path) -> bool {
    real(one) == real(other)
}

/// What is left of `path` below `root`. Windows and macOS do not tell names apart by their case.
fn below(path: &Path, root: &Path) -> Option<PathBuf> {
    let fold = |name: &OsStr| name.to_string_lossy().to_lowercase();
    let mut parts = path.components();
    for name in root.components() {
        let (given, name) = (parts.next()?.as_os_str(), name.as_os_str());
        if given != name && !(cfg!(any(windows, target_os = "macos")) && fold(given) == fold(name)) {
            return None;
        }
    }
    Some(parts.as_path().to_path_buf())
}

/// The answer to `agent/worktree` (`worktreeActionResult`); `None`: the agent works in the workspace itself.
pub async fn status(worktree: Option<&Worktree>) -> WorktreeResponse {
    let state = match worktree {
        None => WorktreeState::default(),
        Some(worktree) => WorktreeState {
            enabled: true,
            branch: Some(worktree.branch.clone()),
            path: Some(worktree.worktree_path.clone()),
            files: worktree.changed_files().await,
        },
    };
    WorktreeResponse { ok: true, error: None, state: Some(state) }
}

impl Worktree {
    /// A tree that is already there.
    pub fn at(workspace: &Path, path: &Path, session_id: &str, branch: &str) -> Self {
        Self {
            enabled: true,
            session_id: session_id.into(),
            workspace_uri: uri::from_path(workspace),
            worktree_path: display(path),
            worktree_uri: uri::from_path(path),
            branch: branch.into(),
            created_at: clock::now_ms(),
            warning: None,
            sparse_paths: None,
        }
    }

    /// Checks out `HEAD` in a new worktree, unless there is one already. What an earlier session left in its place is removed. When the
    /// future is dropped or fails, nothing stays behind.
    pub async fn enter(ide: &dyn Ide, session_id: &str, existing: Option<Self>, options: EnterOptions) -> Result<Self> {
        if let Some(existing) = existing.filter(|existing| existing.enabled) {
            return Ok(existing);
        }
        let repository = match &options.root {
            Some(root) => ide.git_root_path(&uri::from_path(root)).await?.map_or_else(|| root.clone(), |root| uri::to_path(&root)),
            None => Repository::of(ide).await?.root,
        };
        let path = options.path.unwrap_or_else(|| default_path(&repository, session_id));
        let branch = options.branch.unwrap_or_else(|| default_branch(session_id));
        let sparse_paths: Vec<String> = options.sparse_paths.iter().map(|path| js::trim(path).to_string()).filter(|path| !path.is_empty()).collect();
        if let Some(option) = std::iter::once(&branch).chain(&sparse_paths).find(|name| name.starts_with('-')) {
            bail!("\"{option}\" is not a name for git: it starts with a dash.");
        }
        let mut worktree = Self::at(&repository, &path, session_id, &branch);

        // Two at once would write the same files below `.git/worktrees`.
        static ADDING: Mutex<()> = Mutex::const_new(());
        let adding = ADDING.lock().await;
        worktree.remove_folder().await?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut unfinished = Unfinished(Some(worktree.clone()));
        let hooks: &[&str] = if options.without_hooks { &["-c", "core.hooksPath=/dev/null"] } else { &[] };
        let added = git(&repository, &[hooks, &["worktree", "add", "-B", &branch, &worktree.worktree_path, "HEAD"]].concat()).await;
        drop(adding);
        if !added.ok {
            unfinished.discard().await;
            bail!(if added.stderr.is_empty() { t("worktreeCreateFailed") } else { added.stderr });
        }
        if !sparse_paths.is_empty() {
            git(&path, &["sparse-checkout", "init", "--cone"]).await;
            let folders: Vec<&str> = sparse_paths.iter().map(String::as_str).collect();
            let set = git(&path, &[&["sparse-checkout", "set"], &*folders].concat()).await;
            if !set.ok {
                unfinished.discard().await;
                bail!(if set.stderr.is_empty() { "sparse-checkout failed".into() } else { set.stderr });
            }
            worktree.sparse_paths = Some(sparse_paths);
        }
        let files = git(&repository, &["ls-files", "-z"]).await.stdout.split_terminator('\0').count();
        worktree.warning = (files > MANY_FILES)
            .then(|| format!("Repo has {files} tracked files; worktree checkout is expensive. Pass sparsePaths (e.g. arch/x86, kernel, mm) next time."));
        unfinished.finish();
        Ok(worktree)
    }

    pub fn path(&self) -> &Path {
        Path::new(&self.worktree_path)
    }

    /// The user's repository.
    pub fn workspace(&self) -> PathBuf {
        uri::to_path(&self.workspace_uri)
    }

    /// A path or URI of the workspace as the one in the worktree (`remapPathToWorktree`); a relative path is one in the worktree. Others
    /// stay as they are.
    pub fn map(&self, path_or_uri: &str) -> String {
        let is_uri = path_or_uri.starts_with("file://");
        if path_or_uri.is_empty() || (!is_uri && path_or_uri.contains("://")) {
            return path_or_uri.into();
        }
        let given = if is_uri { uri::to_path(path_or_uri) } else { PathBuf::from(path_or_uri) };
        let full = resolve(self.path(), &given);
        let is_clean = given.is_absolute() && !path_or_uri.contains("..");
        let mapped = match self.in_worktree(&full) {
            Some(_) if is_clean => return path_or_uri.into(),
            Some(_) => full,
            None => match self.in_workspace(&full) {
                // The rest keeps the encoding that the editor gave it.
                Some(_) if is_clean && is_uri && path_or_uri.starts_with(&*self.workspace_uri) => {
                    return format!("{}{}", self.worktree_uri, &path_or_uri[self.workspace_uri.len()..]);
                }
                Some(rest) if rest.as_os_str().is_empty() => self.path().into(),
                Some(rest) => self.path().join(rest),
                None if is_clean => return path_or_uri.into(),
                None => full,
            },
        };
        if is_uri { uri::from_path(&mapped) } else { display(&mapped) }
    }

    /// The part of a path below the worktree, which a program may name by its real path.
    fn in_worktree(&self, path: &Path) -> Option<PathBuf> {
        below(path, self.path()).or_else(|| below(path, &real(self.path())))
    }

    fn in_workspace(&self, path: &Path) -> Option<PathBuf> {
        let workspace = self.workspace();
        below(path, &workspace).or_else(|| below(path, &real(&workspace)))
    }

    /// The place in the worktree that a write to this path means. Everything else is refused, whoever allowed it.
    fn to_write(&self, path_or_uri: &str) -> Result<String> {
        let mapped = self.map(path_or_uri);
        let file = display(&uri::to_path(&mapped));
        if is_outside_workspace(&file, std::slice::from_ref(&self.worktree_uri), &home_dir()) {
            bail!("Refusing to write \"{file}\": it is outside the worktree of this agent.");
        }
        Ok(mapped)
    }

    /// The editor for the tools of this agent (`wrapIdeForWorktree`).
    pub fn ide(&self, editor: Arc<dyn Ide>) -> Arc<dyn Ide> {
        editor::in_worktree(self.clone(), editor, true)
    }

    /// The same for an agent whose worktree goes away with its work. The user does not see its files: in 2.x their tabs stayed open,
    /// crossed out, and took the focus.
    pub fn unseen_ide(&self, editor: Arc<dyn Ide>) -> Arc<dyn Ide> {
        editor::in_worktree(self.clone(), editor, false)
    }

    /// `cx` for tools that work here. Edits that are staged for review are staged on top: `worktree.context(cx).with_staged(…)`.
    pub fn context(&self, cx: &ToolContext) -> ToolContext {
        let options = CallOptions { workspace_dirs: Some(vec![self.worktree_uri.clone()]), ..(*cx.options).clone() };
        ToolContext { ide: self.ide(Arc::clone(&cx.ide)), options: Arc::new(options), known_outside: Arc::default(), ..cx.clone() }
    }

    /// The files that differ from the commit the worktree started at (`listWorktreeChangedFiles`), also those that the agent has
    /// committed since: discarding the branch would lose them. Empty when git fails.
    pub async fn changed_files(&self) -> Vec<String> {
        let head = git(&self.workspace(), &["rev-parse", "HEAD"]).await;
        let base = git(self.path(), &["merge-base", "HEAD", js::trim(&head.stdout)]).await;
        let base = if head.ok && base.ok { js::trim(&base.stdout) } else { "HEAD" };
        // Without renames: the old file has to go too.
        let changed = git(self.path(), &["diff", "--name-only", "--no-renames", "--no-ext-diff", "-z", base, "--"]).await;
        let new = git(self.path(), &["ls-files", "--others", "--exclude-standard", "-z"]).await;
        for failed in [&changed, &new].into_iter().filter(|ran| !ran.ok) {
            LOG.warn(format_args!("the changes in {} are not known: {}", self.worktree_path, failed.stderr));
        }
        let mut files: Vec<String> = Vec::new();
        for file in [&changed, &new].into_iter().flat_map(|ran| ran.stdout.split_terminator('\0')) {
            if !files.iter().any(|known| known == file) {
                files.push(file.into());
            }
        }
        files
    }

    /// Copies the changes into the workspace, through the editor because the files may be open there; the paths that were copied.
    pub async fn apply(&self, editor: &dyn Ide) -> Result<Vec<String>> {
        let workspace = self.workspace();
        let mut applied = Vec::new();
        for path in self.changed_files().await {
            if is_build_output(&path) {
                continue;
            }
            if !is_safe_to_apply(&path, &workspace, self.path()) {
                LOG.warn(format_args!("refusing to merge \"{path}\": resolves outside the workspace or worktree"));
                continue;
            }
            let (from, to) = (self.path().join(&path), workspace.join(&path));
            if copy(&from, &to, editor).await.with_context(|| format!("Could not apply {path}"))? {
                applied.push(path);
            }
        }
        Ok(applied)
    }

    /// Removes the folder and the branch, also when the caller does not wait for it.
    pub async fn discard(&self) -> Result<()> {
        let worktree = self.clone();
        tokio::spawn(async move {
            worktree.remove_folder().await?;
            let deleted = git(&worktree.workspace(), &["branch", "-D", &worktree.branch]).await;
            if !deleted.ok {
                LOG.info(format_args!("{} is not deleted: {}", worktree.branch, deleted.stderr));
            }
            Ok(())
        })
        .await?
    }

    /// Removes the folder and keeps the branch.
    pub async fn remove_folder(&self) -> Result<()> {
        let workspace = self.workspace();
        // The state may come from a file.
        if below(&real(&workspace), &real(self.path())).is_some() {
            bail!("Refusing to remove \"{}\": the workspace is in it.", self.worktree_path);
        }
        // Not by git on Windows: it takes a junction, such as one of `npm link`, for a folder and deletes what is behind it.
        if cfg!(unix) && git(&workspace, &["worktree", "remove", "--force", &self.worktree_path]).await.ok {
            return Ok(());
        }
        // It is no worktree, or a broken one.
        let path = self.path().to_path_buf();
        match spawn_blocking(move || atomic::remove_folder(&path)).await? {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => LOG.warn(format_args!("cannot remove {}: {error}", self.worktree_path)),
            _ => drop(git(&workspace, &["worktree", "prune"]).await),
        }
        Ok(())
    }
}

/// Copies one file, or removes it where it is gone in the worktree. `false`: it is no file.
async fn copy(from: &Path, to: &Path, editor: &dyn Ide) -> Result<bool> {
    let target = uri::from_path(to);
    let Ok(source) = std::fs::symlink_metadata(from) else {
        if editor.file_exists(&target).await? {
            editor.remove_file(&target).await?;
        }
        return Ok(true);
    };
    if source.is_dir() {
        LOG.info(format_args!("{} is a repository of its own and is not applied", from.display()));
        return Ok(false);
    }
    match String::from_utf8(std::fs::read(from)?) {
        Ok(text) => editor.write_file(&target, &text).await?,
        // The editor takes text only, which would destroy an image.
        Err(bytes) => {
            if let Some(folder) = to.parent() {
                std::fs::create_dir_all(folder)?;
            }
            atomic::write(to, bytes.as_bytes())?;
        }
    }
    copy_executable(from, to);
    Ok(true)
}

/// A new script stays a program.
#[cfg(unix)]
fn copy_executable(from: &Path, to: &Path) {
    use std::os::unix::fs::PermissionsExt;
    // An editor that has not written the file yet has none to change.
    let (Ok(source), Ok(target)) = (std::fs::metadata(from), std::fs::metadata(to)) else { return };
    let (mode, mut permissions) = (source.permissions().mode() & 0o111, target.permissions());
    if permissions.mode() & 0o111 != mode {
        permissions.set_mode(permissions.mode() & !0o111 | mode);
        if let Err(error) = std::fs::set_permissions(to, permissions) {
            LOG.warn(format_args!("cannot change the mode of {}: {error}", to.display()));
        }
    }
}

#[cfg(not(unix))]
fn copy_executable(_from: &Path, _to: &Path) {}

/// Discards a worktree that was not finished, as its session ended or git failed.
struct Unfinished(Option<Worktree>);

impl Unfinished {
    fn finish(mut self) {
        self.0 = None;
    }

    /// Waits for it, so that the next one can have the same folder.
    async fn discard(&mut self) {
        if let Some(worktree) = self.0.take()
            && let Err(error) = worktree.discard().await
        {
            LOG.warn(format_args!("cannot discard {}: {error}", worktree.worktree_path));
        }
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        let (Some(worktree), Ok(runtime)) = (self.0.take(), Handle::try_current()) else { return };
        runtime.spawn(async move { Self(Some(worktree)).discard().await });
    }
}

#[cfg(test)]
mod tests;
