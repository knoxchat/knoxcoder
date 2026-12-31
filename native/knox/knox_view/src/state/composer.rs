// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The message that is being written, and Edit mode.

use knox_types::protocol::events::EditStatus;
use serde::{Deserialize, Serialize};

use super::AttachedContext;
use crate::input::{Caret, Doc, SuggestItem};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub name: String,
    /// A `data:` or `https:` url.
    pub url: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerKind {
    /// `@`
    Mention,
    /// `/`
    Slash,
    /// `#`: the row becomes a file to edit, not a chip.
    CodeToEdit,
}

/// The rows of one context provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submenu {
    pub provider: String,
    pub title: String,
}

/// An editor that writes a message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Target {
    #[default]
    Composer,
    /// The one in the transcript that changes an earlier message.
    EditedMessage,
}

/// The open list above the composer.
#[derive(Clone, Debug, PartialEq)]
pub struct Picker {
    pub kind: PickerKind,
    /// Where the chosen row goes.
    pub target: Target,
    pub query: String,
    pub items: Vec<SuggestItem>,
    pub selected: usize,
    pub submenu: Option<Submenu>,
    pub loading: bool,
    /// The provider that asks for a query, while its text box is open.
    pub query_item: Option<SuggestItem>,
}

impl Picker {
    pub fn new(kind: PickerKind, target: Target) -> Self {
        Self { kind, target, query: String::new(), items: Vec::new(), selected: 0, submenu: None, loading: false, query_item: None }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ComposerState {
    pub doc: Doc,
    /// The message that is being edited.
    pub edited_doc: Doc,
    /// In the editor that changed last. `None` = at its end.
    pub caret: Option<Caret>,
    pub focused: bool,
    pub images: Vec<Image>,
    /// Images of the message that is being edited.
    pub historical_images: Vec<String>,
    /// Goes with the next message.
    pub context_items: Vec<AttachedContext>,
    pub picker: Option<Picker>,
    /// Edit mode's "Add file" list.
    pub add_file_open: bool,
    /// What is typed in it, and the files that were found for that.
    pub add_file_query: String,
    pub add_file_hits: Vec<SuggestItem>,
}

impl ComposerState {
    pub fn set_text(&mut self, text: &str) {
        (self.doc, self.caret) = (Doc::from_text(text), None);
    }

    pub fn doc(&self, target: Target) -> &Doc {
        match target {
            Target::Composer => &self.doc,
            Target::EditedMessage => &self.edited_doc,
        }
    }

    pub fn set_doc(&mut self, target: Target, doc: Doc, caret: Option<Caret>) {
        self.caret = caret;
        match target {
            Target::Composer => self.doc = doc,
            Target::EditedMessage => self.edited_doc = doc,
        }
    }

    /// Empties it. It keeps the focus.
    pub fn reset(&mut self) {
        *self = Self { focused: self.focused, ..Self::default() };
    }

    /// After a send.
    pub fn clear_message(&mut self) {
        (self.doc, self.caret) = (Doc::default(), None);
        self.images.clear();
        self.historical_images.clear();
    }
}

/// Counted from 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditPosition {
    pub line: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub character: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditRange {
    pub start: EditPosition,
    pub end: EditPosition,
}

/// A file or a part of one that Edit mode changes.
#[serde_with::skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeToEdit {
    pub filepath: String,
    pub contents: Option<String>,
    pub range: Option<EditRange>,
}

#[derive(Clone, Debug, Default)]
pub struct EditState {
    pub code: Vec<CodeToEdit>,
    pub status: EditStatus,
    pub previous_inputs: Vec<String>,
    pub file_after_edit: Option<String>,
}
