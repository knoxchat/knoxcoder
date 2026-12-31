// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Recipes in a window without a core: the test itself runs the tools (`recipeReplay.vitest.ts`, `recipeCapture.vitest.ts`,
//! `recipeList.vitest.ts`). Whole turns with recipes are in [`crate::connect`].

mod numbers;
mod pages;
mod replays;

use super::*;
use crate::Shared;
use crate::testing::{FakeEditor, open_window};
use knox_brain::recipes::{NewRecipe, Oracle, OracleKind, Status, Step, StepKind};
use knox_core::memory::{MemoryParts, Switches};
use knox_types::ContextItem;
use knox_types::protocol::core::{ToolOutput, ToolsCall};
use knox_util::crypto::sha256_hex;
use knox_util::testing::{GlobalDir, TempDir};
use serde_json::Value;

type Tool = Box<dyn Fn(&str, &Value) -> Result<Vec<ContextItem>> + Send + Sync>;

/// A window on a folder with the recipes of a brain.
struct Place {
    recipes: Arc<WindowRecipes>,
    window: Arc<Window>,
    editor: Arc<FakeEditor>,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    tool: Arc<Mutex<Tool>>,
    dir: TempDir,
    _storage: TempDir,
    _home: GlobalDir,
}

fn terminal(exit: i32, content: &str) -> Vec<ContextItem> {
    vec![ContextItem::new("Terminal", format!("Terminal command exited {exit}"), content)]
}

/// Does what the tools do, without a question.
fn obedient(root: PathBuf) -> Tool {
    Box::new(move |name, args| {
        let path = |key: &str| root.join(args[key].as_str().unwrap_or_default());
        match name {
            "builtin_write_file" => {
                std::fs::create_dir_all(path("filepath").parent().unwrap())?;
                std::fs::write(path("filepath"), args["contents"].as_str().unwrap())?;
            }
            "builtin_delete_file" => std::fs::remove_file(path("filepath"))?,
            _ => return Ok(terminal(0, "all green")),
        }
        Ok(Vec::new())
    })
}

impl Place {
    async fn new() -> Self {
        let (home, dir, storage) = (GlobalDir::new(), TempDir::new("recipes"), TempDir::new("recipes-storage"));
        let editor = Arc::new(FakeEditor { folders: vec![dir.path().into()], ..FakeEditor::default() });
        editor.change_setting("knoxchat.recipes.enabled", true.into());
        let shared = Arc::new(Shared::new(storage.path().into(), editor.clone()));
        let (window, _) = open_window(&shared, &editor);
        window.open_checkpoints().await;
        let memory = WindowMemory::new(MemoryParts {
            runtime: Handle::current(),
            ripgrep: PathBuf::new(),
            catalogs: shared.models.catalogs.clone(),
            blob_size: Box::new(|_| 0),
            switches: Switches { recipes: true, ..Switches::default() },
        });
        // The first look at the store, a second after it was opened, deletes blobs that nobody needs.
        let brain = memory.brain().clone();
        window.checkpoints.manager.shared.pins.register_blobs(store::BLOB_PINS, Arc::new(move || store::pinned_blobs(&*brain.db()?)));
        let recipes = WindowRecipes::new(memory, editor.clone(), Handle::current());
        recipes.serve(&window);
        let calls: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let tool = Arc::new(Mutex::new(obedient(dir.path().into())));
        let (log, run) = (calls.clone(), tool.clone());
        window.messenger.on(move |call: ToolsCall| {
            let args = serde_json::from_str(&call.tool_call.function.arguments).unwrap();
            let done = run.lock().unwrap()(&call.tool_call.function.name, &args);
            log.lock().unwrap().push((call.tool_call.function.name, args));
            async move { Ok(ToolOutput { context_items: done? }) }
        });
        Self { recipes, window, editor, calls, tool, dir, _storage: storage, _home: home }
    }

    fn tools(&self, tool: impl Fn(&str, &Value) -> Result<Vec<ContextItem>> + Send + Sync + 'static) {
        *self.tool.lock().unwrap() = Box::new(tool);
    }

    fn calls(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.path().join(path)).ok()
    }

    async fn project(&self) -> Project {
        self.recipes.project().await.unwrap()
    }

    async fn site(&self) -> Site {
        self.recipes.site(&self.project().await).unwrap()
    }

    /// A verified recipe that writes files, whose check is a command.
    async fn verified(&self, name: &str, files: &[(&str, &str)]) -> Recipe {
        let site = self.site().await;
        let mut steps = Vec::new();
        for (path, text) in files {
            let hash = site.keep(text.as_bytes().to_vec()).await.unwrap();
            assert_eq!(hash, sha256_hex(text));
            steps.push(Step { kind: StepKind::WriteFile, path: Some(path.to_string()), blob_hash: Some(hash), ..Step::default() });
        }
        self.store(&self.project().await.id, name, steps).await
    }

    async fn store(&self, project_id: &str, name: &str, steps: Vec<Step>) -> Recipe {
        let oracle = Oracle { kind: OracleKind::Build, passed_at: "2026-01-01T00:00:00.000Z".into(), command: Some("npm run build".into()) };
        let new = NewRecipe {
            project_id: project_id.into(),
            title: name.into(),
            intent_text: name.into(),
            intent_fingerprint: name.into(),
            steps,
            oracle: Some(oracle),
            ..NewRecipe::default()
        };
        self.recipes.db(move |db| store::transition(db, &store::create(db, &new)?.0.id, Status::Verified)).await.unwrap()
    }

    async fn recipe(&self, id: &str) -> Recipe {
        let id = id.to_owned();
        self.recipes.db(move |db| store::must_get(db, &id)).await.unwrap()
    }
}
