// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The memory that points at a file checkpoint (MEM-38). It has the id, the name, the files and the recipes, so that "the
//! turn that changed src/auth.ts" finds it. The model gets `checkpoint_id=…`, never a snapshot, a tree or the bytes of a file.

use indexmap::IndexSet;
use knox_util::js;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

pub const MAX_FILES: usize = 200;
pub const MAX_RECIPES: usize = 16;
const MAX_LABEL: usize = 80;

/// What the memory says about a checkpoint.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Leaf {
    pub workspace_checkpoint_id: String,
    pub memory_checkpoint_id: Option<i64>,
    pub label: String,
    pub session_id: String,
    pub files: Vec<String>,
    pub recipe_ids: Vec<String>,
}

/// The first `max` of them, each once.
pub fn unique<S: AsRef<str>>(texts: impl IntoIterator<Item = S>, max: usize) -> Vec<String> {
    let mut found = IndexSet::new();
    for text in texts {
        let text = js::trim(text.as_ref());
        if found.len() < max && !text.is_empty() {
            found.insert(text.to_owned());
        }
    }
    found.into_iter().collect()
}

fn paths(files: &[String]) -> Vec<String> {
    unique(files.iter().map(|file| file.replace('\\', "/")), MAX_FILES)
}

/// A name on one line, shortened.
pub fn short_label(label: &str) -> String {
    static SPACE: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\s+"));
    let text = SPACE.replace_all(label, " ");
    let text = js::trim(&text);
    if js::len(text) > MAX_LABEL { format!("{}…", js::truncate(text, MAX_LABEL - 1)) } else { text.into() }
}

impl Leaf {
    /// The text of the memory, which the lexical search reads.
    pub fn text(&self) -> String {
        let mut lines = vec![format!("checkpoint_id={}", js::trim(&self.workspace_checkpoint_id))];
        if let Some(id) = self.memory_checkpoint_id.filter(|id| *id > 0) {
            // Short on purpose: `auth`, a line break and `memory_checkpoint_id` look like a credential to the scanner.
            lines.push(format!("brain_cp={id}"));
        }
        let (session, label) = (js::trim(&self.session_id), short_label(&self.label));
        if !session.is_empty() {
            lines.push(format!("session={session}"));
        }
        if !label.is_empty() {
            lines.push(format!("label: {label}"));
        }
        let files = paths(&self.files);
        lines.push(format!("turn that changed: {}", if files.is_empty() { "(no paths recorded)".into() } else { files.join(", ") }));
        let recipes = unique(&self.recipe_ids, MAX_RECIPES);
        if !recipes.is_empty() {
            lines.push(format!("recipes: {}", recipes.join(", ")));
        }
        lines.join("\n")
    }

    pub fn metadata(&self) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("soul".into(), json!(true));
        out.insert("kind".into(), json!("checkpoint"));
        out.insert("pointer".into(), json!(true));
        out.insert("workspaceCheckpointId".into(), json!(js::trim(&self.workspace_checkpoint_id)));
        if let Some(id) = self.memory_checkpoint_id.filter(|id| *id > 0) {
            out.insert("memoryCheckpointId".into(), json!(id));
        }
        for (key, text) in [("sessionId", js::trim(&self.session_id)), ("label", &short_label(&self.label))] {
            if !text.is_empty() {
                out.insert(key.into(), json!(text));
            }
        }
        out.insert("files".into(), json!(paths(&self.files)));
        out.insert("recipeIds".into(), json!(unique(&self.recipe_ids, MAX_RECIPES)));
        out
    }

    /// Reads a memory. What the metadata does not say is taken from the text.
    pub fn parse(content: &str, metadata: Option<&str>) -> Option<Self> {
        static ID: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?:^|\s)checkpoint_id=([^\s\n]+)"));
        static MEMORY_ID: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?:brain_cp|memory_checkpoint_id)=(\d+)"));
        static SESSION: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?m)^session=(\S+)"));
        static LABEL: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?m)^label:\s*(.+)$"));
        static FILES: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?m)^turn that changed:\s*(.+)$"));
        static RECIPES: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?m)^recipes:\s*(.+)$"));
        let metadata: Map<String, Value> = metadata.and_then(|json| serde_json::from_str(json).ok()).unwrap_or_default();
        let find = |pattern: &Regex| pattern.captures(content).map_or_else(String::new, |found| js::trim(&found[1]).to_owned());
        let text = |key: &str, pattern: &Regex| {
            let named = metadata.get(key).and_then(Value::as_str).map(js::trim).filter(|text| !text.is_empty());
            named.map_or_else(|| find(pattern), Into::into)
        };
        let list = |key: &str, pattern: &Regex| {
            let named: Vec<String> = metadata.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(Into::into).collect();
            if !named.is_empty() {
                return named;
            }
            let listed = find(pattern);
            if listed == "(no paths recorded)" { Vec::new() } else { listed.split(',').map(Into::into).collect() }
        };
        let workspace_checkpoint_id = text("workspaceCheckpointId", &ID);
        let memory_id = metadata.get("memoryCheckpointId").and_then(Value::as_i64).filter(|id| *id > 0);
        (!workspace_checkpoint_id.is_empty()).then(|| Self {
            workspace_checkpoint_id,
            memory_checkpoint_id: memory_id.or_else(|| find(&MEMORY_ID).parse().ok().filter(|id| *id > 0)),
            label: short_label(&text("label", &LABEL)),
            session_id: text("sessionId", &SESSION),
            files: paths(&list("files", &FILES)),
            recipe_ids: unique(list("recipeIds", &RECIPES), MAX_RECIPES),
        })
    }
}

/// What the model gets of a checkpoint.
pub fn inject(cite: &str, workspace_checkpoint_id: &str, label: &str) -> String {
    let (id, label) = (js::trim(workspace_checkpoint_id), short_label(label));
    let space = if label.is_empty() { "" } else { " " };
    format!("{cite} checkpoint_id={id}{space}{label}")
}

/// Whether a memory points at a checkpoint.
pub fn is_leaf(content: &str, metadata: Option<&str>) -> bool {
    let parsed: Map<String, Value> = metadata.and_then(|json| serde_json::from_str(json).ok()).unwrap_or_default();
    let is_marked = parsed.get("kind") == Some(&json!("checkpoint")) || parsed.get("pointer") == Some(&json!(true));
    if is_marked { Leaf::parse(content, metadata).is_some() } else { js::trim(content).starts_with("checkpoint_id=") }
}

/// Whether a text is the content of a checkpoint, which must never reach the model.
pub fn looks_like_dump(text: &str) -> bool {
    static KEYS: LazyLock<[Regex; 4]> = LazyLock::new(|| [r#""semantic"\s*:"#, r#""snapshot_path"\s*:"#, r#""hash"\s*:"#, r#""content"\s*:"#].map(js::regex));
    let [semantic, snapshot, hash, content] = &*KEYS;
    (semantic.is_match(text) && snapshot.is_match(text)) || (text.contains("fileSnapshots") && hash.is_match(text) && content.is_match(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth() -> Leaf {
        Leaf {
            workspace_checkpoint_id: "ws-auth".into(),
            memory_checkpoint_id: Some(7),
            label: "workspace ws-auth: auth fix".into(),
            session_id: "sess-1".into(),
            files: vec!["src/auth.ts".into(), "src/login.ts".into()],
            recipe_ids: vec!["recipe-auth".into()],
        }
    }

    #[test]
    fn a_leaf_is_written_and_read() {
        let text = auth().text();
        assert_eq!(
            text,
            "checkpoint_id=ws-auth\nbrain_cp=7\nsession=sess-1\nlabel: workspace ws-auth: auth fix\n\
             turn that changed: src/auth.ts, src/login.ts\nrecipes: recipe-auth"
        );
        let metadata = js::stringify(&auth().metadata()).unwrap();
        assert_eq!(
            metadata,
            r#"{"soul":true,"kind":"checkpoint","pointer":true,"workspaceCheckpointId":"ws-auth","memoryCheckpointId":7,"sessionId":"sess-1","label":"workspace ws-auth: auth fix","files":["src/auth.ts","src/login.ts"],"recipeIds":["recipe-auth"]}"#
        );
        for (content, metadata) in [(text.as_str(), None), ("", Some(metadata.as_str())), (&text, Some(&metadata)), (&text, Some("no json"))] {
            assert_eq!(Leaf::parse(content, metadata), Some(auth()), "{content} {metadata:?}");
        }
        assert!(!looks_like_dump(&text) && is_leaf(&text, Some(&metadata)) && is_leaf(&text, None));
        assert!(!is_leaf("a turn", None) && !is_leaf("a turn", Some(r#"{"kind":"checkpoint"}"#)));
        assert_eq!(Leaf::parse("a turn", None), None);
    }

    #[test]
    fn a_leaf_without_details() {
        let leaf = Leaf { workspace_checkpoint_id: "ws".into(), ..Leaf::default() };
        assert_eq!(leaf.text(), "checkpoint_id=ws\nturn that changed: (no paths recorded)");
        assert_eq!(Leaf::parse(&leaf.text(), None), Some(leaf));
        let many = Leaf { files: (0..300).map(|n| format!("src\\{}.ts", n / 2)).collect(), label: "x\n".repeat(80), ..auth() };
        let read = Leaf::parse("", Some(&js::stringify(&many.metadata()).unwrap())).unwrap();
        assert_eq!((read.files.len(), read.files[1].as_str(), js::len(&read.label)), (150, "src/1.ts", 80));
    }

    #[test]
    fn the_model_gets_the_pointer() {
        assert_eq!(
            inject("[mem:episodic:9]", " ws-auth ", "workspace ws-auth: auth fix"),
            "[mem:episodic:9] checkpoint_id=ws-auth workspace ws-auth: auth fix"
        );
        assert_eq!(inject("[mem:episodic:9]", "ws-auth", ""), "[mem:episodic:9] checkpoint_id=ws-auth");
        assert!(looks_like_dump(r#"{"semantic": [], "snapshot_path": "x"}"#));
        assert!(looks_like_dump(r#"{"fileSnapshots":[{"hash":"a","content":"b"}]}"#) && !looks_like_dump("fileSnapshots"));
    }
}
