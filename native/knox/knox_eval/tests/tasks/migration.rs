// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A window opens on the home of an older version and has everything in it. `fixtures/home-2.0.0` is a home of 2.0.0-beta; that of 1.138.2
//! which 2.x was tested with is the same, byte for byte. What the parts do with single files is tested where they are.

use knox_brain::brain::Brain;
use knox_brain::store::safety::backups_dir;
use knox_core::features::Features;
use knox_host::testing::FakeEditor;
use knox_host::{Shared, Window};
use knox_types::protocol::core::{HistoryDelete, HistoryList, HistoryLoad, HistorySave};
use knox_util::testing::{GlobalDir, TempDir};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tokio::runtime::Handle;

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if from.is_dir() {
            copy(&from, &to);
        } else {
            fs::copy(&from, &to).unwrap();
        }
    }
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

struct Old {
    home: GlobalDir,
    dir: TempDir,
    storage: TempDir,
}

impl Old {
    fn new() -> Self {
        let home = GlobalDir::new();
        copy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/home-2.0.0"), home.path());
        Self { home, dir: TempDir::new("migration"), storage: TempDir::new("migration-storage") }
    }

    async fn window(&self) -> Arc<Window> {
        let editor = Arc::new(FakeEditor { folders: vec![self.dir.path().into()], ..Default::default() });
        let shared = Arc::new(Shared::new(self.storage.path().into(), editor.clone()));
        let window = Window::open_on(Handle::current(), shared, editor, Arc::new(|_| {}), Features::default(), None);
        window.config.reload_profiles().await.unwrap();
        window
    }
}

#[tokio::test]
async fn the_models_of_the_config_are_there() {
    let old = Old::new();
    let before = fs::read_to_string(old.home.path().join("config.yaml")).unwrap();
    let window = old.window().await;
    let config = window.config.config().await.unwrap();
    let [model] = &config.settings.models[..] else { panic!("one model: {:?}", config.settings.models) };
    assert_eq!((model.title.as_str(), model.provider.as_str(), model.model.as_str()), ("My GPT", "openai", "gpt-4o"));
    assert_eq!(fs::read_to_string(old.home.path().join("config.yaml")).unwrap(), before);
    window.end().await;
}

#[tokio::test]
async fn the_chats_are_listed_loaded_saved_and_deleted() {
    let old = Old::new();
    let window = old.window().await;
    let ids = async |workspace: Option<&str>| {
        let request = HistoryList { workspace_directory: workspace.map(Into::into), ..Default::default() };
        let mut ids: Vec<_> = window.messenger.request(request).await.unwrap().into_iter().map(|session| session.session_id).collect();
        ids.sort();
        ids
    };
    assert_eq!((ids(None).await, ids(Some("/work/app")).await), (vec!["sess-a".into(), "sess-b".into()], vec!["sess-a".to_string()]));

    let mut session = window.messenger.request(HistoryLoad { id: "sess-a".into() }).await.unwrap();
    assert_eq!((session.title.as_str(), session.history.len()), ("Fix login", 2));
    let sessions = old.home.path().join("sessions");
    let before = fs::read_to_string(sessions.join("sess-a.json")).unwrap();
    session.title = "Fix login (renamed)".into();
    window.messenger.request(HistorySave { session: session.clone() }).await.unwrap();
    window.messenger.request(HistorySave { session }).await.unwrap();
    assert_eq!(window.messenger.request(HistoryLoad { id: "sess-a".into() }).await.unwrap().title, "Fix login (renamed)");
    window.messenger.request(HistoryDelete { id: "sess-b".into() }).await.unwrap();
    assert_eq!(ids(None).await, ["sess-a"]);

    // The file of the old version is kept once, and an entry that this version does not read stays in the list.
    assert_eq!(names(&sessions), ["sess-a.json", "sess-a.json.v0.bak", "sessions.json"]);
    assert_eq!(fs::read_to_string(sessions.join("sess-a.json.v0.bak")).unwrap(), before);
    let list: Value = serde_json::from_str(&fs::read_to_string(sessions.join("sessions.json")).unwrap()).unwrap();
    assert!(list.as_array().unwrap().iter().any(|entry| entry["session_id"] == "ancient"), "{list}");
    window.end().await;
}

#[tokio::test]
async fn the_memory_is_backed_up_once_and_keeps_every_row() {
    let old = Old::new();
    for _ in 0..2 {
        let window = old.window().await;
        window.end().await;
        let brain = Brain::of_user();
        let rows = |sql: &str| brain.db().unwrap().rows::<(String,)>(sql, []).unwrap().into_iter().map(|(text,)| text).collect::<Vec<_>>();
        assert_eq!(rows("SELECT id FROM brain_sessions ORDER BY id"), ["sess-a", "sess-b"]);
        assert_eq!(rows("SELECT CAST(id AS TEXT) FROM brain_episodic").len(), 2);
        assert_eq!(rows("SELECT title FROM brain_semantic ORDER BY id"), ["Auth lives in auth.ts", "Use pnpm"]);

        let backups: Vec<_> = names(&backups_dir(brain.path())).into_iter().filter(|name| name.ends_with(".sqlite")).collect();
        assert!(backups.len() == 1 && backups[0].starts_with("brain-v0-"), "{backups:?}");
        assert!(!names(brain.path().parent().unwrap()).iter().any(|name| name.contains(".corrupt-")));
        brain.close();
    }
}
