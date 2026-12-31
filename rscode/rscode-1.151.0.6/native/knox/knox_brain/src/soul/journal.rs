// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Records soul events (`recordSoulEvent.ts`), and keeps the memory and the file checkpoints of a moment together.
//!
//! The working memory, the caches and the active session are those of the pipeline: it passes the session, and clears the rest
//! after a rewind.

use super::pointer::{self, Leaf, MAX_RECIPES};
use super::{Event, EventKind, Recorded, text};
use crate::brain::Brain;
use crate::recipes::memory_link::{self, Memories};
use crate::store::{Db, LOG, checkpoints, episodic, sessions, snapshots, tree};
use crate::types::{EpisodicMemory, EpisodicType, SemanticCategory, StoreInput};
use anyhow::Result;
use knox_util::{clock, js};
use parking_lot::Mutex;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

/// The events of a session that are kept at hand.
pub const MAX_HISTORY: usize = 20;

#[derive(Default)]
struct Session {
    history: Vec<Recorded>,
    last: Option<Recorded>,
}

/// The last events of every session. The database has them all.
pub struct Journal {
    sessions: Mutex<HashMap<String, Session>>,
    /// Whether a tool writes files (`should_verify_tool` of `knox_shell::build::verify`).
    writes_files: fn(&str) -> bool,
}

/// Drops the oldest events over `max`, reads before what changed or checked something: a recipe is made from those.
fn trim(mut history: Vec<Recorded>, max: usize, writes_files: fn(&str) -> bool) -> Vec<Recorded> {
    let lasts = |event: &Recorded| match event.kind {
        _ if event.oracle.is_some() => true,
        EventKind::BuildPass | EventKind::BuildFail | EventKind::QemuPanic | EventKind::UserCorrection | EventKind::Checkpoint => true,
        EventKind::ToolSuccess => !event.files.is_empty() && event.tool_name.as_deref().is_some_and(writes_files),
        _ => false,
    };
    let mut over = history.len().saturating_sub(max);
    for only_reads in [true, false] {
        history.retain(|event| {
            let drops = over > 0 && !(only_reads && lasts(event));
            over -= usize::from(drops);
            !drops
        });
    }
    history
}

/// What a checkpoint is remembered by.
#[derive(Clone, Debug, Default)]
pub struct Checkpoint {
    pub workspace_checkpoint_id: String,
    /// Else the memory keeps the name it has, or gets one of the id.
    pub label: Option<String>,
    /// Else the memory belongs to the checkpoint alone.
    pub session_id: Option<String>,
    /// None leaves those that are known.
    pub files: Vec<String>,
    /// `None` takes those with a step from this checkpoint.
    pub recipe_ids: Option<Vec<String>>,
}

/// What came of rewinding memory to a file checkpoint.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rewind {
    pub is_rewound: bool,
    pub memory_checkpoint_id: Option<i64>,
    pub trimmed_turns: u64,
    pub message: String,
}

impl Journal {
    pub fn new(writes_files: fn(&str) -> bool) -> Self {
        Self { sessions: Mutex::default(), writes_files }
    }

    pub fn last(&self, session_id: &str) -> Option<Recorded> {
        self.sessions.lock().get(session_id)?.last.clone()
    }

    /// The last events of a session, oldest first.
    pub fn events(&self, session_id: &str) -> Vec<Recorded> {
        self.sessions.lock().get(session_id).map(|session| session.history.clone()).unwrap_or_default()
    }

    /// Records what happened as an episodic memory; its id, 0 while memory is off or without a session. Long-term memories are
    /// made of the turn as a whole, not of every edit (FIX-19). After a restore the caches of the prompt are out of date.
    pub fn record(&self, brain: &Brain, event: Event) -> Result<i64> {
        if event.session_id.is_empty() {
            return Ok(0);
        }
        let episodic_id = if brain.is_enabled() { add(&*brain.db()?, &event)? } else { 0 };
        let recorded = Recorded { event, episodic_id };
        let mut sessions = self.sessions.lock();
        let session = sessions.entry(recorded.session_id.clone()).or_default();
        session.last = Some(recorded.clone());
        session.history.push(recorded);
        session.history = trim(std::mem::take(&mut session.history), MAX_HISTORY, self.writes_files);
        Ok(episodic_id)
    }

    /// Takes a snapshot of the brain when a conversation is compacted, and links it to the last file checkpoint.
    pub fn pin_compaction(&self, brain: &Brain, compaction: &Compaction<'_>) -> Result<i64> {
        let Some(session_id) = compaction.session_id.filter(|id| !id.is_empty()) else { return Ok(0) };
        let last = self.last(session_id).unwrap_or_default().event;
        let label = format!("compaction {}", clock::now_iso());
        let snapshot = brain.db().and_then(|db| snapshots::create(&db, &label, last.workspace_checkpoint_id.as_deref(), false));
        let snapshot = snapshot.inspect_err(|error| LOG.warn(format!("No snapshot of the brain at a compaction: {error:#}"))).ok();
        let Compaction { messages_before, messages_after, tokens_saved, summary, .. } = compaction;
        let mut text = format!("Compacted chat {messages_before}→{messages_after} (saved ~{tokens_saved} tokens)");
        if !summary.is_empty() {
            text.push_str(&format!("\n{}", js::truncate(summary, 400)));
        }
        let event = Event {
            session_id: session_id.into(),
            kind: EventKind::Compaction,
            files: last.files,
            workspace_checkpoint_id: last.workspace_checkpoint_id,
            memory_checkpoint_id: snapshot.map(|snapshot| snapshot.id),
            ok: true,
            summary: text,
            ..Event::default()
        };
        self.record(brain, event)
    }

    /// Takes a snapshot of the brain with a file checkpoint, once, so that "restore files and memory" can bring both back, and
    /// writes the memory that points at it. `compress` is the `compress_snapshots` of the checkpoint settings. Does nothing
    /// while the brain is closed. The files are saved already, so what fails here is logged.
    pub fn pin_checkpoint(&self, brain: &Brain, checkpoint: &Checkpoint, compress: bool) -> Option<i64> {
        let id = checkpoint.workspace_checkpoint_id.as_str();
        if js::trim(id).is_empty() || !brain.is_open() {
            return None;
        }
        let label = checkpoint.label.clone().unwrap_or_else(|| format!("workspace {}", js::truncate(id, 8)));
        let snapshot = brain.db().and_then(|db| match snapshots::of_workspace(&db, id)? {
            Some(known) => Ok(known),
            None => snapshots::create(&db, &label, Some(id), compress),
        });
        let snapshot = snapshot.inspect_err(|error| LOG.warn(format!("No snapshot of the brain with checkpoint {id}: {error:#}"))).ok();
        let memory_checkpoint_id = snapshot.map(|snapshot| snapshot.id);
        if let Err(error) = self.index_checkpoint(brain, checkpoint, memory_checkpoint_id) {
            LOG.warn(format!("No memory of checkpoint {id}: {error:#}"));
        }
        memory_checkpoint_id
    }

    /// Writes the memory that points at a file checkpoint, or renews it (MEM-38); its id, 0 while the brain is closed.
    pub fn index_checkpoint(&self, brain: &Brain, checkpoint: &Checkpoint, memory_checkpoint_id: Option<i64>) -> Result<i64> {
        let id = js::trim(&checkpoint.workspace_checkpoint_id);
        if id.is_empty() || !brain.is_open() {
            return Ok(0);
        }
        let db = brain.db()?;
        let known = episodic::checkpoint_leaf(&db, id)?;
        let old = known.as_ref().and_then(|known| Leaf::parse(&known.content, known.metadata.as_deref())).unwrap_or_default();
        let recipes = match &checkpoint.recipe_ids {
            Some(recipes) => pointer::unique(recipes, MAX_RECIPES),
            None => recipes_of(&db, id)?,
        };
        let files = pointer::unique(checkpoint.files.iter().map(|file| file.replace('\\', "/")), pointer::MAX_FILES);
        let session_id = checkpoint.session_id.as_deref().map(js::trim).filter(|id| !id.is_empty());
        let label = checkpoint.label.clone().unwrap_or(old.label);
        let label = label.split(js::is_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
        let leaf = Leaf {
            workspace_checkpoint_id: id.into(),
            memory_checkpoint_id: memory_checkpoint_id.or(old.memory_checkpoint_id),
            label: if label.is_empty() { format!("workspace {}", js::truncate(id, 8)) } else { label },
            session_id: session_id.map_or_else(|| format!("checkpoint:{id}"), Into::into),
            files: if files.is_empty() { old.files } else { files },
            recipe_ids: pointer::unique(old.recipe_ids.iter().chain(&recipes), MAX_RECIPES),
        };
        if let Some(EpisodicMemory { id, session_id, .. }) = known {
            let (content, metadata) = (leaf.text(), leaf.metadata());
            let tokens = tree::estimate_tokens(&content);
            episodic::rewrite(&db, id, &episodic::Rewrite { content: &content, metadata: Some(&metadata), token_count: Some(tokens), importance: Some(0.75) })?;
            self.renew(&session_id, &leaf, &metadata);
            return Ok(id);
        }
        drop(db);
        let event = Event {
            session_id: leaf.session_id.clone(),
            kind: EventKind::Checkpoint,
            workspace_checkpoint_id: Some(id.into()),
            memory_checkpoint_id: leaf.memory_checkpoint_id,
            ok: true,
            summary: leaf.label.clone(),
            metadata: leaf.metadata(),
            files: leaf.files,
            ..Event::default()
        };
        self.record(brain, event)
    }

    /// Brings the event of a checkpoint up to date with its memory.
    fn renew(&self, session_id: &str, leaf: &Leaf, metadata: &Map<String, Value>) {
        let mut sessions = self.sessions.lock();
        let Some(session) = sessions.get_mut(session_id) else { return };
        for Recorded { event, .. } in session.history.iter_mut().chain(&mut session.last) {
            if event.kind == EventKind::Checkpoint && event.workspace_checkpoint_id.as_ref() == Some(&leaf.workspace_checkpoint_id) {
                event.files.clone_from(&leaf.files);
                event.summary.clone_from(&leaf.label);
                event.memory_checkpoint_id = leaf.memory_checkpoint_id;
                event.metadata.extend(metadata.clone());
            }
        }
    }
}

/// A conversation that was compacted.
#[derive(Clone, Copy, Debug, Default)]
pub struct Compaction<'a> {
    pub session_id: Option<&'a str>,
    pub tokens_saved: u64,
    pub messages_before: usize,
    pub messages_after: usize,
    pub summary: &'a str,
}

fn add(db: &Db, event: &Event) -> Result<i64> {
    let content = match event.kind {
        EventKind::Checkpoint => {
            let recipe_ids =
                event.metadata.get("recipeIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(Into::into).collect();
            let leaf = Leaf {
                workspace_checkpoint_id: event.workspace_checkpoint_id.clone().unwrap_or_default(),
                memory_checkpoint_id: event.memory_checkpoint_id,
                label: event.summary.clone(),
                session_id: event.session_id.clone(),
                files: event.files.clone(),
                recipe_ids,
            };
            leaf.text()
        }
        _ => text::event(event),
    };
    let importance = match event.kind {
        EventKind::ToolDenied | EventKind::Restore | EventKind::BuildFail | EventKind::QemuPanic | EventKind::UserCorrection => 0.8,
        EventKind::Checkpoint => 0.75,
        EventKind::Compaction | EventKind::BuildPass => 0.7,
        EventKind::ToolSuccess | EventKind::ToolError | EventKind::BisectStep => 0.55,
    };
    let mut metadata = Map::new();
    metadata.insert("soul".into(), json!(true));
    metadata.insert("kind".into(), json!(event.kind));
    let known = [
        ("toolName", json!(event.tool_name)),
        ("files", json!(event.files)),
        ("workspaceCheckpointId", json!(event.workspace_checkpoint_id)),
        ("policy", json!(event.policy)),
    ];
    metadata.extend(known.into_iter().filter(|(_, value)| !value.is_null()).map(|(key, value)| (key.to_owned(), value)));
    metadata.extend(event.metadata.clone());
    if let Some(oracle) = &event.oracle {
        metadata.insert("oracle".into(), serde_json::to_value(oracle)?);
    }
    let turn = episodic::NewTurn {
        session_id: &event.session_id,
        kind: if event.ok { EpisodicType::ToolResult } else { EpisodicType::ToolCall },
        role: "tool",
        content: &content,
        token_count: tree::estimate_tokens(&content),
        importance: Some(importance),
        metadata,
        ..episodic::NewTurn::default()
    };
    episodic::add(db, &turn)
}

/// The recipes with a file from this checkpoint.
fn recipes_of(db: &Db, workspace_checkpoint_id: &str) -> Result<Vec<String>> {
    let sql = "SELECT DISTINCT recipe_id FROM brain_recipe_steps WHERE checkpoint_id = ? AND recipe_id != '' ORDER BY recipe_id LIMIT ?";
    db.values(sql, (workspace_checkpoint_id, MAX_RECIPES as i64))
}

/// Drops the snapshots that were taken with a file checkpoint which is gone; how many. Does nothing while the brain is closed.
pub fn forget_checkpoint(brain: &Brain, workspace_checkpoint_id: &str) -> Result<usize> {
    if js::trim(workspace_checkpoint_id).is_empty() || !brain.is_open() {
        return Ok(0);
    }
    snapshots::delete_of_workspace(&*brain.db()?, workspace_checkpoint_id)
}

/// Brings memory back to a file checkpoint, when the user asks for it with the files: the snapshot of that moment, else the
/// last one before it, without the turns of the session after it. The files are restored already, so what fails is told.
/// The caller clears the working memory and the caches of the prompt.
pub async fn rewind(brain: &Brain, session_id: &str, workspace_checkpoint_id: &str, created_at: Option<&str>, memories: &dyn Memories) -> Rewind {
    let roll_back = || -> Result<Option<(i64, String)>> {
        let db = brain.db()?;
        let snapshot = match (snapshots::of_workspace(&db, workspace_checkpoint_id)?, created_at) {
            (None, Some(at)) => snapshots::nearest_before(&db, at)?,
            (linked, _) => linked,
        };
        snapshot.map(|snapshot| Ok((snapshot.id, checkpoints::roll_back(&db, snapshot.id)?))).transpose()
    };
    let mut out = Rewind::default();
    let line = match roll_back() {
        Ok(Some((id, restored))) => {
            out.memory_checkpoint_id = Some(id);
            memory_link::link_lost(brain, memories).await;
            restored
        }
        Ok(None) => "No linked memory checkpoint; semantic memory left in place".into(),
        Err(error) => format!("{error:#}"),
    };
    if let Some(at) = created_at.filter(|_| !session_id.is_empty()) {
        out.trimmed_turns = brain.db().and_then(|db| sessions::trim_after(&db, session_id, at)).unwrap_or_else(|error| {
            LOG.warn(format!("The turns after a checkpoint stay: {error:#}"));
            0
        });
    }
    let turns = match out.trimmed_turns {
        0 => "No later episodic turns to trim".into(),
        1 => "Trimmed 1 later episodic turn".into(),
        count => format!("Trimmed {count} later episodic turns"),
    };
    out.is_rewound = out.memory_checkpoint_id.is_some() || out.trimmed_turns > 0;
    out.message = format!("{}. {turns}", line.lines().next().unwrap_or_default());
    out
}

/// The summary of a finished task (`autoStoreTask`). The caller stores it, learns from its text as from a turn, and calls
/// `project_memory::remember_task` with the files.
pub fn finished_task(task: &str, files: &[String], summary: &str, session_id: Option<&str>) -> StoreInput {
    let files = if files.is_empty() { String::new() } else { format!("Files: {}", files.join(", ")) };
    let content = [format!("Task: {task}"), files, summary.into()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n");
    StoreInput {
        category: SemanticCategory::Summary,
        title: format!("Completed: {}", js::truncate(task, 100)),
        content,
        keywords: Some("task-completion".into()),
        importance: Some(0.6),
        session_id: session_id.map(Into::into),
        ..StoreInput::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::tests::{Facts, write};
    use crate::recipes::{NewRecipe, Oracle, OracleKind, Recipe, Status, store};
    use crate::soul::oracle::Verdict;
    use crate::store::{outcomes, reconcile, semantic};
    use crate::testing::{TestBrain, session};

    fn writes_files(tool: &str) -> bool {
        tool == "builtin_edit_file"
    }

    fn journal() -> Journal {
        Journal::new(writes_files)
    }

    fn used(tool: &str, files: &[&str]) -> Event {
        let files = files.iter().map(ToString::to_string).collect();
        Event { session_id: "s".into(), tool_name: Some(tool.into()), files, ok: true, summary: "x".into(), ..Event::default() }
    }

    #[test]
    fn what_changed_or_checked_something_is_kept() {
        let event = |n: i64| {
            let mut event = if n == 3 || n == 22 { used("builtin_edit_file", &["src/a.ts"]) } else { used("builtin_read_file", &[]) };
            event.oracle = (n == 22).then_some(Verdict { kind: OracleKind::Lsp, passed: true, command: None, signature: None });
            Recorded { event, episodic_id: n + 1 }
        };
        let ids = |events: Vec<Recorded>| events.iter().map(|event| event.episodic_id).collect::<Vec<_>>();
        let kept = ids(trim((0..25).map(event).collect(), MAX_HISTORY, writes_files));
        assert_eq!(kept, [vec![4], (7..=25).collect()].concat());
        let edits = (0..25).map(|n| Recorded { event: used("builtin_edit_file", &["a"]), episodic_id: n }).chain([event(30)]).collect();
        assert_eq!(ids(trim(edits, MAX_HISTORY, writes_files)), (5..25).collect::<Vec<_>>());
    }

    #[test]
    fn an_event_is_an_episodic_memory() {
        let brain = TestBrain::new();
        let journal = journal();
        let event = Event {
            workspace_checkpoint_id: Some("cp-1".into()),
            oracle: Some(Verdict { kind: OracleKind::Test, passed: true, command: Some("npm test".into()), signature: None }),
            metadata: Map::from_iter([("command".to_owned(), json!("npm test"))]),
            ..used("builtin_edit_file", &["src/a.ts"])
        };
        let id = journal.record(&brain.brain, event.clone()).unwrap();
        let stored = episodic::get(&brain.db(), id).unwrap().unwrap();
        assert_eq!((stored.role.as_str(), stored.kind, stored.importance_score), ("tool", EpisodicType::ToolResult, 0.55));
        assert_eq!(stored.content, "[soul tool_success] tool=builtin_edit_file checkpoint_id=cp-1 ok=true files=src/a.ts\nx");
        assert_eq!(
            stored.metadata.unwrap(),
            r#"{"soul":true,"kind":"tool_success","toolName":"builtin_edit_file","files":["src/a.ts"],"workspaceCheckpointId":"cp-1","command":"npm test","oracle":{"kind":"test","passed":true,"command":"npm test"}}"#
        );
        assert_eq!(journal.last("s"), Some(Recorded { event, episodic_id: id }));
        assert_eq!((journal.events("s").len(), journal.events("other").len(), journal.last("other")), (1, 0, None));

        let correction = Event { kind: EventKind::UserCorrection, ok: false, ..used("", &[]) };
        let id = journal.record(&brain.brain, correction).unwrap();
        let stored = episodic::get(&brain.db(), id).unwrap().unwrap();
        assert_eq!((stored.kind, stored.importance_score), (EpisodicType::ToolCall, 0.8));
        assert_eq!(journal.record(&brain.brain, Event::default()).unwrap(), 0);
        brain.brain.set_enabled(false);
        assert_eq!(journal.record(&brain.brain, used("builtin_edit_file", &["b"])).unwrap(), 0);
        assert_eq!((journal.events("s").len(), brain.db().count("SELECT COUNT(*) FROM brain_episodic", []).unwrap()), (3, 2));
    }

    fn checkpoint(id: &str, label: &str, files: &[&str]) -> Checkpoint {
        Checkpoint {
            workspace_checkpoint_id: id.into(),
            label: Some(label.into()),
            session_id: Some("s".into()),
            files: files.iter().map(ToString::to_string).collect(),
            recipe_ids: None,
        }
    }

    fn verified(brain: &TestBrain, intent: &str, checkpoint_id: &str) -> Recipe {
        let step = crate::recipes::Step { checkpoint_id: Some(checkpoint_id.into()), ..write("src/auth.ts", &"ab".repeat(32)) };
        let oracle = Some(Oracle { kind: OracleKind::Test, passed_at: "2026-01-01T00:00:00.000Z".into(), command: None });
        let new = NewRecipe {
            project_id: "p".into(),
            title: intent.into(),
            intent_text: intent.into(),
            intent_fingerprint: intent.into(),
            steps: vec![step],
            oracle,
            ..NewRecipe::default()
        };
        let recipe = store::create(&brain.db(), &new).unwrap().0;
        store::transition(&brain.db(), &recipe.id, Status::Verified).unwrap()
    }

    /// MEM-38.
    #[test]
    fn a_checkpoint_has_one_memory() {
        let brain = TestBrain::new();
        let journal = journal();
        let closed = crate::brain::Brain::new(brain.dir.path().join("closed.sqlite"));
        assert_eq!(journal.pin_checkpoint(&closed, &checkpoint("ws-1", "x", &[]), true), None);
        session(&brain.db(), "s");
        let recipe = verified(&brain, "auth recipe", "ws-login");

        let first =
            journal.pin_checkpoint(&brain.brain, &checkpoint("ws-login", "workspace ws-login:  auth\nfix", &["src\\auth.ts", "src/login.ts"]), true).unwrap();
        let leaf = episodic::checkpoint_leaf(&brain.db(), "ws-login").unwrap().unwrap();
        assert_eq!((leaf.session_id.as_str(), leaf.importance_score), ("s", 0.75));
        assert_eq!(
            leaf.content,
            format!(
                "checkpoint_id=ws-login\nbrain_cp={first}\nsession=s\nlabel: workspace ws-login: auth fix\nturn that changed: src/auth.ts, src/login.ts\nrecipes: {}",
                recipe.id
            )
        );
        assert!(pointer::is_leaf(&leaf.content, leaf.metadata.as_deref()) && !pointer::looks_like_dump(&leaf.content));

        let again = Checkpoint { recipe_ids: Some(vec!["other".into()]), ..checkpoint("ws-login", "auth fix again", &["src/session.ts"]) };
        assert_eq!(journal.pin_checkpoint(&brain.brain, &again, true), Some(first));
        let renewed = episodic::checkpoint_leaf(&brain.db(), "ws-login").unwrap().unwrap();
        assert_eq!(renewed.id, leaf.id);
        assert!(renewed.content.ends_with(&format!("label: auth fix again\nturn that changed: src/session.ts\nrecipes: {}, other", recipe.id)));
        let last = journal.last("s").unwrap();
        assert_eq!((last.summary.as_str(), last.files.as_slice(), journal.events("s").len()), ("auth fix again", &["src/session.ts".to_owned()][..], 1));

        // Without a label and files the memory keeps those it has; without a session it belongs to the checkpoint.
        let bare = |id: &str| Checkpoint { workspace_checkpoint_id: id.into(), ..Checkpoint::default() };
        journal.index_checkpoint(&brain.brain, &bare("ws-login"), None).unwrap();
        let kept = episodic::checkpoint_leaf(&brain.db(), "ws-login").unwrap().unwrap();
        assert!(kept.content.contains(&format!("brain_cp={first}\n")) && kept.content.contains("label: auth fix again\nturn that changed: src/session.ts\n"));
        let id = journal.index_checkpoint(&brain.brain, &bare("0123456789"), None).unwrap();
        let alone = episodic::get(&brain.db(), id).unwrap().unwrap();
        assert_eq!((alone.session_id.as_str(), alone.token_count), ("checkpoint:0123456789", (alone.content.len() as i64 + 3) / 4));
        assert!(alone.content.contains("label: workspace 01234567\n"));

        assert_eq!((forget_checkpoint(&brain.brain, "ws-login").unwrap(), forget_checkpoint(&brain.brain, " ").unwrap()), (1, 0));
        assert_eq!(snapshots::of_workspace(&brain.db(), "ws-login").unwrap().map(|snapshot| snapshot.id), None);
    }

    #[test]
    fn a_compaction_is_linked_to_the_last_checkpoint() {
        let brain = TestBrain::new();
        let journal = journal();
        let edit = Event { workspace_checkpoint_id: Some("cp-1".into()), ..used("builtin_edit_file", &["src/a.ts"]) };
        journal.record(&brain.brain, edit).unwrap();
        let summary = "y".repeat(500);
        let compaction = Compaction { session_id: Some("s"), tokens_saved: 900, messages_before: 40, messages_after: 6, summary: &summary };
        journal.pin_compaction(&brain.brain, &compaction).unwrap();
        let last = journal.last("s").unwrap();
        let snapshot = snapshots::of_workspace(&brain.db(), "cp-1").unwrap().unwrap();
        assert_eq!((last.kind, last.memory_checkpoint_id, last.files.len()), (EventKind::Compaction, Some(snapshot.id), 1));
        assert_eq!(last.summary, format!("Compacted chat 40→6 (saved ~900 tokens)\n{}", "y".repeat(400)));
        assert!(snapshot.label.starts_with("compaction 2"));
        assert_eq!(journal.pin_compaction(&brain.brain, &Compaction::default()).unwrap(), 0);
    }

    fn remember(brain: &TestBrain, title: &str) -> i64 {
        let fact = StoreInput { title: title.into(), content: format!("{title} token"), session_id: Some("s".into()), ..StoreInput::default() };
        reconcile::store(&brain.db(), &fact).unwrap().id
    }

    #[tokio::test]
    async fn memory_goes_back_to_a_checkpoint() {
        let brain = TestBrain::new();
        let (journal, facts) = (journal(), Facts(&brain.brain));
        session(&brain.db(), "s");
        let original = remember(&brain, "rewind original");
        let pinned = journal.pin_checkpoint(&brain.brain, &checkpoint("ws-rewind", "pin", &[]), true).unwrap();
        let created_at = snapshots::get(&brain.db(), pinned).unwrap().unwrap().created_at;
        let later = remember(&brain, "completely different");
        journal.record(&brain.brain, used("builtin_edit_file", &["a"])).unwrap();
        brain.db().run("UPDATE brain_episodic SET created_at = datetime('now', '+1 hour') WHERE metadata LIKE '%tool_success%'", []).unwrap();

        let rewound = rewind(&brain.brain, "s", "ws-rewind", Some(&created_at), &facts).await;
        assert_eq!((rewound.is_rewound, rewound.memory_checkpoint_id, rewound.trimmed_turns), (true, Some(pinned), 1));
        assert!(
            rewound.message.starts_with("Rolled back to checkpoint \"pin\" — restored 1 semantic")
                && rewound.message.ends_with(". Trimmed 1 later episodic turn")
        );
        assert!(semantic::get(&brain.db(), original).unwrap().is_some() && semantic::get(&brain.db(), later).unwrap().is_none());

        // The last snapshot before a checkpoint without one; else memory stays.
        assert_eq!(rewind(&brain.brain, "s", "ws-other", Some("2999-01-01T00:00:00.000Z"), &facts).await.memory_checkpoint_id, Some(pinned));
        let stays = rewind(&brain.brain, "s", "ws-other", None, &facts).await;
        let message = "No linked memory checkpoint; semantic memory left in place. No later episodic turns to trim";
        assert_eq!(stays, Rewind { message: message.into(), ..Rewind::default() });
        // A snapshot that cannot be read is told, and is no rewind.
        let path = snapshots::get(&brain.db(), pinned).unwrap().unwrap().snapshot_path;
        std::fs::remove_file(path).unwrap();
        let broken = rewind(&brain.brain, "s", "ws-rewind", None, &facts).await;
        assert!(!broken.is_rewound && broken.memory_checkpoint_id.is_none() && !broken.message.starts_with("No linked"), "{broken:?}");
    }

    /// MEM-36.
    #[tokio::test]
    async fn recipes_come_back_with_their_facts() {
        let brain = TestBrain::new();
        let (journal, facts) = (journal(), Facts(&brain.brain));
        let link = async |recipe| memory_link::link(&brain.brain, recipe, &facts).await.unwrap();
        let recipe = link(verified(&brain, "replay login form", "ws-mem36")).await;
        let fact = recipe.memory_id.unwrap();
        outcomes::record_replay(
            &brain.db(),
            &outcomes::Replay { recipe_id: &recipe.id, memory_id: Some(fact), session_id: None, outcome: outcomes::ReplayOutcome::Ok, count: 1 },
        )
        .unwrap();
        journal.pin_checkpoint(&brain.brain, &checkpoint("ws-mem36", "recipe capture", &[]), true).unwrap();
        let later = link(verified(&brain, "captured after the pin", "ws-later")).await;
        store::delete(&brain.db(), &recipe.id).unwrap();

        assert!(rewind(&brain.brain, "s", "ws-mem36", None, &facts).await.is_rewound);
        let back = store::must_get(&brain.db(), &recipe.id).unwrap();
        assert_eq!((back.status, back.memory_id, back.steps.len()), (Status::Verified, Some(fact), 1));
        assert!(semantic::get(&brain.db(), fact).unwrap().is_some() && store::get(&brain.db(), &later.id).unwrap().is_none());
        assert_eq!(brain.db().count("SELECT verified_count FROM brain_memory_outcomes WHERE memory_id = ?", [fact]).unwrap(), 1);

        // The fact is not in the snapshot: the recipe gets another one.
        brain.db().run("DELETE FROM brain_semantic WHERE id = ?", [fact]).unwrap();
        let pinned = journal.pin_checkpoint(&brain.brain, &checkpoint("ws-lost", "relink", &[]), false).unwrap();
        assert_eq!(rewind(&brain.brain, "s", "ws-lost", None, &facts).await.memory_checkpoint_id, Some(pinned));
        let again = store::must_get(&brain.db(), &recipe.id).unwrap().memory_id.unwrap();
        assert_ne!(again, fact);
        assert!(semantic::get(&brain.db(), again).unwrap().unwrap().content.contains(&format!("recipe_id: {}", recipe.id)));
    }

    #[test]
    fn the_summary_of_a_task() {
        let task = finished_task("Add login", &["a.ts".into(), "b.ts".into()], "It works", Some("s"));
        assert_eq!((task.title.as_str(), task.content.as_str()), ("Completed: Add login", "Task: Add login\nFiles: a.ts, b.ts\nIt works"));
        assert_eq!(finished_task("Add login", &[], "", None).content, "Task: Add login");
    }
}
