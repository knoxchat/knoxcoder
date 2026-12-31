// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `tools::recorded` compares the texts with those of 2.x, and `knox_shell::pty_session` has the tests of keys and terminals.

use super::*;
use crate::testing::{Workshop, context, run};
use knox_shell::jobs::ShellJobs;
use knox_types::ToolCallErrorCode;
use knox_util::fs_ide::FileSystemIde;
use std::sync::Arc;

#[tokio::test]
async fn sessions_are_on_this_machine_only() {
    let cx = context(Arc::new(FileSystemIde::new("file:///ws").with_remote_name("wsl")));
    let items = run(&PtyStart, json!({"command": "cat"}), &cx).await.unwrap();
    assert_eq!((items[0].name.as_str(), items[0].description.as_str()), ("PTY", "unavailable"));
    assert_eq!(items[0].content, "Interactive sessions are only available in local development environments, not SSH remotes.");
}

#[tokio::test]
async fn a_cancelled_start_starts_nothing() {
    let workshop = Workshop::new().await;
    let cx = workshop.context();
    cx.cancel.cancel();
    let error = run(&PtyStart, json!({"command": "cat"}), &cx).await.unwrap_err();
    let error = error.downcast_ref::<ToolCallError>().unwrap();
    assert_eq!((error.code, error.message.as_str()), (ToolCallErrorCode::Cancelled, "PTY start cancelled"));
    assert!(ShellJobs::global().list().is_empty());
}

/// It needs a POSIX shell.
#[cfg(unix)]
#[tokio::test]
async fn a_session_is_started_typed_to_and_read() {
    let workshop = Workshop::new().await;
    let cx = workshop.context();
    let started = run(&PtyStart, json!({"command": "stty -echo; echo READY; cat"}), &cx).await.unwrap();
    assert!(started[0].content.contains("Status: running"));
    let id = ShellJobs::global().list()[0].id.clone();
    let mut seen = String::new();
    // A read returns with the first new output.
    while !seen.contains("READY") {
        seen += &run(&PtyRead, json!({"job_id": id, "timeout_ms": 2000}), &cx).await.unwrap()[0].content;
    }
    let sent = run(&PtySend, json!({"jobId": id, "data": "hello\\n"}), &cx).await.unwrap();
    assert!(sent[0].content.contains("--- output ---\n(sent: wrote stdin)\nUse builtin_pty_read to collect output.\n---\n"), "{}", sent[0].content);
    let mut seen = String::new();
    while !seen.contains("hello") {
        seen += &run(&PtyRead, json!({"job_id": id, "timeout_ms": 2000}), &cx).await.unwrap()[0].content;
    }
    let all = run(&PtyRead, json!({"job_id": id, "since_byte": 0, "timeout_ms": 0}), &cx).await.unwrap();
    assert!(all[0].content.contains("--- output ---\nREADY"), "{}", all[0].content);
    let ended = run(&PtyRead, json!({"job_id": id, "kill": true}), &cx).await.unwrap();
    assert!(ended[0].content.contains("Status: killed"));
}
