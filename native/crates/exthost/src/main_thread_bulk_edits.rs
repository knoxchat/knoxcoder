//! MainThreadBulkEdits (workbench/api/browser/mainThreadBulkEdits.ts): `workspace.applyEdit` over the bulk edit
//! service (contrib/bulkEdit/browser/bulkEditService.ts and bulkFileEdits.ts).

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use files::operations::{self, FileEdit, FileEditOptions};
use serde_json::{Value, json};

use crate::main_thread_files::{Providers, resource};
use crate::rpc::{Arg, Message, Reply};
use crate::session::Session;

/// `IBulkEditOptions.undoStopBefore` and `undoStopAfter` (`workspaceEditUndoStops`), `true` when the host omits them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UndoStops {
    pub before: bool,
    pub after: bool,
}

impl UndoStops {
    pub const BOTH: UndoStops = UndoStops { before: true, after: true };
}

/// `$tryApplyWorkspaceEdit` and `$tryApplyWorkspaceEditSequence`: `false` with a warning when an edit fails.
pub fn serve(session: &mut Session, req: u32, method: &str, args: &[Arg]) -> Message {
    let dto = match args.first() {
        Some(Arg::Json(value)) => value.clone(),
        // Cell edits carry their outputs' bytes as buffers.
        Some(Arg::JsonWithBuffers { json, buffers }) => {
            let mut value = json.clone();
            crate::session::restore_buffer_refs(&mut value, buffers);
            value
        }
        _ => Value::Null,
    };
    if method == "$tryApplyWorkspaceEditSequence" {
        let applied = match apply_sequence(&mut Providers { session }, &dto) {
            Ok(applied) => applied,
            Err(error) => {
                eprintln!("IGNORING workspace edit sequence: {error}");
                false
            }
        };
        session.flush_main_thread();
        return Message::ReplyOk { req, value: Reply::Json(json!(applied)) };
    }
    let json_arg = |index: usize| match args.get(index) {
        Some(Arg::Json(value)) => value.clone(),
        _ => Value::Null,
    };
    let undo_redo_group_id = json_arg(1).as_u64();
    let stops = UndoStops { before: json_arg(3).as_bool().unwrap_or(true), after: json_arg(4).as_bool().unwrap_or(true) };
    let needs_confirmation = dto["edits"].as_array().is_some_and(|edits| edits.iter().any(|edit| edit["metadata"]["needsConfirmation"] == true));
    let dto = match needs_confirmation {
        true => preview(session, &dto),
        false => dto,
    };
    let edits = dto["edits"].as_array().map_or(0, Vec::len);
    let applied = match apply(&mut Providers { session }, &dto, undo_redo_group_id, stops) {
        Ok(()) => edits > 0,
        Err(error) => {
            eprintln!("IGNORING workspace edit: {error}");
            false
        }
    };
    // The model changes the workbench queued reach the host before the reply, as the model events fire before the edit resolves.
    session.flush_main_thread();
    Message::ReplyOk { req, value: Reply::Json(json!(applied)) }
}

/// bulkEditService.ts `_previewHandler`: the workbench's Refactor Preview answers the checked edits, none on Discard.
/// Extension tests show no preview.
pub(crate) fn preview(session: &mut Session, dto: &Value) -> Value {
    if session.runs_extension_tests() {
        return dto.clone();
    }
    match session.ask_workbench("workbench", "previewWorkspaceEdit", vec![dto.clone()]) {
        Some(Ok(checked)) => checked,
        _ => json!({ "edits": [] }),
    }
}

/// `BulkEdit.perform`: consecutive edits of one kind run together, in the order the workspace edit lists them, all in
/// the running group of `undo_redo_group_id` or a new one. The file edits' undo goes on the workbench undo stack.
/// `stops` apply only when the whole edit is one run of text edits.
pub(crate) fn apply(fs: &mut Providers, dto: &Value, undo_redo_group_id: Option<u64>, stops: UndoStops) -> files::Result<()> {
    let undo_group = undo_redo_group_id.unwrap_or_else(operations::new_undo_group);
    let edits = dto["edits"].as_array().map(Vec::as_slice).unwrap_or_default();
    let groups: Vec<&[Value]> = edits.chunk_by(|a, b| kind(a) == kind(b)).collect();
    let stops = if groups.len() == 1 { stops } else { UndoStops::BOTH };
    for group in groups {
        match kind(&group[0]) {
            EditKind::File => {
                let undo = operations::apply(fs, group.iter().map(file_edit).collect::<files::Result<_>>()?, Some(undo_group))?;
                let undo = serde_json::to_value(&undo).expect("a file undo serializes");
                _ = fs.session.ask_workbench("workbench", "pushFileUndo", vec![undo]);
            }
            EditKind::Text => text_edits(fs, group, undo_group, stops)?,
            EditKind::Cell => cell_edits(fs, group, undo_group)?,
        }
    }
    Ok(())
}

#[derive(PartialEq)]
pub enum EditKind {
    File,
    Text,
    Cell,
}

pub fn kind(edit: &Value) -> EditKind {
    if edit.get("oldResource").is_some() || edit.get("newResource").is_some() {
        EditKind::File
    } else if edit.get("textEdit").is_some() {
        EditKind::Text
    } else {
        EditKind::Cell
    }
}

/// bulkEditService.ts `applySequence`: the steps must be text edits of one document; the workbench applies them in one
/// go. `false` for no steps or when none changed the model.
fn apply_sequence(fs: &mut Providers, steps: &Value) -> files::Result<bool> {
    let steps = steps.as_array().map(Vec::as_slice).unwrap_or_default();
    let edits: Vec<&Value> = steps.iter().flat_map(|step| step["edit"]["edits"].as_array().into_iter().flatten()).collect();
    let Some(first) = edits.first() else { return Ok(false) };
    for edit in &edits {
        if kind(edit) != EditKind::Text {
            return Err(files::plain_error("applySequence only supports single-document text edits"));
        }
        if resource(&edit["resource"]) != resource(&first["resource"]) {
            return Err(files::plain_error("applySequence only supports edits targeting a single document"));
        }
    }
    let provider_files = provider_files(fs, [*first]);
    match fs.session.ask_workbench("workbench", "applyTextEditSequence", vec![json!(steps), json!(provider_files)]) {
        Some(Ok(applied)) => Ok(applied == json!(true)),
        Some(Err(error)) => Err(files::plain_error(error["message"].as_str().unwrap_or_default())),
        None => Err(files::plain_error("Canceled")),
    }
}

/// `BulkTextEdits.apply` runs in the workbench, which has the text models; the session reads what an extension's file
/// system provider has, since the GPUI thread cannot call the extension host.
fn text_edits(fs: &mut Providers, group: &[Value], undo_group: u64, stops: UndoStops) -> files::Result<()> {
    let provider_files = provider_files(fs, group);
    let args = vec![json!(group), json!(provider_files), json!(undo_group), json!(stops.before), json!(stops.after)];
    match fs.session.ask_workbench("workbench", "applyTextEdits", args) {
        Some(Ok(_)) => Ok(()),
        Some(Err(error)) => Err(files::plain_error(error["message"].as_str().unwrap_or_default())),
        None => Err(files::plain_error("Canceled")),
    }
}

/// The bytes of each edited resource that is not on disk, read from its file system provider.
fn provider_files<'a>(fs: &mut Providers, edits: impl IntoIterator<Item = &'a Value>) -> Vec<Value> {
    let mut provider_files: Vec<Value> = Vec::new();
    for edit in edits {
        let uri = &edit["resource"];
        if uri["scheme"] == "file" || provider_files.iter().any(|file| file["uri"] == *uri) {
            continue;
        }
        if let Ok(bytes) = files::read_file(fs, &resource(uri)) {
            provider_files.push(json!({ "uri": uri, "bytes": bytes }));
        }
    }
    provider_files
}

/// bulkCellEdits.ts `BulkCellEdits.apply` runs in the workbench, which has the notebook models.
fn cell_edits(fs: &mut Providers, group: &[Value], undo_group: u64) -> files::Result<()> {
    match fs.session.ask_workbench("workbench", "applyCellEdits", vec![json!(group), json!(undo_group)]) {
        Some(Ok(_)) => Ok(()),
        Some(Err(error)) => Err(files::plain_error(error["message"].as_str().unwrap_or_default())),
        None => Err(files::plain_error("Canceled")),
    }
}

/// `reviveWorkspaceEditDto` and `BulkFileEdits.apply` of one `IWorkspaceFileEditDto`.
pub fn file_edit(edit: &Value) -> files::Result<FileEdit> {
    let raw = &edit["options"];
    let flag = |key: &str| raw[key].as_bool();
    let options = FileEditOptions {
        overwrite: flag("overwrite"),
        ignore_if_not_exists: flag("ignoreIfNotExists"),
        ignore_if_exists: flag("ignoreIfExists"),
        recursive: flag("recursive"),
        copy: flag("copy"),
        folder: flag("folder"),
        skip_trash_bin: flag("skipTrashBin"),
        max_size: raw["maxSize"].as_f64(),
    };
    let old = edit.get("oldResource").map(resource);
    let new = edit.get("newResource").map(resource);
    Ok(match (old, new) {
        (Some(old), Some(new)) if options.copy == Some(true) => FileEdit::Copy { old, new, options },
        (Some(old), Some(new)) => FileEdit::Rename { old, new, options },
        (Some(old), None) => FileEdit::Delete { old, options, undoes_create: false },
        (None, Some(new)) => FileEdit::Create { new, options, contents: contents(&raw["contents"])? },
        (None, None) => unreachable!("apply passes only file edits"),
    })
}

/// `options.contents`: base64 bytes; a data transfer file has no resolver outside drop and paste.
fn contents(contents: &Value) -> files::Result<Option<Vec<u8>>> {
    if contents.is_null() {
        return Ok(None);
    }
    if contents["type"] != "base64" {
        return Err(files::plain_error("Could not revive data transfer file"));
    }
    let value = contents["value"].as_str().unwrap_or_default();
    STANDARD.decode(value).map(Some).map_err(|error| files::plain_error(error.to_string()))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};

    use crate::rpc::{Arg, Message, Reply};
    use crate::session::{ForwardedRequest, Session};

    type Asked = Arc<Mutex<Vec<(String, Vec<Value>)>>>;

    /// A session whose workbench answers every request with `answer`, and the (method, args) it was asked.
    fn session(answer: Value) -> (Session, crate::SilentPeer, Asked) {
        let (host, peer) = crate::ExtensionHost::silent(crate::Inbox::default());
        let mut session = Session::new(host);
        let asked = Asked::default();
        let (replies, workbench_replies) = std::sync::mpsc::channel();
        let record = asked.clone();
        session.forward(
            |_, _| None,
            move |request: ForwardedRequest| {
                record.lock().unwrap().push((request.method, request.args));
                replies.send((request.req, Ok(answer.clone()))).unwrap();
            },
            workbench_replies,
        );
        (session, peer, asked)
    }

    fn insert(path: &str, text: &str) -> Value {
        json!({ "resource": { "scheme": "file", "path": path }, "textEdit": { "range": { "startLineNumber": 1, "startColumn": 1, "endLineNumber": 1, "endColumn": 1 }, "text": text } })
    }

    fn replied(message: Message) -> Value {
        match message {
            Message::ReplyOk { value: Reply::Json(value), .. } => value,
            _ => panic!("not a JSON reply"),
        }
    }

    /// extHostBulkEdits.test.ts "forwards undoStopBefore and undoStopAfter when proposal is enabled".
    #[test]
    fn apply_workspace_edit_forwards_its_undo_stops() {
        let (mut session, _peer, asked) = session(Value::Null);
        let dto = Arg::Json(json!({ "edits": [insert("/a.txt", "a")] }));
        let reply = super::serve(&mut session, 1, "$tryApplyWorkspaceEdit", &[dto.clone(), Arg::Undefined, Arg::Json(json!(false)), Arg::Json(json!(false)), Arg::Json(json!(false))]);
        assert_eq!(replied(reply), json!(true));
        super::serve(&mut session, 2, "$tryApplyWorkspaceEdit", &[dto, Arg::Undefined, Arg::Json(json!(false))]);
        let stops: Vec<_> = asked.lock().unwrap().iter().map(|(method, args)| (method.clone(), args[3].clone(), args[4].clone())).collect();
        assert_eq!(stops, [("applyTextEdits".to_owned(), json!(false), json!(false)), ("applyTextEdits".to_owned(), json!(true), json!(true))]);
    }

    /// bulkEditService.ts `applySequence`: text edits of one document go to the workbench in one request; edits of
    /// two documents or a file edit are rejected before it.
    #[test]
    fn apply_workspace_edit_sequence_takes_text_edits_of_one_document() {
        let (mut session, _peer, asked) = session(json!(true));
        let step = |edit: Value, before: bool| json!({ "edit": { "edits": [edit] }, "undoStopBefore": before, "undoStopAfter": false });
        let one_document = json!([step(insert("/a.txt", "a"), false), step(insert("/a.txt", " "), true)]);
        assert_eq!(replied(super::serve(&mut session, 1, "$tryApplyWorkspaceEditSequence", &[Arg::Json(one_document.clone())])), json!(true));
        assert_eq!(*asked.lock().unwrap(), [("applyTextEditSequence".to_owned(), vec![one_document, json!([])])]);

        let two_documents = json!([step(insert("/a.txt", "a"), false), step(insert("/b.txt", "b"), true)]);
        let file_edit = json!([step(json!({ "newResource": { "scheme": "file", "path": "/c.txt" } }), true)]);
        for steps in [two_documents, file_edit, json!([])] {
            assert_eq!(replied(super::serve(&mut session, 2, "$tryApplyWorkspaceEditSequence", &[Arg::Json(steps)])), json!(false));
        }
        assert_eq!(asked.lock().unwrap().len(), 1);
    }
}
