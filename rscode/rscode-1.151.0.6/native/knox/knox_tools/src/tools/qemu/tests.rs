// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! With small scripts for QEMU. `tools::recorded` compares the texts with those of 2.x.

use super::*;
use crate::context::CallOptions;
use crate::testing::{Workshop, args, run};
use knox_shell::jobs::ShellJobs;
use knox_types::{AgentPolicy, PolicyAction, PolicyRule, ToolCallError, ToolCallErrorCode};
use std::sync::Arc;

#[test]
fn the_command_line() {
    let line = |given: serde_json::Value, serial: Option<&str>| command(&args(given), serial).unwrap();
    let q = quoted;
    assert_eq!(
        line(json!({"kernel": "arch/x86/boot/bzImage", "initrd": "initramfs.cpio", "gdb": true, "memory": "512M"}), None),
        format!(
            "qemu-system-x86_64 -kernel {} -initrd {} -m {} -serial stdio -display none -nographic -s -S",
            q("arch/x86/boot/bzImage"),
            q("initramfs.cpio"),
            q("512M")
        )
    );
    assert_eq!(line(json!({"command": "echo panic"}), None), "echo panic");
    assert_eq!(
        line(json!({"kernel": "bzImage", "monitor": true}), Some("/tmp/serial.log")),
        format!("qemu-system-x86_64 -kernel {} -monitor stdio -display none -nographic -serial file:{}", q("bzImage"), q("/tmp/serial.log"))
    );
    assert_eq!(
        line(json!({"kernel": "k", "arch": "qemu-system-arm", "machine": "virt", "extra_args": "-append 'console=ttyAMA0 ro' -smp 2"}), None),
        format!("qemu-system-arm -kernel {} -machine {} -serial stdio -display none -nographic -append 'console=ttyAMA0 ro' -smp 2", q("k"), q("virt"))
    );
    // Neither the architecture nor the arguments start another command.
    assert!(!line(json!({"kernel": "k", "arch": "arm; echo x;"}), None).starts_with("qemu-system-arm;"));
    assert!(command(&args(json!({"kernel": "k", "extra_args": "-smp 2 | cat"})), None).is_err());
}

/// Nobody has seen this line before.
#[tokio::test]
async fn the_policy_checks_the_command_line() {
    let workshop = Workshop::new().await;
    let rule = PolicyRule { pattern: "*echo forbidden*".into(), action: PolicyAction::Deny };
    let options = CallOptions { policy: Some(AgentPolicy { commands: Some(vec![rule]), ..AgentPolicy::default() }), ..CallOptions::default() };
    let cx = ToolContext { options: Arc::new(options), ..workshop.context() };
    for given in [json!({"action": "start", "kernel": "k", "extra_args": "echo forbidden"}), json!({"action": "start", "command": "echo forbidden"})] {
        let error = run(&Qemu, given, &cx).await.unwrap_err();
        assert_eq!(error.downcast_ref::<ToolCallError>().unwrap().code, ToolCallErrorCode::PermissionDenied);
    }
    assert!(ShellJobs::global().list().is_empty());
}

/// They need a POSIX shell.
#[cfg(unix)]
mod programs {
    use super::*;
    use std::time::Instant;
    use tokio::time::sleep;

    async fn read_until(text: &str, call: serde_json::Value, cx: &ToolContext) -> String {
        let started = Instant::now();
        loop {
            let mut call = args(call.clone());
            call.insert("job_id".into(), ShellJobs::global().list()[0].id.clone().into());
            call.insert("timeout_ms".into(), 500.into());
            let content = run(&Qemu, call.into(), cx).await.unwrap().remove(0).content;
            if content.contains(text) {
                return content;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "{text:?} does not come: {content}");
            // A read ends with the first output, which may only be the echo of the terminal.
            sleep(Duration::from_millis(20)).await;
        }
    }

    /// HL-32
    #[tokio::test]
    async fn a_panic_of_the_guest_is_explained() {
        let workshop = Workshop::new().await;
        let cx = workshop.context();
        let panic = "Kernel panic - not syncing: Fatal exception\nRIP: 0010:copy_to_user+0x10/0x20\nCall Trace:\n do_fault+0x1c/0x40 mm/filemap.c:42\n";
        workshop.write("guest", &format!("#!/bin/sh\ncat <<'X'\n{panic}X\nsleep 30\n"));
        let started = run(&Qemu, json!({"action": "start", "command": "./guest"}), &cx).await.unwrap();
        assert!(started[0].content.starts_with("argv: ./guest\n\nCommand: ./guest\nStatus: running\n"), "{}", started[0].content);
        let status = read_until("filemap.c", json!({"action": "status", "since_byte": 0}), &cx).await;
        assert!(status.starts_with("Oops: panic\n") && status.contains("RIP: copy_to_user+0x10/0x20"), "{status}");
        assert!(status.contains("mm/filemap.c:42") && status.contains("\n\nCommand: ./guest\n"), "{status}");
    }

    #[tokio::test]
    async fn the_monitor_answers() {
        let workshop = Workshop::new().await;
        let cx = workshop.context();
        workshop.write(
            "guest",
            "#!/bin/sh\nprintf '(qemu) '\nwhile read -r line; do\n  [ \"$line\" = 'info status' ] && printf 'VM status: running\\n(qemu) '\ndone\n",
        );
        run(&Qemu, json!({"action": "start", "command": "./guest"}), &cx).await.unwrap();
        let answer = read_until("QEMU monitor\nVM status: running", json!({"action": "monitor", "command": "info status"}), &cx).await;
        assert!(answer.starts_with("QEMU monitor\nVM status: running\nprompt: (qemu)\n\nCommand: ./guest\n"), "{answer}");
    }
}
