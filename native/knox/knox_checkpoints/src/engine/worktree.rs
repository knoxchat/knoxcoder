// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The files of a checkpoint in a folder of their own, to compare, test or let an agent work on them (CP-45,
//! `worktree.ts`).

use super::{Engine, LOG};
use crate::json;
use crate::store::atomic;
use crate::store::audit::{Action, Event};
use crate::store::lock::with_store_lock;
use crate::{parallel, sandbox};
use anyhow::{Context, bail, ensure};
use knox_types::checkpoint::{CheckpointOutcome, WorktreeResult};
use knox_util::{clock, crypto, js, paths};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const FILENAME: &str = "worktrees.json";
pub const MAX_WORKTREES: usize = 4;
const MAX_BYTES: u64 = 500 * 1024 * 1024;

/// `CheckpointWorktree`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Worktree {
    pub id: String,
    pub path: String,
    pub checkpoint_id: String,
    #[serde(default = "clock::now_iso")]
    pub created_at: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub file_count: usize,
}

/// The folder with links resolved, as far as it exists.
fn real(path: &Path) -> PathBuf {
    let there = path.ancestors().find_map(|folder| Some((folder, paths::real(folder).ok()?)));
    there.map_or_else(|| path.to_path_buf(), |(folder, real)| path.strip_prefix(folder).map_or(real.clone(), |rest| real.join(rest)))
}

fn is_empty(folder: &Path) -> std::io::Result<bool> {
    match fs::read_dir(folder) {
        Ok(mut entries) => Ok(entries.next().is_none()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error),
    }
}

fn delete_folder(folder: &Path) -> anyhow::Result<()> {
    match knox_util::atomic::remove_folder(folder) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error).with_context(|| format!("cannot delete {}", folder.display())),
        _ => Ok(()),
    }
}

impl Engine {
    fn all_worktrees(&self) -> Vec<Worktree> {
        let file = self.store.join(FILENAME);
        let saved: Value = match fs::read(&file) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Vec::new(),
            Err(error) => Err(anyhow::Error::from(error)),
            Ok(bytes) => json::parse(&bytes).map_err(anyhow::Error::from),
        }
        .unwrap_or_else(|error| {
            LOG.warn(format!("Ignoring the unreadable file {}: {error:#}", file.display()));
            Value::Null
        });
        saved["worktrees"].as_array().into_iter().flatten().filter_map(|entry| Worktree::deserialize(entry).ok()).collect()
    }

    /// The worktrees that are still there. 2.x also counted those that the user had deleted.
    pub fn worktrees(&self) -> Vec<Worktree> {
        self.all_worktrees().into_iter().filter(|worktree| Path::new(&worktree.path).exists()).collect()
    }

    fn save_worktrees(&self, worktrees: &[Worktree]) -> anyhow::Result<()> {
        self.prepare_store()?;
        atomic::write(&self.store.join(FILENAME), format!("{}\n", js::stringify_pretty(&json!({ "worktrees": worktrees }))?).as_bytes())
    }

    /// Writes the files of a checkpoint into `folder`, or into one below `~/.knoxcoder/worktrees`.
    pub fn materialize(&self, checkpoint_id: &str, folder: Option<&Path>) -> anyhow::Result<WorktreeResult> {
        let refused = |message: String| Ok(WorktreeResult { message: Some(message), ..WorktreeResult::default() });
        if self.find(checkpoint_id).is_none() {
            return refused(format!("Checkpoint {checkpoint_id} not found"));
        }
        let own = self.shared.worktrees.join(&self.key);
        let folder = folder.map_or_else(
            || {
                let short: String = checkpoint_id.chars().filter(|char| char.is_ascii_alphanumeric() || "_-".contains(*char)).take(11).collect();
                own.join(if short.is_empty() { "checkpoint" } else { &short })
            },
            Path::to_path_buf,
        );
        let (target, root) = (real(&folder), real(self.root_path()));
        // A folder around the project would take the project with it when the worktree is deleted.
        if target.starts_with(&root) || root.starts_with(&target) {
            return refused("Refusing to materialize inside the project root".into());
        }
        let tree = match self.tree(checkpoint_id) {
            Ok(tree) => tree,
            Err(error) => return refused(format!("Could not reconstruct {checkpoint_id}: {error:#}")),
        };

        with_store_lock(&self.store, || {
            let mut worktrees = self.worktrees();
            // The same checkpoint again takes the place of its worktree. 2.x kept both entries for the one folder.
            let is_known = worktrees.iter().any(|worktree| real(Path::new(&worktree.path)) == target);
            worktrees.retain(|worktree| real(Path::new(&worktree.path)) != target);
            if worktrees.len() >= MAX_WORKTREES {
                return refused(format!("At most {MAX_WORKTREES} checkpoint worktrees can exist at once"));
            }
            // 2.x deleted whatever was in the folder.
            let is_own = is_known || target.starts_with(real(&own)) || target.starts_with(real(&self.store));
            if !is_own && !is_empty(&folder)? {
                return refused(format!("{} is not empty", folder.display()));
            }
            delete_folder(&folder)?;
            fs::create_dir_all(&folder)?;
            let bytes = match self.write_tree(&tree, &folder) {
                Ok(bytes) => bytes,
                Err(error) => {
                    delete_folder(&folder)?;
                    return refused(format!("{error:#}"));
                }
            };
            let worktree = Worktree {
                id: format!("wt_{}", crypto::uuid()),
                path: folder.to_string_lossy().into_owned(),
                checkpoint_id: checkpoint_id.into(),
                created_at: clock::now_iso(),
                bytes,
                file_count: tree.len(),
            };
            worktrees.push(worktree.clone());
            self.save_worktrees(&worktrees)?;
            let event = Event::success(Action::Worktree).resource(&worktree.id).detail("op", "materialize").detail("checkpointId", checkpoint_id);
            self.audit(event.detail("path", worktree.path.as_str()).detail("files", tree.len()));
            LOG.info(format!("Wrote {checkpoint_id} to {}", worktree.path));
            let file_count = u32::try_from(tree.len()).ok();
            Ok(WorktreeResult { success: true, worktree_id: Some(worktree.id), path: Some(worktree.path), file_count, message: None })
        })?
    }

    /// Writes all files or fails. 2.x left files out whose path or blob was bad, and called that a success.
    fn write_tree(&self, tree: &super::replay::Tree, folder: &Path) -> anyhow::Result<u64> {
        let (key, written) = (self.read_key()?, AtomicU64::new(0));
        let files: Vec<_> = tree.iter().collect();
        let results = parallel::map(&files, |(path, file)| -> anyhow::Result<()> {
            let bytes = file.bytes(&self.store, key.as_ref()).with_context(|| format!("cannot read the contents of {path}"))?;
            let size = bytes.len() as u64;
            if written.fetch_add(size, Ordering::Relaxed) + size > MAX_BYTES {
                bail!("Worktree exceeds {MAX_BYTES} bytes");
            }
            let full = sandbox::resolve(folder, path).with_context(|| format!("unsafe path {path}"))?;
            fs::create_dir_all(full.parent().unwrap_or(folder))?;
            fs::write(&full, bytes).with_context(|| format!("cannot write {}", full.display()))
        });
        results.into_iter().collect::<anyhow::Result<()>>()?;
        Ok(written.into_inner())
    }

    /// Deletes a worktree with its folder.
    pub fn remove_worktree(&self, id: &str) -> anyhow::Result<CheckpointOutcome> {
        let removed = with_store_lock(&self.store, || -> anyhow::Result<Option<Worktree>> {
            let mut worktrees = self.all_worktrees();
            let Some(at) = worktrees.iter().position(|worktree| worktree.id == id) else { return Ok(None) };
            let worktree = worktrees.remove(at);
            let (folder, root) = (real(Path::new(&worktree.path)), real(self.root_path()));
            ensure!(!root.starts_with(&folder) && !folder.starts_with(&root), "{} is not a worktree", worktree.path);
            delete_folder(Path::new(&worktree.path))?;
            self.save_worktrees(&worktrees)?;
            Ok(Some(worktree))
        })??;
        let Some(worktree) = removed else {
            return Ok(CheckpointOutcome { success: false, message: Some(format!("Worktree {id} not found")) });
        };
        self.audit(Event::success(Action::Worktree).resource(id).detail("op", "remove").detail("path", worktree.path));
        LOG.info(format!("Removed the worktree {id}"));
        Ok(CheckpointOutcome { success: true, message: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Workspace;

    fn path(result: &WorktreeResult) -> PathBuf {
        assert!(result.success, "{result:?}");
        PathBuf::from(result.path.as_ref().unwrap())
    }

    #[test]
    fn a_worktree_has_the_files_of_its_checkpoint_beside_another_one() {
        let ws = Workspace::new(&[("a.ts", "hello\n"), ("src/b.ts", "world\n")]);
        let id = ws.checkpoint("snap");
        ws.write("a.ts", "changed\n");
        let first = ws.engine.materialize(&id, Some(&ws.beside("one"))).unwrap();
        let second = ws.engine.materialize(&id, Some(&ws.beside("two"))).unwrap();
        assert_eq!(fs::read_to_string(path(&first).join("a.ts")).unwrap(), "hello\n");
        assert_eq!(fs::read_to_string(path(&second).join("src/b.ts")).unwrap(), "world\n");
        assert_eq!((ws.read("a.ts").as_str(), first.file_count, ws.engine.worktrees().len()), ("changed\n", Some(2), 2));

        assert!(ws.engine.remove_worktree(&first.worktree_id.unwrap()).unwrap().success);
        assert!(!ws.beside("one").exists());
        assert_eq!(ws.engine.worktrees().into_iter().map(|worktree| worktree.id).collect::<Vec<_>>(), [second.worktree_id.unwrap()]);
        assert_eq!(ws.engine.remove_worktree("wt_x").unwrap().message.as_deref(), Some("Worktree wt_x not found"));
    }

    /// G7 of `landing.vitest.ts`.
    #[test]
    fn a_worktree_has_every_byte() {
        let ws = Workspace::with(&[], |settings| settings.tracking.binaries = true);
        let files: [(&str, &[u8]); 3] =
            [("i.png", b"\x89PNG\r\n\x1a\n\0\xff\xfe"), ("be.txt", b"\xfe\xff\0h\0e\0l\0l\0o"), ("le.txt", b"\xff\xfeh\0e\0l\0l\0o\0")];
        for (name, bytes) in files {
            ws.write(name, bytes);
        }
        let tree = path(&ws.engine.materialize(&ws.checkpoint("cp"), Some(&ws.beside("tree"))).unwrap());
        for (name, bytes) in files {
            assert_eq!(fs::read(tree.join(name)).unwrap(), bytes, "{name}");
        }
    }

    #[test]
    fn the_same_checkpoint_again_replaces_its_worktree() {
        let ws = Workspace::new(&[("a.ts", "hello\n")]);
        let id = ws.checkpoint("snap");
        let first = ws.engine.materialize(&id, None).unwrap();
        assert!(path(&first).starts_with(knox_util::paths::global().join("worktrees").join(&ws.engine.key)));
        fs::write(path(&first).join("extra.ts"), "x").unwrap();
        let second = ws.engine.materialize(&id, None).unwrap();
        assert_eq!((path(&first), ws.engine.worktrees().len()), (path(&second), 1));
        assert!(!path(&second).join("extra.ts").exists());
    }

    #[test]
    fn a_worktree_takes_no_folder_with_files_of_others() {
        let ws = Workspace::new(&[("a.ts", "x\n")]);
        let id = ws.checkpoint("snap");
        let refused = |folder: &Path| ws.engine.materialize(&id, Some(folder)).unwrap().message.unwrap();
        for folder in [ws.root.join("exported"), ws.root.clone(), ws.beside("")] {
            assert!(refused(&folder).contains("project root"), "{}", folder.display());
        }
        assert!(!ws.exists("exported"));
        let other = ws.beside("other");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("mine.txt"), "mine").unwrap();
        assert!(refused(&other).contains("not empty"));
        assert!(other.join("mine.txt").exists());
    }

    #[test]
    fn there_are_at_most_four_worktrees() {
        let ws = Workspace::new(&[("a.ts", "x\n")]);
        let id = ws.checkpoint("snap");
        let ids: Vec<String> =
            (0..MAX_WORKTREES).map(|at| ws.engine.materialize(&id, Some(&ws.beside(&format!("w{at}")))).unwrap().worktree_id.unwrap()).collect();
        let refused = ws.engine.materialize(&id, Some(&ws.beside("w5"))).unwrap();
        assert_eq!(refused.message.as_deref(), Some("At most 4 checkpoint worktrees can exist at once"));
        assert!(ws.engine.remove_worktree(&ids[0]).unwrap().success);
        // One that the user deleted does not count.
        fs::remove_dir_all(ws.beside("w1")).unwrap();
        for name in ["w5", "w6"] {
            assert!(ws.engine.materialize(&id, Some(&ws.beside(name))).unwrap().success);
        }
    }
}
