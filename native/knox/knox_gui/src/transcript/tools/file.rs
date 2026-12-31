// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The code that a tool writes, changes or runs.

use gpui::{AnyElement, IntoElement, ParentElement, Styled, div, px};
use knox_types::ToolStatus;
use knox_view::code_diff::{DiffStats, FileDiff, of_call};
use knox_view::language::of_card;
use knox_view::state::ToolCall;
use knox_view::tools::args::{StreamedCode, streamed_code};
use knox_view::tools::names::bare;

use super::super::Drawing;
use super::super::code_block::{Block, path_button};
use crate::widgets::{column, row};

/// What it read is in the results below; its arguments are of little interest.
fn starts_closed(name: &str) -> bool {
    matches!(bare(name).as_str(), "read_file" | "readfile" | "read_currently_open_file" | "readcurrentlyopenfile")
}

pub fn is_running(call: &ToolCall) -> bool {
    matches!(call.status, ToolStatus::Generating | ToolStatus::Calling)
}

/// What the arguments have, and the files that change.
struct Code {
    streamed: StreamedCode,
    files: Vec<FileDiff>,
}

impl Drawing<'_, '_> {
    /// `None`: the arguments have no code and no file.
    pub(super) fn code_of_tool(&mut self, call: &ToolCall, slot: usize) -> Option<AnyElement> {
        let code = self.made.get(slot, "code", || Code { streamed: streamed_code(call), files: of_call(call) });
        let Code { streamed, files } = &*code;
        if (streamed.code.is_empty() && streamed.filepath.is_empty()) && !(streamed.started && is_running(call)) {
            return None;
        }
        if files.is_empty() {
            let is_patch = matches!(streamed.key, Some("patch" | "diff"));
            let path = if streamed.filepath.is_empty() && is_patch { "patch" } else { &streamed.filepath };
            let block = Block {
                id: format!("tool:{}:code", call.id),
                language: of_card(&streamed.filepath, streamed.key),
                path: Some(path).filter(|path| !path.is_empty()),
                code: &streamed.code,
                is_generating: is_running(call),
                starts_closed: starts_closed(&call.name),
                ..Block::default()
            };
            return Some(self.block(&block));
        }
        let blocks: Vec<_> = files.iter().enumerate().map(|(index, file)| self.file_diff(call, file, (files.len() > 1).then_some(index))).collect();
        Some(column(0.).children(blocks).into_any_element())
    }

    fn block(&mut self, block: &Block) -> AnyElement {
        self.chat.blocks(self.ui).draw(block, &mut self.keys, self.cx)
    }

    /// `index` tells the files of one call apart.
    fn file_diff(&mut self, call: &ToolCall, file: &FileDiff, index: Option<usize>) -> AnyElement {
        let lines = file.line.map(|line| {
            let count = file.code.split('\n').filter(|line| !line.starts_with('-')).count().max(1);
            format!("({line}-{})", line + count - 1)
        });
        self.block(&Block {
            id: index.map_or_else(|| format!("tool:{}:code", call.id), |index| format!("tool:{}:code:{index}", call.id)),
            language: if file.is_diff { "diff" } else { of_card(&file.filepath, None) },
            path: Some(file.filepath.as_str()).filter(|path| !path.is_empty()),
            range: lines.as_deref().filter(|_| file.is_diff),
            code: &file.code,
            is_generating: is_running(call),
            starts_closed: starts_closed(&call.name),
            stats: Some(file.stats),
        })
    }

    pub(super) fn new_file(&mut self, call: &ToolCall, slot: usize) -> Option<AnyElement> {
        let ui = self.ui;
        let code = self.made.get(slot, "code", || Code { streamed: streamed_code(call), files: of_call(call) });
        let file = code.files.first().cloned().unwrap_or_default();
        if code.streamed.filepath.is_empty() && file.code.is_empty() && !code.streamed.started {
            return None;
        }
        let path = code.streamed.filepath.as_str();
        let title = (!path.is_empty()).then(|| {
            let created = div().flex_none().text_size(px(13.)).text_color(ui.accent()).child(ui.text("createdFile"));
            row(8.).px(px(4.)).pb(px(2.)).child(created).child(path_button(ui, "created", path, None, false, self.cx))
        });
        let block = self.block(&Block {
            id: format!("tool:{}:code", call.id),
            language: of_card(path, None),
            path: Some(path).filter(|path| !path.is_empty()),
            code: &file.code,
            is_generating: is_running(call),
            stats: Some(DiffStats { deletions: 0, ..file.stats }),
            ..Block::default()
        });
        Some(column(4.).children(title).child(block).into_any_element())
    }
}
