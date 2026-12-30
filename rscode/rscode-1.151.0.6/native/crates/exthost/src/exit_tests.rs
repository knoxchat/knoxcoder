//! How a dropped `ExtensionHost` ends its process: utilityProcess.ts `waitForExit(extensionHostGraceTimeMs)`.

use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::*;

/// A stand-in host: `sh -c script` with the host's end of the socket as its stdin, so its stdin receives the framed
/// Terminate message. `$DIR` is the test's folder.
fn fake_host(script: &str, dir: &Path, grace: Duration) -> (ExtensionHost, i32) {
    fake_host_with(Command::new("sh"), script, dir, grace)
}

/// `fake_host` started by `sh`, which is `sh` itself or the command that execs it.
fn fake_host_with(mut sh: Command, script: &str, dir: &Path, grace: Duration) -> (ExtensionHost, i32) {
    let (stream, peer) = Stream::pair().unwrap();
    let child = sh.arg("-c").arg(script).env("DIR", dir).stdin(Stdio::from(OwnedFd::from(peer))).spawn().unwrap();
    let pid = i32::try_from(child.id()).unwrap();
    (ExtensionHost::fake(child, stream, Inbox::default(), grace), pid)
}

fn test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("exthost-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn read(dir: &Path, file: &str) -> String {
    std::fs::read_to_string(dir.join(file)).unwrap_or_default()
}

/// Waits until the file is written, for at most 5 s.
fn written(dir: &Path, file: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(5);
    while read(dir, file).is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    read(dir, file)
}

/// extHostExtensionService.ts `terminate`: the host runs `deactivate` once Terminate arrives and exits after it; the
/// drop leaves it that time (the window closes at once), and `wait_for_exits` (the app's quit) waits for it. Its own
/// children are not signalled, as under VS Code: utilityProcess.ts kills the host process alone.
#[test]
fn a_dropped_host_deactivates_before_it_exits() {
    let dir = test_dir("deactivate");
    let script = r#"sleep 30 & echo $! > "$DIR/child.pid"; [ "$(dd bs=1 skip=13 count=1 2>/dev/null | od -An -tu1)" -eq 3 ] || exit 1; sleep 1; echo deactivated > "$DIR/log""#;
    let (host, pid) = fake_host(script, &dir, GRACE_TIME);
    let grandchild: i32 = written(&dir, "child.pid").trim().parse().unwrap();
    let reaped = host.process.child.lock().unwrap().resources.as_ref().unwrap()._lifetime.as_ref().unwrap().0.clone();
    let started = Instant::now();
    drop(host);
    let dropped_in = started.elapsed();
    reaped.wait_until(Instant::now() + EXIT_BOUND);
    let log = read(&dir, "log");
    let (host_alive, grandchild_alive) = (alive(pid), alive(grandchild));
    // SAFETY: ends the test's own sleep.
    unsafe { libc::kill(grandchild, libc::SIGKILL) };
    let _ = std::fs::remove_dir_all(&dir);
    assert!(dropped_in < Duration::from_millis(500), "the drop returned after {dropped_in:?}");
    assert_eq!((log.as_str(), host_alive, grandchild_alive), ("deactivated\n", false, true));
}

/// utilityProcess.ts `waitForExit`: a host still running after its grace time gets `kill()` (SIGTERM on POSIX), and
/// Chromium's reaper sends SIGKILL to one that ignores that too.
#[test]
fn a_dropped_host_that_does_not_exit_is_terminated_after_its_grace_then_killed() {
    let dir = test_dir("hung");
    let script = r#"trap 'echo term >> "$DIR/log"' TERM; echo up > "$DIR/up"; while :; do sleep 0.05; done"#;
    let (host, pid) = fake_host(script, &dir, Duration::from_millis(300));
    written(&dir, "up");
    drop(host);
    std::thread::sleep(Duration::from_millis(150));
    let in_grace = alive(pid);
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let log = read(&dir, "log");
    let exited = !alive(pid);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!((in_grace, log.lines().next(), exited), (true, Some("term"), true));
}

/// On Linux the host starts under `setpriv --pdeathsig KILL` (`background_command`), and the kernel kills it when the thread
/// that spawned it ends. That thread, the window's `exthost-session`, ends right after the drop: it lives on until the
/// host it spawned exited or was killed, so the host still gets its grace time to deactivate.
#[cfg(target_os = "linux")]
#[test]
fn a_host_dropped_by_its_spawning_thread_keeps_its_grace_under_pdeathsig() {
    assert!(setpriv().is_some(), "util-linux's setpriv is installed");
    let dir = test_dir("pdeathsig");
    let script = r#"echo up > "$DIR/up"; [ "$(dd bs=1 skip=13 count=1 2>/dev/null | od -An -tu1)" -eq 3 ] || exit 1; sleep 1; echo deactivated > "$DIR/log""#;
    let session_dir = dir.clone();
    let started = Instant::now();
    let session = std::thread::Builder::new()
        .name("exthost-session".into())
        .spawn(move || {
            let (host, pid) = fake_host_with(background_command("sh"), script, &session_dir, GRACE_TIME);
            // `sh` runs: setpriv armed the signal before it exec'd it.
            written(&session_dir, "up");
            let dropped = Instant::now();
            drop(host);
            (pid, dropped.elapsed())
        })
        .unwrap();
    let (pid, dropped_in) = session.join().unwrap();
    let session_lived = started.elapsed();
    let log = read(&dir, "log");
    let host_alive = alive(pid);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(dropped_in < Duration::from_millis(500), "the drop returned after {dropped_in:?}");
    assert!(session_lived < GRACE_TIME + KILL_WAIT + Duration::from_secs(1), "the session thread lived {session_lived:?}");
    assert_eq!((log.as_str(), host_alive), ("deactivated\n", false));
}

/// Run quit in its own app process so closing admission to new hosts cannot affect other tests.
#[test]
fn quit_reaps_hosts_paused_during_startup() {
    const PHASE: &str = "RSCODE_TEST_PAUSED_HOST";
    if let Ok(phase) = std::env::var(PHASE) {
        let dir = test_dir("paused-launch");
        let entry = dir.join("paused.cjs");
        std::fs::write(&entry, r#"
            require('fs').writeFileSync(process.env.MARKER + '.editor', process.env.VSCODE_PID ?? '');
            require('fs').writeFileSync(process.env.MARKER + '.exec', process.env.VSCODE_EXEC_PATH ?? '');
            const paused = () => require('fs').writeFileSync(process.env.MARKER, String(process.pid));
            if (process.env.PHASE === 'connect') {
                paused();
            } else {
                const socket = require('net').connect(process.env.VSCODE_EXTHOST_IPC_HOOK, () => {
                    if (process.env.PHASE === 'ready') return paused();
                    let received = Buffer.alloc(0);
                    socket.on('data', chunk => {
                        received = Buffer.concat([received, chunk]);
                        while (received.length >= 13) {
                            const end = 13 + received.readUInt32BE(9);
                            if (received.length < end) break;
                            if (received[0] === 1) paused(); // init data from the parent
                            received = received.subarray(end);
                        }
                    });
                    socket.write(Buffer.from([1,0,0,0,1,0,0,0,0,0,0,0,1,2]));
                });
            }
            // The test removes its directory on failure as well, so even a regressed parent leaves no child.
            setInterval(() => {
                if (!require('fs').existsSync(__filename)) process.exit(1);
            }, 100);
        "#).unwrap();
        let marker = dir.join("pid").to_str().unwrap().to_owned();
        let inbox = Inbox::default();
        let window = inbox.shutdown_handle();
        let start = std::thread::spawn(move || {
            ExtensionHost::start(HostOptions { runtime: Runtime::Node, entry: &entry, extra_env: vec![("PHASE".into(), phase), ("MARKER".into(), marker)], extra_args: vec![], inbox }, &serde_json::json!({}))
        });
        let pid = written(&dir, "pid").trim().parse::<i32>().expect("paused host pid");
        let closing_window = std::env::var_os("RSCODE_TEST_CLOSE_WINDOW").is_some();
        if closing_window {
            window.close();
        } else {
            wait_for_exits();
            assert!(!alive(pid), "quit returned before reaping the paused host");
            assert!(HostLifetime::register().is_err(), "a late launch must not enter shutdown");
        }
        assert!(start.join().unwrap().is_err(), "shutdown cancels the startup");
        assert!(!alive(pid), "the session reaped its paused host");
        assert_eq!(read(&dir, "pid.editor"), std::process::id().to_string());
        assert_eq!(read(&dir, "pid.exec"), std::env::current_exe().unwrap().to_string_lossy());
        std::fs::remove_dir_all(&dir).unwrap();
        return;
    }
    let mut failures = Vec::new();
    for phase in ["connect", "ready", "initialized"] {
        for closing_window in [false, true] {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command.env("VSCODE_EXEC_PATH", "stale-editor");
            if closing_window {
                command.env("RSCODE_TEST_CLOSE_WINDOW", "1");
            }
            let result = command.args(["exit_tests::quit_reaps_hosts_paused_during_startup", "--exact", "--nocapture"])
                .env(PHASE, phase).output().unwrap();
            if !result.status.success() {
                failures.push(format!("{phase}, closing window {closing_window}: {}", String::from_utf8_lossy(&result.stderr)));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn quit_deactivates_an_initialized_host_while_its_session_waits_for_a_reply() {
    const ROLE: &str = "RSCODE_TEST_BLOCKED_SESSION";
    if std::env::var_os(ROLE).is_none() {
        let result = Command::new(std::env::current_exe().unwrap())
            .args(["exit_tests::quit_deactivates_an_initialized_host_while_its_session_waits_for_a_reply", "--exact", "--nocapture"])
            .env(ROLE, "1").output().unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        return;
    }
    let dir = test_dir("blocked-session");
    let (session, pid) = blocked_session(&dir, Inbox::default());
    wait_for_exits();
    let deactivation = read(&dir, "log");
    let reaped = !alive(pid);
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(reaped, "quit returned with the initialized host alive");
    assert_eq!(deactivation, "deactivated");
    assert!(session.join().unwrap());
}

fn blocked_session(dir: &Path, inbox: Inbox) -> (std::thread::JoinHandle<bool>, i32) {
    let entry = dir.join("host.cjs");
    std::fs::write(&entry, r#"
        const fs = require('fs');
        const socket = require('net').connect(process.env.VSCODE_EXTHOST_IPC_HOOK, () => message(1, 2));
        function message(id, type) {
            socket.write(Buffer.from([1,0,0,0,id,0,0,0,0,0,0,0,1,type]));
        }
        let bytes = Buffer.alloc(0);
        socket.on('data', chunk => {
            bytes = Buffer.concat([bytes, chunk]);
            while (bytes.length >= 13) {
                const end = 13 + bytes.readUInt32BE(9);
                if (bytes.length < end) break;
                if (bytes[0] === 1) {
                    if (bytes.readUInt32BE(1) === 1) message(2, 1); // INITIALIZED after init data
                    else if (end === 14 && bytes[13] === 3) {
                        setTimeout(() => { fs.writeFileSync(process.env.DIR + '/log', 'deactivated'); process.exit(0); }, 100);
                    } else fs.writeFileSync(process.env.DIR + '/pid', String(process.pid));
                }
                bytes = bytes.subarray(end);
            }
        });
        setInterval(() => { if (!fs.existsSync(__filename)) process.exit(1); }, 100);
    "#).unwrap();
    let env = vec![("DIR".into(), dir.to_str().unwrap().to_owned())];
    let session = std::thread::spawn(move || {
        let host = ExtensionHost::start(HostOptions { runtime: Runtime::Node, entry: &entry, extra_env: env, extra_args: vec![], inbox }, &serde_json::json!({})).unwrap();
        session::Session::new(host).request("ExtHostExtensionService", "$test_latency", vec![], None).is_err()
    });
    let pid = written(dir, "pid").trim().parse::<i32>().expect("session is awaiting its RPC");
    (session, pid)
}

#[test]
fn closing_one_window_deactivates_only_its_blocked_session() {
    let dir = test_dir("close-window");
    let other_dir = test_dir("other-window");
    let inbox = Inbox::default();
    let closed = inbox.shutdown_handle();
    let (session, pid) = blocked_session(&dir, inbox);
    let other_inbox = Inbox::default();
    let other_closed = other_inbox.shutdown_handle();
    let (other, other_pid) = blocked_session(&other_dir, other_inbox);

    closed.close();
    let deactivation = written(&dir, "log");
    let other_still_running = alive(other_pid) && read(&other_dir, "log").is_empty();
    other_closed.close();
    let other_deactivation = written(&other_dir, "log");
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(&other_dir).unwrap();
    assert!(session.join().unwrap() && other.join().unwrap());
    assert_eq!(deactivation, "deactivated");
    assert!(other_still_running);
    assert_eq!(other_deactivation, "deactivated");
    assert!(!alive(pid) && !alive(other_pid));
}

#[test]
fn a_blocked_protocol_writer_cannot_delay_drop_or_forced_reaping() {
    let dir = test_dir("blocked-writer");
    let (host, pid) = fake_host(r#"trap '' TERM; echo up > "$DIR/up"; exec sleep 30"#, &dir, Duration::from_millis(100));
    assert_eq!(written(&dir, "up"), "up\n");
    let writer = host.process.writer.clone();
    let blocked = writer.lock().unwrap();
    let (dropped, done) = channel();
    let session = std::thread::spawn(move || {
        drop(host);
        dropped.send(()).unwrap();
    });
    let prompt = done.recv_timeout(Duration::from_secs(1)).is_ok();
    let deadline = Instant::now() + KILL_WAIT + Duration::from_secs(2);
    while alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let reaped = !alive(pid);
    drop(blocked);
    session.join().unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    assert!(prompt, "drop waited for the protocol writer");
    assert!(reaped, "a blocked Terminate write prevented forced reaping");
}
