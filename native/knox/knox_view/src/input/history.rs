// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The messages that Up and Down bring back (`knoxGuiInput/history.ts`).

use serde_json::Value;

use super::doc::Doc;

const MAX_ENTRIES: usize = 100;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InputHistory {
    entries: Vec<Doc>,
    /// `entries.len()` while the user writes something new.
    index: usize,
    /// What was in the composer before the first Up.
    pending: Doc,
}

impl InputHistory {
    pub fn new(entries: Vec<Doc>) -> Self {
        let mut history = Self { entries, ..Self::default() };
        history.trim();
        history
    }

    /// Reads what [`Self::to_storage`] wrote, without malformed entries.
    pub fn from_storage(raw: Option<&str>) -> Self {
        let docs: Vec<Value> = raw.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
        let docs = docs.into_iter().filter_map(|doc| serde_json::from_value::<Doc>(doc).ok()).filter(|doc| !doc.is_empty());
        Self::new(docs.collect())
    }

    pub fn to_storage(&self) -> serde_json::Result<String> {
        serde_json::to_string(&self.entries)
    }

    pub fn entries(&self) -> &[Doc] {
        &self.entries
    }

    fn trim(&mut self) {
        self.entries.drain(..self.entries.len().saturating_sub(MAX_ENTRIES));
        self.index = self.entries.len();
        self.pending = Doc::default();
    }

    pub fn previous(&mut self, current: &Doc) -> Option<Doc> {
        if self.index == self.entries.len() {
            self.pending = current.clone();
        }
        self.index = self.index.checked_sub(1)?;
        self.entries.get(self.index).cloned()
    }

    pub fn next(&mut self) -> Option<Doc> {
        if self.index >= self.entries.len() {
            return None;
        }
        self.index += 1;
        Some(self.entries.get(self.index).unwrap_or(&self.pending).clone())
    }

    pub fn add(&mut self, doc: &Doc) {
        if self.entries.last() != Some(doc) {
            self.entries.push(doc.clone());
        }
        self.trim();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn up_and_down_walk_the_messages() {
        let doc = Doc::from_text;
        let mut history = InputHistory::default();
        assert_eq!(history.previous(&doc("draft")), None);
        for text in ["one", "two", "two"] {
            history.add(&doc(text));
        }
        assert_eq!(history.entries().len(), 2);
        assert_eq!(history.next(), None);
        assert_eq!(history.previous(&doc("draft")), Some(doc("two")));
        assert_eq!(history.previous(&doc("two")), Some(doc("one")));
        assert_eq!(history.previous(&doc("one")), None);
        assert_eq!(history.next(), Some(doc("two")));
        assert_eq!(history.next(), Some(doc("draft")));
        assert_eq!(history.next(), None);
    }

    #[test]
    fn storage_drops_what_is_malformed() {
        let raw = r#"[[{"type":"paragraph","content":[{"type":"text","text":"ok"}]}],[],[{"type":"nope"}],"x",[{"type":"paragraph"}]]"#;
        let history = InputHistory::from_storage(Some(raw));
        assert_eq!(history.entries(), [Doc::from_text("ok")]);
        assert_eq!(history.to_storage().unwrap(), r#"[[{"type":"paragraph","content":[{"type":"text","text":"ok"}]}]]"#);
        assert_eq!(InputHistory::from_storage(Some("{")), InputHistory::default());
        let many: Vec<Doc> = (0..120).map(|n| Doc::from_text(&n.to_string())).collect();
        let history = InputHistory::from_storage(Some(&serde_json::to_string(&many).unwrap()));
        assert_eq!((history.entries().len(), &history.entries()[0]), (100, &Doc::from_text("20")));
    }
}
