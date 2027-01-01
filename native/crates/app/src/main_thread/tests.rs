use std::io::{Read, Write};
use std::time::{Duration, Instant};

use exthost::extension_management::{UserExtensions, WindowExtensions};
use exthost::frame::{Frame, FrameReader, FrameType, encode_frame};
use exthost::proposed_api::ProposedApi;
use exthost::rpc::{self, Arg, Message, Reply};
use exthost::session::Session;
use exthost::{ExtensionHost, Inbox, proxy_id};
use serde_json::json;

use super::WorkbenchMainThread;

/// mainThreadLanguageFeatures.ts `$resolvePasteFileData`: the bytes of the data transfer's file, read on the session
/// thread once the workbench named the file.
#[test]
fn resolve_paste_file_data_answers_the_files_bytes() {
    let file = std::env::temp_dir().join(format!("resolve-paste-file-data-{}", std::process::id()));
    std::fs::write(&file, b"pasted bytes").unwrap();
    let (host, mut peer) = ExtensionHost::silent(Inbox::default());
    let mut session = Session::new(host);
    let (forward, mut forwarded) = futures::channel::mpsc::unbounded();
    session.forward(crate::main_thread_commands::path, move |request| drop(forward.unbounded_send(request.method)), std::sync::mpsc::channel().1);
    let (requests, mut asked) = futures::channel::mpsc::unbounded();
    let extensions = WindowExtensions { builtins: Vec::new(), user: UserExtensions::new(std::env::temp_dir(), "1.148.0"), running: Vec::new(), proposed_api: ProposedApi::unbuilt() };
    WorkbenchMainThread::new(futures::channel::mpsc::unbounded().0, requests, std::sync::mpsc::channel().1, Default::default(), extensions).attach(&mut session);

    let args = vec![Arg::Json(json!(7)), Arg::Json(json!(1)), Arg::Json(json!("file-id"))];
    let request = Message::Request { req: 1, rpc_id: proxy_id("MainThreadLanguageFeatures"), method: "$resolvePasteFileData".into(), args, cancellable: false };
    let mut bytes = Vec::new();
    encode_frame(&Frame { kind: FrameType::Regular, id: 1, ack: 0, data: rpc::encode(&request) }, &mut bytes);
    peer.write_all(&bytes).unwrap();
    std::thread::spawn(move || drop(session.pump(Duration::from_secs(5))));

    let deadline = Instant::now() + Duration::from_secs(5);
    let asked = loop {
        if let Ok(request) = asked.try_recv() {
            break request;
        }
        assert!(Instant::now() < deadline, "the session thread never asked the workbench; forwarded: {:?}", forwarded.try_recv());
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(asked.method, "$resolvePasteFileData");
    asked.reply.send(Ok(json!(file.to_str().unwrap()))).unwrap();

    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut reader = FrameReader::default();
    let mut chunk = vec![0; 64 * 1024];
    let reply = loop {
        if let Some(frame) = reader.next_frame().unwrap() {
            match rpc::decode(&frame.data) {
                Ok(Message::ReplyOk { value, .. }) if frame.kind == FrameType::Regular => break Ok(value),
                Ok(Message::ReplyErr { error, .. }) if frame.kind == FrameType::Regular => break Err(error),
                _ => continue,
            }
        }
        let read = peer.read(&mut chunk).expect("the session answers");
        reader.push(&chunk[..read]);
    };
    std::fs::remove_file(&file).unwrap();
    assert_eq!(reply, Ok(Reply::Buffer(b"pasted bytes".to_vec())));
}

/// mainThreadWorkspace.ts `_onDidChangeWorkspace`: a folder change reaches the session's search folders.
#[test]
fn workspace_folders_sent_by_the_workbench_become_the_sessions_search_folders() {
    let root = std::env::temp_dir();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), root.join("User"), None)));
    let inbox = Inbox::default();
    let waker = inbox.waker();
    let (host, _peer) = ExtensionHost::silent(inbox);
    let mut session = Session::new(host);
    session.workspace = Some(exthost::main_thread_workspace::MainThreadWorkspace::new(Vec::new(), settings, std::path::Path::new("/app"), waker));
    let (sender, messages) = std::sync::mpsc::channel();
    let extensions = WindowExtensions { builtins: Vec::new(), user: UserExtensions::new(root.clone(), "1.148.0"), running: Vec::new(), proposed_api: ProposedApi::unbuilt() };
    let mut main_thread = WorkbenchMainThread::new(futures::channel::mpsc::unbounded().0, futures::channel::mpsc::unbounded().0, messages, Default::default(), extensions);

    crate::host_sync::HostSync::new(sender).send_workspace_data(&config::workspace::Workspace::folder(root.clone()));
    exthost::main_thread::MainThread::flush(&mut main_thread, &mut session);
    assert_eq!(session.workspace.as_ref().unwrap().file_folders(), [root]);
}

/// mainThreadCommands.ts registers the handler before commandService.ts looks it up
/// after activation. Hold the window queue until both wire messages have arrived.
#[test]
fn command_activation_waits_for_the_forwarded_registration() {
    use super::HostEvent;
    use crate::host_sync::HostSync;
    use futures::channel::mpsc::unbounded;

    let (host, mut peer) = ExtensionHost::silent(Inbox::default());
    let mut session = Session::new(host);
    let (events, mut queue) = unbounded();
    let forward = events.clone();
    session.forward(crate::main_thread_commands::path, move |request| drop(forward.unbounded_send(HostEvent::Request(request))), std::sync::mpsc::channel().1);
    let (sender, messages) = std::sync::mpsc::channel();
    let extensions = WindowExtensions { builtins: Vec::new(), user: UserExtensions::new(std::env::temp_dir(), "1.151.0"), running: Vec::new(), proposed_api: ProposedApi::unbuilt() };
    WorkbenchMainThread::new(events, unbounded().0, messages, Default::default(), extensions).attach(&mut session);
    let mut activation = HostSync::new(sender).call("ExtHostExtensionService", "$activateByEvent", vec![json!("onCommand:example.typescript.answer"), json!(0)]);
    session.flush_main_thread();
    let registration = Message::Request {
        req: 2,
        rpc_id: proxy_id("MainThreadCommands"),
        method: "$registerCommand".into(),
        args: vec![Arg::Json(json!("example.typescript.answer"))],
        cancellable: false,
    };
    let mut bytes = Vec::new();
    for (id, message) in [(1, registration), (2, Message::ReplyOk { req: 1, value: Reply::Empty })] {
        encode_frame(&Frame { kind: FrameType::Regular, id, ack: 0, data: rpc::encode(&message) }, &mut bytes);
    }
    peer.write_all(&bytes).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut received = Vec::new();
    while received.len() < 2 {
        assert!(Instant::now() < deadline);
        session.pump(Duration::from_millis(50)).unwrap();
        session.flush_main_thread();
        assert_eq!(activation.try_recv().unwrap(), None, "completion overtook registration");
        while let Ok(event) = queue.try_recv() {
            received.push(event);
        }
    }
    let mut received = received.into_iter();
    let Some(HostEvent::Request(request)) = received.next() else { panic!("expected registration first") };
    assert_eq!(request.method, "$registerCommand");
    let Some(HostEvent::CommandActivated(reply, result)) = received.next() else { panic!("expected activation") };
    reply.send(result).unwrap();
    assert_eq!(activation.try_recv().unwrap(), Some(Ok(json!(null))));
}

/// An extension that edits a document while the session thread waits for it (here for the text of a content provider,
/// as well for a save's listeners) sees the changed document once its edit resolves, and the wait ends.
#[test]
fn an_edit_inside_a_flush_reaches_the_host_before_its_reply() {
    use crate::host_sync::HostSync;
    use futures::channel::mpsc::unbounded;

    let inbox = Inbox::default();
    let waker = inbox.waker();
    let (host, mut peer) = ExtensionHost::silent(inbox);
    let mut session = Session::new(host);
    let settings = crate::default_settings();
    session.files = Some(exthost::main_thread_files::MainThreadFiles::new(&files::watcher::FileChanges::default(), &[], settings, waker, std::sync::Arc::new(|_: &_| {})));
    let (sender, messages) = std::sync::mpsc::channel();
    let workbench = HostSync::new(sender.clone());
    let editor = HostSync::new(sender);
    let (replies, answers) = std::sync::mpsc::channel();
    session.forward(crate::main_thread_commands::path, move |request| {
        assert_eq!(request.method, "applyTextEdits");
        editor.send("ExtHostDocuments", "$acceptModelChanged", vec![]);
        replies.send((request.req, Ok(json!(null)))).unwrap();
    }, answers);
    let extensions = WindowExtensions { builtins: Vec::new(), user: UserExtensions::new(std::env::temp_dir(), "1.151.0"), running: Vec::new(), proposed_api: ProposedApi::unbuilt() };
    let mut main_thread = WorkbenchMainThread::new(unbounded().0, unbounded().0, messages, Default::default(), extensions);
    main_thread.content_providers.register(json!(1), "text".into());
    main_thread.attach(&mut session);

    let seen = std::thread::spawn(move || {
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let (mut reader, mut chunk, mut sent, mut provide, mut seen) = (FrameReader::default(), vec![0; 64 * 1024], 0, 0, Vec::new());
        loop {
            while let Some(frame) = reader.next_frame().unwrap() {
                if frame.kind != FrameType::Regular {
                    continue;
                }
                let answer = match rpc::decode(&frame.data).unwrap() {
                    Message::Request { req, method, .. } if method == "$provideTextDocumentContent" => {
                        provide = req;
                        let edit = json!({ "resource": { "scheme": "file", "path": "/a.txt" }, "textEdit": { "range": { "startLineNumber": 1, "startColumn": 1, "endLineNumber": 1, "endColumn": 1 }, "text": "a" } });
                        Message::Request { req: 1, rpc_id: proxy_id("MainThreadBulkEdits"), method: "$tryApplyWorkspaceEdit".into(), args: vec![Arg::Json(json!({ "edits": [edit] }))], cancellable: false }
                    }
                    Message::Request { method, .. } => {
                        seen.push(method);
                        continue;
                    }
                    Message::ReplyOk { req: 1, .. } => {
                        seen.push("the edit's reply".into());
                        Message::ReplyOk { req: provide, value: Reply::Json(json!("text")) }
                    }
                    _ => continue,
                };
                sent += 1;
                let mut bytes = Vec::new();
                encode_frame(&Frame { kind: FrameType::Regular, id: sent, ack: 0, data: rpc::encode(&answer) }, &mut bytes);
                peer.write_all(&bytes).unwrap();
                if sent == 2 {
                    return seen;
                }
            }
            let read = peer.read(&mut chunk).expect("the session goes on");
            reader.push(&chunk[..read]);
        }
    });
    let mut text = workbench.call("workbench", "resolveTextContent", vec![json!({ "scheme": "text", "path": "/b.txt" })]);
    session.flush_main_thread();
    assert_eq!(text.try_recv().unwrap(), Some(Ok(json!("text"))));
    assert_eq!(seen.join().unwrap(), ["$acceptModelChanged", "the edit's reply"]);
}
