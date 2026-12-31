// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Where the user's data is (`core/util/paths.ts`): `~/.knoxcoder`, or `KNOX_GLOBAL_DIR`. Never `~/.knox`, which belongs
//! to the Knox marketplace extension. Folders are created when asked for.

use std::borrow::Cow;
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

/// `C:\x` of Windows' `\\?\C:\x`, and `\\server\share` of `\\?\UNC\server\share`: other programs do not take the long form, and
/// it never equals the plain one. `None` when `path` is in no long form that has a plain one.
pub fn without_verbatim(path: &str) -> Option<String> {
    let start: String = path.get(..4)?.replace('/', r"\");
    let rest = &path[4..];
    if !matches!(start.as_str(), r"\\?\" | r"\\.\" | r"\??\") {
        return None;
    }
    if rest.get(..4).is_some_and(|unc| unc.replace('/', r"\").eq_ignore_ascii_case(r"UNC\")) {
        return Some(format!(r"\\{}", &rest[4..]));
    }
    matches!(rest.as_bytes(), [letter, b':'] | [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic()).then(|| rest.to_owned())
}

/// Whether `Src` and `src` are one folder here, as they are on the usual disk of a Mac too.
pub const IGNORES_CASE: bool = cfg!(any(windows, target_os = "macos"));

/// `text` as Windows compares names: in upper case, letter by letter. A letter outside ASCII never becomes one inside.
pub fn fold_case(text: &str) -> String {
    let fold = |c: char| {
        let mut upper = c.to_uppercase();
        match (upper.next(), upper.next()) {
            (Some(upper), None) if c.is_ascii() || !upper.is_ascii() => upper,
            _ => c,
        }
    };
    text.chars().map(fold).collect()
}

/// The plain form of a path of this system.
pub fn plain(path: &Path) -> Cow<'_, Path> {
    let plain = if cfg!(windows) { path.to_str().and_then(without_verbatim) } else { None };
    plain.map_or(Cow::Borrowed(path), |path| Cow::Owned(path.into()))
}

/// `fs.realpathSync.native`: `fs::canonicalize` in the plain form. Use it for every path that is shown, compared, stored or given to
/// another program.
pub fn real(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path).map(|real| plain(&real).into_owned())
}

/// The file that Windows opens for the name `name` of a path: `.env` for `.env.`, `.env ` and the stream `.env::$DATA`.
pub fn windows_name(name: &str) -> &str {
    let file = name.split(':').next().unwrap_or(name);
    match file.trim_end_matches(['.', ' ']) {
        "" if file.trim_end_matches(' ') == ".." => "..",
        "" if name == file || file.is_empty() => name,
        "" => file,
        plain => plain,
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
    fn long_forms_of_windows_have_a_plain_one() {
        for (path, plain) in [
            (r"\\?\C:\a b\c", Some(r"C:\a b\c")),
            ("//?/c:/a", Some("c:/a")),
            (r"\\?\D:", Some("D:")),
            (r"\\?\UNC\server\share\a", Some(r"\\server\share\a")),
            (r"\\?\Volume{0}\a", None),
            (r"\\.\pipe\a", None),
            (r"\\.\C:\a", Some(r"C:\a")),
            (r"\??\C:\a", Some(r"C:\a")),
            (r"C:\a", None),
            (r"\\server\share", None),
        ] {
            assert_eq!(without_verbatim(path).as_deref(), plain, "{path}");
        }
        let dir = crate::testing::TempDir::new("real");
        assert!(!real(dir.path()).unwrap().to_string_lossy().contains('?'));
    }

    #[test]
    fn names_are_compared_in_upper_case() {
        assert_eq!(fold_case("aÖß/k\u{212a}\u{131}"), "AÖß/K\u{212a}\u{131}");
        assert_ne!(fold_case("k"), fold_case("\u{212a}"), "the Kelvin sign");
    }

    #[test]
    fn windows_opens_one_file_by_several_names() {
        for (name, file) in [
            (".env", ".env"),
            (".env.", ".env"),
            (".env . .", ".env"),
            (".env::$DATA", ".env"),
            ("a.txt:notes.", "a.txt"),
            (".ssh::$INDEX_ALLOCATION", ".ssh"),
            ("..", ".."),
            (".. ", ".."),
            ("...", "..."),
            ("", ""),
        ] {
            assert_eq!(windows_name(name), file, "{name}");
        }
    }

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
