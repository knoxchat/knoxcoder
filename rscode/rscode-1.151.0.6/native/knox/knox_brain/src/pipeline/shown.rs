// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the answer that a conversation waits for was shown (FIX-07). It is settled against exactly this, once.

use crate::cite::Cite;
use crate::credit;
use crate::retrieval::item::{InjectedMemoryItem, ItemKind};
use crate::types::{MemoryKind, MemoryRef};
use indexmap::IndexMap;
use knox_util::{clock, js};
use serde_json::{Value, json};

const SESSIONS_MAX: usize = 64;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown {
    pub at: i64,
    pub turn_id: String,
    pub session_id: Option<String>,
    pub items: Vec<InjectedMemoryItem>,
}

/// One entry for each conversation; `None` is a prompt without one.
#[derive(Clone, Debug, Default)]
pub struct Prompts {
    waiting: IndexMap<Option<String>, Shown>,
    /// Recipes that a prompt will be given as a hint, or was given beside its memory block (MEM-17).
    recipes: IndexMap<Option<String>, Vec<InjectedMemoryItem>>,
    /// The last one, for the Memory page.
    last: Option<Shown>,
}

fn key(session_id: Option<&str>) -> Option<String> {
    session_id.map(js::trim).filter(|id| !id.is_empty()).map(str::to_owned)
}

impl Prompts {
    /// Notes what a prompt was given (`rememberInject`).
    pub fn note(&mut self, session_id: Option<&str>, turn_id: &str, items: &[InjectedMemoryItem]) {
        let key = key(session_id);
        let mut items = items.to_vec();
        items.extend(self.recipes.shift_remove(&key).unwrap_or_default());
        let turn_id = if js::trim(turn_id).is_empty() { credit::turn_id(session_id) } else { js::trim(turn_id).into() };
        let shown = Shown { at: clock::now_ms(), turn_id, session_id: key.clone(), items };
        self.last = Some(shown.clone());
        self.waiting.shift_remove(&key);
        self.waiting.insert(key, shown);
        while self.waiting.len() > SESSIONS_MAX {
            self.waiting.shift_remove_index(0);
        }
    }

    /// A recipe that is a hint in the prompt (`noteRecipeInject`).
    pub fn note_recipe(&mut self, session_id: Option<&str>, item: InjectedMemoryItem) {
        let key = key(session_id);
        let is_last = self.last.as_ref().is_some_and(|last| last.session_id == key);
        if let Some(last) = self.last.as_mut().filter(|_| is_last) {
            last.items.push(item.clone());
        }
        match self.waiting.get_mut(&key) {
            Some(shown) => shown.items.push(item),
            None => self.recipes.entry(key).or_default().push(item),
        }
    }

    /// What a memory tool returned to the model during the turn (FIX-09, `noteToolInject`).
    pub fn note_tool(&mut self, session_id: &str, found: impl IntoIterator<Item = (MemoryRef, String)>) {
        let Some(id) = key(Some(session_id)) else { return };
        let mut found = found.into_iter().filter(|(memory, _)| memory.id > 0).peekable();
        if found.peek().is_none() {
            return;
        }
        let new = || Shown { at: clock::now_ms(), turn_id: credit::turn_id(Some(&id)), session_id: Some(id.clone()), items: Vec::new() };
        let shown = self.waiting.entry(Some(id.clone())).or_insert_with(new);
        for (memory, title) in found {
            let kind = match memory.kind {
                MemoryKind::Semantic => ItemKind::Semantic,
                MemoryKind::Episodic => ItemKind::Episodic,
            };
            if !shown.items.iter().any(|item| item.kind == kind && item.id == Some(memory.id)) {
                shown.items.push(InjectedMemoryItem {
                    id: Some(memory.id),
                    cite: Some(format!("[mem:{}:{}]", memory.kind, memory.id)),
                    mem_id: Some(memory.id.to_string()),
                    ..InjectedMemoryItem::new(kind, title, "memory-tool")
                });
            }
        }
    }

    /// The model never saw it: the build came too late, or the turn was cancelled before the call (FIX-06).
    pub fn discard(&mut self, session_id: Option<&str>) {
        let key = key(session_id);
        self.recipes.shift_remove(&key);
        if let Some(shown) = self.waiting.shift_remove(&key)
            && self.last.as_ref().is_some_and(|last| last.turn_id == shown.turn_id)
        {
            self.last = None;
        }
    }

    pub fn of(&self, session_id: Option<&str>) -> Option<&Shown> {
        self.waiting.get(&key(session_id))
    }

    /// Whether the answer that is being written was shown a memory.
    pub fn has(&self, session_id: Option<&str>, cite: &Cite) -> bool {
        self.of(session_id).is_some_and(|shown| shown.items.iter().any(|item| credit::cite_of(item).as_ref() == Some(cite)))
    }

    /// What an answer is settled against. A later turn without a prompt of its own must not find it again.
    pub fn take(&mut self, session_id: Option<&str>) -> (Option<String>, Vec<InjectedMemoryItem>) {
        let key = key(session_id);
        let recipes = self.recipes.shift_remove(&key).unwrap_or_default();
        match self.waiting.shift_remove(&key) {
            Some(shown) => (Some(shown.turn_id), shown.items.into_iter().chain(recipes).collect()),
            None => (None, recipes),
        }
    }

    /// The memories that what is learned from the turn was derived from (NEW-02).
    pub fn sources(&self, session_id: Option<&str>) -> Vec<MemoryRef> {
        self.of(session_id).into_iter().flat_map(|shown| &shown.items).filter_map(chosen).collect()
    }

    pub fn close(&mut self, session_id: &str) {
        let key = key(Some(session_id));
        self.waiting.shift_remove(&key);
        self.recipes.shift_remove(&key);
    }

    pub fn last(&self) -> Option<&Shown> {
        self.last.as_ref()
    }
}

impl Shown {
    /// For the Memory page (`lastInjectPayload`): the memories without the goal and the scratchpad.
    pub fn to_json(&self) -> Value {
        let is_memory = |item: &&InjectedMemoryItem| matches!(item.kind, ItemKind::Semantic | ItemKind::Episodic | ItemKind::Recipe);
        let items: Vec<Value> = self
            .items
            .iter()
            .filter(is_memory)
            .map(|item| {
                json!(InjectedMemoryItem {
                    category: None,
                    propensity: None,
                    features: None,
                    pinned: false,
                    standing: false,
                    topic_id: None,
                    task_id: None,
                    ..item.clone()
                })
            })
            .collect();
        let mut payload = json!({ "at": self.at, "turn_id": self.turn_id, "items": items });
        if let Some(session) = &self.session_id {
            payload["session_id"] = json!(session);
        }
        payload
    }
}

/// The memory of an item that was chosen for this prompt. Pinned and standing ones are in every prompt, so nothing comes from them in
/// particular.
pub fn chosen(item: &InjectedMemoryItem) -> Option<MemoryRef> {
    let kind = match item.kind {
        ItemKind::Semantic => MemoryKind::Semantic,
        ItemKind::Episodic => MemoryKind::Episodic,
        _ => return None,
    };
    item.id.filter(|id| *id > 0 && !item.pinned && !item.standing).map(|id| MemoryRef { kind, id })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: ItemKind, id: i64) -> InjectedMemoryItem {
        InjectedMemoryItem { id: Some(id), ..InjectedMemoryItem::new(kind, format!("m{id}"), "fusion") }
    }

    fn ids(items: &[InjectedMemoryItem]) -> Vec<String> {
        items.iter().map(|item| format!("{}:{}", item.kind, item.id.map_or_else(|| item.mem_id.clone().unwrap_or_default(), |id| id.to_string()))).collect()
    }

    /// FIX-07: two chats, and a tool that finds more in one of them.
    #[test]
    fn each_conversation_has_its_own_and_gives_it_once() {
        let mut prompts = Prompts::default();
        prompts.note(Some("a"), "turn-a", &[item(ItemKind::Semantic, 1)]);
        prompts.note(Some("b"), "", &[item(ItemKind::Semantic, 2)]);
        prompts.note_tool("a", [(MemoryRef::semantic(1), "again".into()), (MemoryRef::episodic(5), String::new()), (MemoryRef::semantic(0), String::new())]);
        prompts.note_tool("c", [(MemoryRef::semantic(9), "found".into())]);
        prompts.note_tool("d", []);
        assert!(prompts.of(Some("d")).is_none());
        let (turn, items) = prompts.take(Some(" a "));
        assert_eq!((turn.as_deref(), ids(&items)), (Some("turn-a"), vec!["semantic:1".to_owned(), "episodic:5".to_owned()]));
        assert_eq!(items[1].cite.as_deref(), Some("[mem:episodic:5]"));
        assert_eq!(prompts.take(Some("a")), (None, vec![]));
        let (turn, items) = prompts.take(Some("b"));
        assert!(turn.unwrap().starts_with("b:") && ids(&items) == ["semantic:2"]);
        assert_eq!(ids(&prompts.take(Some("c")).1), ["semantic:9"]);
        assert!(prompts.take(None).1.is_empty());
    }

    #[test]
    fn a_recipe_belongs_to_one_turn_of_one_conversation() {
        let mut prompts = Prompts::default();
        let recipe = |id| credit::recipe_item(id, "", "recipe-hint");
        prompts.note_recipe(Some("a"), recipe("r1"));
        prompts.note(Some("b"), "", &[]);
        prompts.note(Some("a"), "", &[item(ItemKind::Semantic, 1)]);
        prompts.note_recipe(Some("a"), recipe("r2"));
        assert_eq!(ids(&prompts.last().unwrap().items), ["semantic:1", "recipe:r1", "recipe:r2"]);
        assert_eq!(ids(&prompts.take(Some("b")).1), [""; 0]);
        assert_eq!(ids(&prompts.take(Some("a")).1), ["semantic:1", "recipe:r1", "recipe:r2"]);
        prompts.note(Some("a"), "", &[]);
        assert!(prompts.take(Some("a")).1.is_empty(), "not charged again in the next turn");
        // Without a prompt of memory a hint counts too.
        prompts.note_recipe(Some("a"), recipe("r3"));
        assert_eq!(prompts.take(Some("a")), (None, vec![recipe("r3")]));
    }

    /// FIX-06.
    #[test]
    fn what_came_too_late_was_not_shown() {
        let mut prompts = Prompts::default();
        prompts.note(Some("b"), "", &[]);
        prompts.note(Some("a"), "", &[item(ItemKind::Semantic, 1)]);
        prompts.discard(Some("b"));
        assert_eq!(prompts.last().unwrap().session_id.as_deref(), Some("a"));
        prompts.discard(Some("a"));
        assert!(prompts.last().is_none() && prompts.take(Some("a")).1.is_empty());
    }

    #[test]
    fn nothing_is_derived_from_what_every_prompt_has() {
        let mut prompts = Prompts::default();
        let pinned = InjectedMemoryItem { pinned: true, ..item(ItemKind::Semantic, 1) };
        let standing = InjectedMemoryItem { standing: true, ..item(ItemKind::Semantic, 2) };
        prompts.note(Some("a"), "", &[pinned, standing, item(ItemKind::Semantic, 3), item(ItemKind::Episodic, 4), item(ItemKind::Entity, 5)]);
        assert_eq!(prompts.sources(Some("a")), [MemoryRef::semantic(3), MemoryRef::episodic(4)]);
        assert!(prompts.sources(Some("b")).is_empty());
        let payload = prompts.last().unwrap().to_json();
        assert_eq!(payload["items"].as_array().unwrap().len(), 4);
        assert!(payload["items"][0].get("pinned").is_none());
    }

    #[test]
    fn the_oldest_conversation_goes_first() {
        let mut prompts = Prompts::default();
        for session in 0..=SESSIONS_MAX {
            prompts.note(Some(&format!("s{session}")), "", &[]);
        }
        assert!(prompts.of(Some("s0")).is_none() && prompts.of(Some("s1")).is_some());
    }
}
