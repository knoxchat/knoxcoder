// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-63: recipes in a checkpoint bundle (`bundle.ts`).
//!
//! A recipe that is shared says what it does and nothing about its past. One that arrives is not trusted: it is checked
//! field by field and becomes a candidate that has to prove itself here. It never brings a command, an oracle or a status.

use super::memory_link::is_sha256;
use super::{NewRecipe, Precondition, Recipe, Scope, Slot, SlotKind, Status, Step, StepKind};
use anyhow::{Result, bail};
use knox_util::js;
use knox_util::redact::contains_secret;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

pub const MAX_RECIPES: usize = 200;
const MAX_STEPS: usize = 50;
const TEXT_MAX: usize = 500;
const INTENT_MAX: usize = 2000;
const PATH_MAX: usize = 400;

/// What travels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Shared {
    pub title: String,
    pub intent_text: String,
    pub intent_fingerprint: String,
    pub slots: Vec<Slot>,
    pub preconditions: Vec<Precondition>,
    pub steps: Vec<Step>,
}

impl Shared {
    /// The blobs that the bundle has to carry.
    pub fn blob_hashes(&self) -> impl Iterator<Item = &str> {
        self.steps.iter().flat_map(|step| [&step.blob_hash, &step.base_blob_hash]).filter_map(|hash| hash.as_deref())
    }
}

/// `None` for a recipe that is not shared: it is not verified, or it runs a command.
pub fn share(recipe: &Recipe) -> Option<Shared> {
    if recipe.status != Status::Verified || recipe.steps.iter().any(|step| !step.is_file()) {
        return None;
    }
    let slot = |slot: &Slot| Slot { name: slot.name.clone(), kind: slot.kind, ..Slot::default() };
    Some(Shared {
        title: recipe.title.clone(),
        intent_text: recipe.intent_text.clone(),
        intent_fingerprint: recipe.intent_fingerprint.clone(),
        slots: recipe.slots.iter().map(slot).collect(),
        preconditions: recipe.preconditions.iter().map(|check| Precondition::new(&check.kind, &check.value)).collect(),
        steps: recipe
            .steps
            .iter()
            .map(|step| Step { checkpoint_id: None, command: None, path: Some(step.path.clone().unwrap_or_default()), ..step.clone() })
            .collect(),
    })
}

/// An entry of a bundle that was not taken, by its place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rejected {
    /// `None` for the list as a whole.
    pub index: Option<usize>,
    pub reason: String,
}

/// Reads the `recipes` of a bundle, `None` when it has none, for the project that receives them. `blobs` are the hashes that
/// the bundle carries. The recipes are for [`store::create`](super::store::create), which makes candidates of them.
pub fn receive(recipes: Option<&Value>, blobs: &HashSet<String>, project_id: &str) -> (Vec<NewRecipe>, Vec<Rejected>) {
    let (mut taken, mut rejected) = (Vec::new(), Vec::new());
    let entries = match recipes {
        None => return (taken, rejected),
        Some(Value::Array(entries)) => entries,
        Some(_) => return (taken, vec![Rejected { index: None, reason: "recipes is not a list".into() }]),
    };
    for (index, entry) in entries.iter().take(MAX_RECIPES).enumerate() {
        match read(entry, blobs) {
            Ok(recipe) => taken.push(NewRecipe { project_id: project_id.into(), ..recipe }),
            Err(error) => rejected.push(Rejected { index: Some(index), reason: error.to_string() }),
        }
    }
    if entries.len() > MAX_RECIPES {
        rejected.push(Rejected { index: Some(MAX_RECIPES), reason: format!("more than {MAX_RECIPES} recipes; the rest were ignored") });
    }
    (taken, rejected)
}

fn is_slot_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_alphabetic() || first == b'_') && name.len() <= 41 && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn read(entry: &Value, blobs: &HashSet<String>) -> Result<NewRecipe> {
    if !entry.is_object() {
        bail!("not an object");
    }
    let text = |value: &Value, name: &str, max: usize| value.get(name).and_then(Value::as_str).filter(|text| js::len(text) <= max).map(str::to_owned);
    let list = |name: &str| entry.get(name).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let title = text(entry, "title", TEXT_MAX).unwrap_or_default();
    let fingerprint = text(entry, "intentFingerprint", TEXT_MAX).filter(|key| !js::trim(key).is_empty());
    let (Some(intent_text), Some(intent_fingerprint)) = (text(entry, "intentText", INTENT_MAX), fingerprint) else { bail!("missing intent") };

    let mut slots = Vec::new();
    for slot in list("slots") {
        let name = text(slot, "name", TEXT_MAX).filter(|name| is_slot_name(name));
        let (Some(name), Some(kind)) = (name, slot.get("kind").and_then(Value::as_str).and_then(SlotKind::parse)) else { bail!("invalid slot") };
        slots.push(Slot { name, kind, ..Slot::default() });
    }
    let mut preconditions = Vec::new();
    for check in list("preconditions") {
        let kind = text(check, "kind", 60).filter(|kind| !kind.is_empty());
        let (Some(kind), Some(value)) = (kind, text(check, "value", TEXT_MAX)) else { bail!("invalid precondition") };
        preconditions.push(Precondition::new(&kind, &value));
    }

    let entries = list("steps");
    if entries.is_empty() || entries.len() > MAX_STEPS {
        bail!("bad step count");
    }
    let mut steps = Vec::new();
    for step in entries {
        if !step.is_object() {
            bail!("invalid step");
        }
        let kind = match step.get("kind").and_then(Value::as_str).and_then(StepKind::parse) {
            Some(kind) if kind != StepKind::Command => kind,
            // A command would run on this machine.
            _ => bail!("step kind \"{}\" is not importable", step.get("kind").and_then(Value::as_str).unwrap_or("undefined")),
        };
        let path =
            text(step, "path", PATH_MAX).filter(|path| super::paths::is_safe(path) && !path.contains(['\\', ':']) && !path.split('/').any(str::is_empty));
        let Some(path) = path else { bail!("unsafe step path") };
        let mut new = Step { kind, path: Some(path), ..Step::default() };
        let hash = |name: &str| step.get(name).and_then(Value::as_str).filter(|hash| is_sha256(hash));
        if kind == StepKind::WriteFile {
            let Some(blob) = hash("blobHash") else { bail!("invalid blob hash") };
            if !blobs.contains(blob) {
                bail!("step blob is not in the bundle");
            }
            new.blob_hash = Some(blob.into());
        }
        // The version before is only of use when the bundle has it.
        new.base_blob_hash = hash("baseBlobHash").filter(|hash| blobs.contains(*hash)).map(str::to_owned);
        steps.push(new);
    }

    let recipe = NewRecipe { scope: Scope::Project, title, intent_text, intent_fingerprint, slots, preconditions, steps, ..NewRecipe::default() };
    let texts = [recipe.title.as_str(), &recipe.intent_text, &recipe.intent_fingerprint].into_iter();
    let texts = texts.chain(recipe.preconditions.iter().map(|check| check.value.as_str())).chain(recipe.steps.iter().map(Step::subject));
    if texts.into_iter().any(contains_secret) {
        bail!("contains a secret");
    }
    Ok(recipe)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::store::{self, Query, Reach};
    use crate::recipes::tests::{recipe, write};
    use crate::recipes::{Oracle, OracleKind, Stats};
    use crate::testing::TestBrain;
    use serde_json::json;

    fn hash(letter: &str) -> String {
        letter.repeat(64)
    }

    fn receive_one(entry: Value) -> Result<NewRecipe, String> {
        let (taken, rejected) = receive(Some(&json!([entry])), &HashSet::from([hash("a"), hash("b")]), "local");
        taken.into_iter().next().ok_or_else(|| rejected[0].reason.clone())
    }

    fn header(change: impl FnOnce(&mut Value)) -> Value {
        let mut entry = json!({
            "title": "Add Header", "intentText": "create Header component", "intentFingerprint": "component create header",
            "slots": [{ "name": "componentName", "kind": "identifier" }], "preconditions": [{ "kind": "file_exists", "value": "package.json" }],
            "steps": [{ "kind": "write_file", "path": "src/Header.tsx", "blobHash": hash("a"), "baseBlobHash": hash("b") }]
        });
        change(&mut entry);
        entry
    }

    fn with_step(step: Value) -> Value {
        header(|entry| entry["steps"] = json!([step]))
    }

    #[test]
    fn a_good_entry_becomes_a_recipe_of_this_project() {
        let new = receive_one(header(|_| {})).unwrap();
        assert_eq!((new.project_id.as_str(), new.scope, &new.oracle, new.slots[0].kind), ("local", Scope::Project, &None, SlotKind::Identifier));
        assert_eq!(new.steps, [Step { checkpoint_id: None, base_blob_hash: Some(hash("b")), ..write("src/Header.tsx", &hash("a")) }]);
        // What is smuggled in is not read.
        let smuggled = header(|entry| {
            entry["status"] = "verified".into();
            entry["oracle"] = json!({ "kind": "build", "passedAt": "2026-01-01" });
            entry["steps"][0]["baseBlobHash"] = hash("c").into();
        });
        assert_eq!(receive_one(smuggled).unwrap(), NewRecipe { steps: vec![Step { checkpoint_id: None, ..write("src/Header.tsx", &hash("a")) }], ..new });
    }

    #[test]
    fn a_bad_entry_is_rejected() {
        let write = |path: &str, blob: &str| with_step(json!({ "kind": "write_file", "path": path, "blobHash": blob }));
        let a = hash("a");
        for (entry, reason) in [
            (with_step(json!({ "kind": "command", "path": "x", "blobHash": a })), "step kind \"command\" is not importable"),
            (write("../../etc/passwd", &a), "unsafe step path"),
            (write("/etc/passwd", &a), "unsafe step path"),
            (write("C:\\x", &a), "unsafe step path"),
            (write("a//b", &a), "unsafe step path"),
            (write(".git/hooks/pre-commit", &a), "unsafe step path"),
            (write(&"a".repeat(401), &a), "unsafe step path"),
            (write("a.ts", &hash("c")), "step blob is not in the bundle"),
            (write("a.ts", "zzz"), "invalid blob hash"),
            (header(|entry| entry["slots"] = json!([{ "name": "x; rm -rf /", "kind": "identifier" }])), "invalid slot"),
            (header(|entry| entry["slots"] = json!([{ "name": "x", "kind": "shell" }])), "invalid slot"),
            (header(|entry| entry["preconditions"] = json!([{ "kind": "", "value": "x" }])), "invalid precondition"),
            (header(|entry| entry["intentText"] = "use key sk-abcdefghijklmnopqrstuvwxyz0123456789".into()), "contains a secret"),
            (header(|entry| entry["intentFingerprint"] = " ".into()), "missing intent"),
            (header(|entry| entry["steps"] = json!([])), "bad step count"),
            (json!("x"), "not an object"),
        ] {
            assert_eq!(receive_one(entry).unwrap_err(), reason);
        }
    }

    #[test]
    fn lists_that_are_none_or_too_long() {
        let blobs = HashSet::from([hash("a"), hash("b")]);
        assert_eq!(receive(None, &blobs, "p"), (vec![], vec![]));
        assert_eq!(receive(Some(&json!("x")), &blobs, "p").1, [Rejected { index: None, reason: "recipes is not a list".into() }]);
        let (taken, rejected) = receive(Some(&vec![header(|_| {}); 205].into()), &blobs, "p");
        assert_eq!((taken.len(), rejected), (200, vec![Rejected { index: Some(200), reason: "more than 200 recipes; the rest were ignored".into() }]));
    }

    #[test]
    fn a_shared_recipe_arrives_as_a_candidate() {
        let brain = TestBrain::new();
        let db = brain.db();
        let of = |steps| Recipe {
            title: "Add Header".into(),
            stats: Stats { replays: 3, ok: 3, ..Stats::default() },
            oracle: Some(Oracle { kind: OracleKind::Build, passed_at: String::new(), command: None }),
            steps,
            ..recipe("create Header")
        };
        let steps = || vec![write("src/H.tsx", &hash("a"))];
        assert_eq!(share(&Recipe { status: Status::Candidate, ..of(steps()) }), None);
        assert_eq!(share(&of([steps(), vec![Step::command("npm i")]].concat())), None);
        let shared = share(&of(steps())).unwrap();
        assert_eq!(shared.blob_hashes().collect::<Vec<_>>(), [hash("a")]);
        assert_eq!(
            js::stringify(&shared).unwrap(),
            format!(
                "{{\"title\":\"Add Header\",\"intentText\":\"create Header\",\"intentFingerprint\":\"create header\",\"slots\":[],\"preconditions\":[],\
                 \"steps\":[{{\"kind\":\"write_file\",\"path\":\"src/H.tsx\",\"blobHash\":\"{}\"}}]}}",
                hash("a")
            )
        );
        let new = receive_one(serde_json::to_value(shared).unwrap()).unwrap();
        let (made, is_new) = store::create(&db, &new).unwrap();
        assert_eq!((is_new, made.status, made.oracle, made.stats, made.project_id.as_str()), (true, Status::Candidate, None, Stats::default(), "local"));
        assert!(!store::create(&db, &new).unwrap().1);
        let verified = Query { reach: Reach::Project("local"), statuses: Some(&[Status::Verified]), ..Query::default() };
        assert_eq!(store::list_all(&db, &verified).unwrap(), []);
    }
}
