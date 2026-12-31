// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `tools::recorded` compares the texts with those of 2.x.

use super::*;

#[test]
fn numbers_as_models_send_them() {
    for (value, expected) in [
        (json!(12.9), Some(12)),
        (json!(" 12 "), Some(12)),
        (json!(0), Some(0)),
        (json!(-1), None),
        (json!(""), None),
        (json!("many"), None),
        (json!(null), None),
        (json!(true), None),
    ] {
        assert_eq!(count(Some(&value)), expected, "{value}");
    }
}

/// They need a POSIX shell.
#[cfg(unix)]
mod programs {
    use super::*;
    use crate::testing::{Workshop, run};
    use crate::tools::terminal::RunTerminalCommand;
    use std::time::Instant;

    async fn start(command: &str, cx: &ToolContext) -> String {
        run(&RunTerminalCommand, json!({"command": command, "background": true}), cx).await.unwrap();
        ShellJobs::global().list().last().unwrap().id.clone()
    }

    async fn output(args: Value, cx: &ToolContext) -> String {
        run(&AwaitShell, args, cx).await.unwrap().remove(0).content
    }

    /// Which part of the log is shown (HL-15), and nothing of what the shell reports to Knox.
    #[tokio::test]
    async fn the_log_is_read_in_parts() {
        let workshop = Workshop::new().await;
        std::fs::create_dir(workshop.dir().join("lib")).unwrap();
        let cx = workshop.context();
        let id = start("printf 'cc foo\\nfoo.c:1:1: error: boom\\ncc bar\\n'; cd lib", &cx).await;
        let part = |text: &str| text.split_once("--- output ---\n").map(|(_, part)| part.to_string());

        let all = output(json!({"job_id": id}), &cx).await;
        assert!(all.ends_with("--- stdout ---\ncc foo\nfoo.c:1:1: error: boom\ncc bar\n"), "{all}");
        assert!(all.contains(&format!("\nCwd: {}\n", workshop.dir().join("lib").display())), "{all}");

        let found = output(json!({"job_id": id, "grep": "error:"}), &cx).await;
        assert_eq!(part(&found).unwrap(), "foo.c:1:1: error: boom");
        let last = output(json!({"job_id": id, "tail": 2}), &cx).await;
        assert_eq!(part(&last).unwrap(), "cc bar");
        let rest = output(json!({"job_id": id, "sinceByte": 30}), &cx).await;
        assert_eq!(part(&rest).unwrap(), "cc bar\n");
        let errors = output(json!({"job_id": id, "timeout_ms": 0, "errors_only": "true"}), &cx).await;
        assert!(part(&errors).unwrap().contains("foo.c:1:1") && !errors.contains("__KNOX_META__"), "{errors}");
    }

    #[tokio::test]
    async fn a_wait_ends_with_the_turn_and_the_job_goes_on() {
        let workshop = Workshop::new().await;
        let cx = workshop.context();
        let id = start("sleep 30", &cx).await;
        let since = Instant::now();
        cx.cancel.cancel();
        assert!(output(json!({"job_id": id}), &cx).await.contains("Status: running"));
        assert!(since.elapsed() < Duration::from_secs(5));
        assert_eq!(ShellJobs::global().get(&id).unwrap().status, JobStatus::Running);
        assert!(output(json!({"job_id": id, "kill": true}), &cx).await.contains("Status: killed"));
    }
}
