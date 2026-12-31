// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Where the user's data is (`core/util/paths.ts`): `~/.knoxcoder`, or `KNOX_GLOBAL_DIR`. Never `~/.knox`, which belongs
//! to the Knox marketplace extension. Folders are created when asked for.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::{env, fs, io};

pub const KNOX_GLOBAL_DIR_NAME: &str = ".knoxcoder";

thread_local!(static OVERRIDE: RefCell<Option<PathBuf>> = const { RefCell::new(None) });

/// Another data folder for this thread; [`crate::testing::GlobalDir`] uses it. A store takes its path when it opens, so
/// work it moves to other threads keeps the folder.
pub(crate) fn set_override(dir: Option<PathBuf>) -> Option<PathBuf> {
    OVERRIDE.replace(dir)
}

/// `work` for another thread, where it finds the data folder of this one.
pub fn carried<T>(work: impl FnOnce() -> T) -> impl FnOnce() -> T {
    struct Restore(Option<PathBuf>);
    impl Drop for Restore {
        fn drop(&mut self) {
            set_override(self.0.take());
        }
    }
    let dir = OVERRIDE.with_borrow(Clone::clone);
    move || {
        let _restore = dir.map(|dir| Restore(set_override(Some(dir))));
        work()
    }
}

fn home() -> PathBuf {
    env::home_dir().unwrap_or_else(env::temp_dir)
}

/// A folder that cannot be created is reported by the first read or write in it.
fn folder(path: PathBuf) -> PathBuf {
    if let Err(error) = fs::create_dir_all(&path) {
        log::warn!("Cannot create {}: {error}", path.display());
    }
    path
}

fn file_with_default(path: PathBuf, contents: &str) -> PathBuf {
    if !path.exists()
        && let Err(error) = fs::write(&path, contents)
    {
        log::warn!("Cannot create {}: {error}", path.display());
    }
    path
}

pub fn global() -> PathBuf {
    let dir = OVERRIDE.with_borrow(Clone::clone).or_else(|| env::var_os("KNOX_GLOBAL_DIR").map(PathBuf::from));
    folder(dir.unwrap_or_else(|| home().join(KNOX_GLOBAL_DIR_NAME)))
}

macro_rules! folders {
    ($($(#[$meta:meta])* $name:ident = $dir:literal;)*) => {$($(#[$meta])* pub fn $name() -> PathBuf { folder(global().join($dir)) })*};
}

folders! {
    utils = ".utils";
    sessions = "sessions";
    dev_data = "dev_data";
    memory_brain = "memory";
    migrations = ".migrations";
    logs = "logs";
    prompts = "prompts";
    assistants = "assistants";
    rules = "rules";
    checkpoints = "checkpoints";
    skills = "skills";
    diffs = ".diffs";
}

macro_rules! files {
    ($($name:ident = $dir:ident / $file:literal;)*) => {$(pub fn $name() -> PathBuf { $dir().join($file) })*};
}

files! {
    chromium = utils / ".chromium-browser-snapshots";
    repo_map = utils / "repo_map.txt";
    shared_config = global / "sharedConfig.json";
    global_context = global / "globalContext.json";
    checkpoint_config = global / "checkpoint-config.json";
    config_yaml = global / "config.yaml";
    dev_data_sqlite = dev_data / "devdata.sqlite";
    memory_brain_sqlite = memory_brain / "brain.sqlite";
    core_log = logs / "core.log";
    prompt_log = logs / "prompt.log";
}

pub fn global_knoxignore() -> PathBuf {
    file_with_default(global().join(".knoxignore"), "")
}

pub fn session_file(session_id: &str) -> PathBuf {
    sessions().join(format!("{session_id}.json"))
}

pub fn sessions_list() -> PathBuf {
    file_with_default(sessions().join("sessions.json"), "[]")
}

pub fn dev_data_file(event: &str) -> PathBuf {
    dev_data().join(format!("{event}.jsonl"))
}

/// Copies the first `.knoxignore` of a workspace root to `~/.knoxcoder/.knoxignore` when there is none.
pub fn migrate_project_knoxignore(workspace_dirs: &[PathBuf]) -> io::Result<()> {
    let target = global().join(".knoxignore");
    if target.exists() {
        return Ok(());
    }
    match workspace_dirs.iter().map(|dir| dir.join(".knoxignore")).find(|file| file.exists()) {
        Some(source) => fs::copy(source, target).map(drop),
        None => Ok(()),
    }
}

/// Every `.prompt` file under `dir`, with its text.
pub fn read_prompt_files(dir: &Path) -> Vec<(PathBuf, String)> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    let mut found = Vec::new();
    for path in paths {
        if path.is_dir() {
            found.extend(read_prompt_files(&path));
        } else if path.extension().is_some_and(|extension| extension == "prompt")
            && let Ok(text) = fs::read_to_string(&path)
        {
            found.push((path, text));
        }
    }
    found
}

/// Runs a one-time migration; the marker goes first, so one that fails is not tried again.
pub fn migrate(id: &str, run: impl FnOnce() -> anyhow::Result<()>) {
    let marker = migrations().join(id);
    if marker.exists() {
        return;
    }
    if let Err(error) = fs::write(&marker, "").map_err(Into::into).and_then(|()| run()) {
        log::warn!("Migration {id} failed: {error:#}");
    }
}

/// Moves the event files of 1.x (other names, or a folder per version) to where they are now.
pub fn migrate_v1_dev_data() {
    let dir = dev_data();
    for (old, new) in [("tokens_generated", "tokensGenerated"), ("chat", "chatFeedback"), ("quickEdit", "quickEdit")] {
        let target = dir.join(format!("{new}.jsonl"));
        let old = [dir.join(format!("{old}.jsonl")), dir.join("0.1.0").join(format!("{new}.jsonl")), dir.join("0.2.0").join(format!("{new}.jsonl"))];
        for source in old {
            if source.exists()
                && !target.exists()
                && let Err(error) = fs::rename(&source, &target)
            {
                log::warn!("Cannot move {}: {error}", source.display());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::GlobalDir;

    #[test]
    fn folders_are_made_under_the_data_folder() {
        let dir = GlobalDir::new();
        assert_eq!(sessions_list(), dir.path().join("sessions/sessions.json"));
        assert_eq!(fs::read_to_string(sessions_list()).unwrap(), "[]");
        assert!(memory_brain_sqlite().parent().unwrap().is_dir());
        assert_eq!(session_file("a"), dir.path().join("sessions/a.json"));
    }

    #[test]
    fn migrations_run_once() {
        let _dir = GlobalDir::new();
        let mut runs = 0;
        migrate("one", || {
            runs += 1;
            anyhow::bail!("fails")
        });
        migrate("one", || {
            runs += 1;
            Ok(())
        });
        assert_eq!(runs, 1);
        fs::write(dev_data().join("chat.jsonl"), "x").unwrap();
        migrate_v1_dev_data();
        assert!(dev_data_file("chatFeedback").exists() && !dev_data().join("chat.jsonl").exists());
    }

    #[test]
    fn work_on_another_thread_finds_the_folder_of_this_one() {
        let dir = GlobalDir::new();
        let work = carried(global);
        let there = std::thread::spawn(move || (work(), OVERRIDE.with_borrow(Clone::clone))).join().unwrap();
        assert_eq!(there, (dir.path().to_path_buf(), None));
    }

    #[test]
    fn the_first_workspace_knoxignore_is_kept() {
        let dir = GlobalDir::new();
        let workspace = dir.path().join("w");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join(".knoxignore"), "dist").unwrap();
        migrate_project_knoxignore(std::slice::from_ref(&workspace)).unwrap();
        fs::write(workspace.join(".knoxignore"), "other").unwrap();
        migrate_project_knoxignore(&[workspace]).unwrap();
        assert_eq!(fs::read_to_string(global_knoxignore()).unwrap(), "dist");
    }
}
