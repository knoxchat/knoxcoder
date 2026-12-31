// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! These start real processes, with nothing but the shell and the usual POSIX tools (Windows: cmd and ping).

use super::supervise::Throttle;
use super::*;
#[cfg(unix)]
use crate::process::shell_quote;
use knox_types::{CancellationToken, ToolCallError, ToolCallErrorCode};
use knox_util::testing::{GlobalDir, TempDir};
use serde_json::json;
use std::time::Duration;
use tokio::time::{sleep, timeout};

const HANG: &str = if cfg!(windows) { "ping -n 30 127.0.0.1 >nul" } else { "sleep 30" };

/// Its jobs log to a temporary folder.
struct Fixture {
    jobs: ShellJobs,
    dir: TempDir,
}

fn fixture() -> Fixture {
    let dir = TempDir::new("shell-jobs");
    let jobs = ShellJobs::new();
    jobs.configure(JobsOptions { log_dir: Some(display(&dir.path().join("logs"))), await_timeout_ms: None });
    Fixture { jobs, dir }
}

impl Fixture {
    fn cwd(&self) -> String {
        display(self.dir.path())
    }
    fn start(&self, command: &str) -> String {
        self.jobs.start(StartJob::new(command, self.cwd()))
    }
    async fn end(&self, id: &str) -> JobSnapshot {
        let end = timeout(Duration::from_secs(10), self.jobs.wait(id, WaitOptions::default())).await;
        end.unwrap_or_else(|_| panic!("the job does not end: {:?}", self.jobs.get(id))).unwrap()
    }
    /// The job is dead, not only marked so.
    async fn finished(&self, id: &str) -> JobSnapshot {
        for _ in 0..1000 {
            match self.jobs.get(id) {
                Some(snapshot) if snapshot.ended_at.is_some() => return snapshot,
                _ => sleep(Duration::from_millis(5)).await,
            }
        }
        panic!("job {id} does not end");
    }
    fn events(&self) -> (Arc<Mutex<Vec<JobEvent>>>, Subscription) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let seen = events.clone();
        let subscription = self.jobs.subscribe(move |event, _| lock(&seen).push(event));
        (events, subscription)
    }
}

fn wait_for(timeout_ms: u64) -> WaitOptions {
    WaitOptions { timeout_ms: Some(timeout_ms), ..WaitOptions::default() }
}

#[tokio::test]
async fn a_short_command_runs_to_its_end() {
    let test = fixture();
    let job = test.end(&test.start("echo hello-job-test")).await;
    assert_eq!((job.status, job.exit_code), (JobStatus::Exited, Some(0)));
    assert!(job.stdout.contains("hello-job-test"));
    assert!(job.id.starts_with("sh_1_") && job.id.len() == "sh_1_".len() + 6, "{}", job.id);
    assert_eq!(test.end(&test.start("exit 3")).await.exit_code, Some(3));
}

#[tokio::test]
async fn a_wait_of_zero_only_looks() {
    let test = fixture();
    let id = test.start(HANG);
    assert_eq!(test.jobs.wait(&id, wait_for(0)).await.unwrap().status, JobStatus::Running);
    assert_eq!(test.jobs.get(&format!(" {id} ")).unwrap().status, JobStatus::Running);
    assert!(test.jobs.list().iter().any(|job| job.id == id));
    let unknown = test.jobs.wait("sh_9", WaitOptions::default()).await.unwrap_err();
    assert_eq!(unknown.to_string(), "Unknown shell job: sh_9");
}

#[tokio::test]
async fn a_job_goes_to_the_background_and_is_awaited_later() {
    let test = fixture();
    let id = test.start(if cfg!(windows) { "ping -n 2 127.0.0.1 >nul && echo done-bg" } else { "sleep 0.3 && echo done-bg" });
    assert_eq!(test.jobs.wait(&id, wait_for(50)).await.unwrap().status, JobStatus::Running);
    let later = test.jobs.wait(&id, wait_for(5_000)).await.unwrap();
    assert_eq!(later.status, JobStatus::Exited);
    assert!(later.stdout.contains("done-bg"));
}

#[tokio::test]
async fn a_killed_job_ends() {
    let test = fixture();
    let id = test.start(HANG);
    let killed = test.jobs.kill(&id).unwrap();
    assert_eq!((killed.status, killed.exit_code), (JobStatus::Killed, Some(1)));
    assert_eq!(test.jobs.wait(&id, wait_for(2_000)).await.unwrap().status, JobStatus::Killed);
    assert_eq!(test.finished(&id).await.status, JobStatus::Killed);
    // A second kill changes nothing.
    assert_eq!(test.jobs.kill(&id).unwrap().exit_code, Some(1));
    assert_eq!(test.jobs.kill("sh_9"), None);
}

#[cfg(unix)]
#[tokio::test]
async fn the_whole_process_tree_dies() {
    let test = fixture();
    // The shell waits for a pipeline with a shell of its own in it.
    let id = test.start("sh -c 'echo $$; sleep 30' | cat; echo never");
    let started = test.jobs.wait_output(&id, WaitOutputOptions::default()).await.unwrap();
    let inner: u32 = started.stdout.trim().parse().unwrap();
    assert!(knox_util::lock::process_alive(inner));
    test.jobs.kill(&id);
    assert!(!test.finished(&id).await.stdout.contains("never"));
    gone(inner).await;
}

/// `taskkill` ends what the command started too, which would write the file after two seconds.
#[cfg(windows)]
#[tokio::test]
async fn the_whole_process_tree_dies() {
    let test = fixture();
    let id = test.start(r#"cmd /c "ping -n 3 127.0.0.1 >nul & echo x>survived" & echo never"#);
    sleep(Duration::from_millis(500)).await;
    test.jobs.kill(&id);
    assert!(!test.finished(&id).await.stdout.contains("never"));
    sleep(Duration::from_secs(4)).await;
    assert!(!test.dir.path().join("survived").exists());
}

#[cfg(unix)]
async fn gone(pid: u32) {
    for _ in 0..1000 {
        // A zombie counts as gone: it waits for its parent, which may be the init of a container.
        let state = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        if !knox_util::lock::process_alive(pid) || state.contains(") Z ") {
            return;
        }
        sleep(Duration::from_millis(5)).await;
    }
    panic!("process {pid} is still there");
}

#[cfg(unix)]
#[tokio::test]
async fn a_job_that_ignores_sigterm_is_killed_after_two_seconds() {
    let test = fixture();
    let id = test.start("trap '' TERM; echo ready; while :; do sleep 0.05; done");
    test.jobs.wait_output(&id, WaitOutputOptions::default()).await.unwrap();
    let killed = Instant::now();
    test.jobs.kill(&id);
    assert_eq!(test.finished(&id).await.exit_code, Some(1));
    assert!(killed.elapsed() >= Duration::from_millis(1_900), "{:?}", killed.elapsed());
}

#[cfg(unix)]
#[tokio::test]
async fn a_process_that_closed_its_output_does_not_survive_a_kill() {
    let test = fixture();
    let id = test.start("sh -c 'trap \"\" TERM; echo $$; exec >/dev/null 2>&1; while :; do sleep 0.05; done' & wait");
    let started = test.jobs.wait_output(&id, WaitOutputOptions::default()).await.unwrap();
    let inner: u32 = started.stdout.trim().parse().unwrap();
    test.jobs.kill(&id);
    test.finished(&id).await;
    gone(inner).await;
}

#[tokio::test]
async fn a_cancelled_wait_kills_the_job_if_asked_to() {
    let test = fixture();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let id = test.start(HANG);
    let error = test.jobs.wait(&id, WaitOptions { cancel: cancelled.clone(), kill_on_cancel: true, ..WaitOptions::default() }).await.unwrap_err();
    let error = error.downcast_ref::<ToolCallError>().unwrap();
    assert_eq!((error.code, error.to_string().as_str()), (ToolCallErrorCode::Cancelled, "Terminal command cancelled"));
    assert_eq!(test.jobs.get(&id).unwrap().status, JobStatus::Killed);

    let id = test.start(HANG);
    let job = test.jobs.wait(&id, WaitOptions { cancel: cancelled, ..WaitOptions::default() }).await.unwrap();
    assert_eq!(job.status, JobStatus::Running);

    // Cancelled while it waits.
    let cancel = CancellationToken::new();
    let options = WaitOptions { cancel: cancel.clone(), kill_on_cancel: true, tool_name: Some("builtin_build".into()), ..WaitOptions::default() };
    let (ended, ()) = tokio::join!(test.jobs.wait(&id, options), async {
        sleep(Duration::from_millis(20)).await;
        cancel.cancel();
    });
    assert_eq!(ended.unwrap_err().downcast_ref::<ToolCallError>().unwrap().tool_name, "builtin_build");
    test.finished(&id).await;
}

#[tokio::test]
async fn a_dropped_wait_kills_the_job_if_asked_to() {
    let test = fixture();
    let id = test.start(HANG);
    let dropped = |kill_on_cancel| timeout(Duration::from_millis(20), test.jobs.wait(&id, WaitOptions { kill_on_cancel, ..WaitOptions::default() }));
    assert!(dropped(false).await.is_err());
    assert_eq!(test.jobs.get(&id).unwrap().status, JobStatus::Running);
    assert!(dropped(true).await.is_err());
    assert_eq!(test.finished(&id).await.status, JobStatus::Killed);
}

#[cfg(unix)]
#[tokio::test]
async fn dropping_the_registry_kills_its_jobs() {
    let Fixture { jobs, dir } = fixture();
    let id = jobs.start(StartJob::new("echo $$; sleep 30", display(dir.path())));
    let pid: u32 = jobs.wait_output(&id, WaitOutputOptions::default()).await.unwrap().stdout.trim().parse().unwrap();
    let clone = jobs.clone();
    drop(jobs);
    assert!(clone.get(&id).is_some_and(|job| job.status == JobStatus::Running));
    drop(clone);
    gone(pid).await;
}

#[cfg(unix)]
#[test]
fn the_end_of_the_runtime_kills_the_jobs() {
    let runtime = || tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let test = fixture();
    let (id, pid) = {
        let runtime = runtime();
        runtime.block_on(async {
            let id = test.start("echo $$; sleep 30");
            let started = test.jobs.wait_output(&id, WaitOutputOptions::default()).await.unwrap();
            (id, started.stdout.trim().parse::<u32>().unwrap())
        })
    };
    let job = test.jobs.get(&id).unwrap();
    assert!(job.status == JobStatus::Killed && job.ended_at.is_some());
    runtime().block_on(gone(pid));
}

#[tokio::test]
async fn a_killed_job_releases_its_folder() {
    let test = fixture();
    let dir = TempDir::new("shell-rm");
    let id = test.jobs.start(StartJob::new(HANG, display(dir.path())));
    assert_eq!(test.jobs.wait(&id, wait_for(80)).await.unwrap().status, JobStatus::Running);
    assert_eq!(test.jobs.kill_all_now(), 1);
    // Windows releases the folder a moment after the kill returns.
    for attempt in 0.. {
        match std::fs::remove_dir_all(dir.path()) {
            Ok(()) => break,
            Err(error) if attempt == 10 => panic!("{error}"),
            Err(_) => sleep(Duration::from_millis(100)).await,
        }
    }
    assert_eq!(test.jobs.kill_all_now(), 0);
}

#[tokio::test]
async fn every_running_job_is_killed() {
    let test = fixture();
    let ids = [test.start(HANG), test.start(HANG)];
    let killed: Vec<String> = test.jobs.kill_all().into_iter().map(|job| job.id).collect();
    assert_eq!(killed, ids);
    for id in &ids {
        assert_eq!(test.finished(id).await.status, JobStatus::Killed);
    }
    assert!(test.jobs.kill_all().is_empty());
}

#[test]
fn waits_have_defaults_and_a_cap() {
    let cases =
        [(json!(null), 30_000), (json!(""), 30_000), (json!(0), 0), (json!("1500"), 1500), (json!(12.9), 12), (json!(-1), 30_000), (json!("soon"), 30_000)];
    for (value, wait) in cases {
        assert_eq!(parse_block_until_ms(Some(&value)), wait, "{value}");
    }
    assert_eq!(parse_block_until_ms(None), 30_000);
    assert_eq!((resolve_wait_ms(0), resolve_wait_ms(5_000), resolve_wait_ms(999_999)), (SHELL_WAIT_HARD_CAP_MS, 5_000, SHELL_WAIT_HARD_CAP_MS));
}

/// HL-14
#[test]
fn builds_and_emulators_run_long() {
    for (command, long) in [
        ("make -j8", true),
        ("ninja", true),
        ("cmake --build build", true),
        ("./configure --target=x86_64", true),
        ("meson compile -C build", true),
        ("qemu-system-x86_64 -kernel bzImage", true),
        ("echo hi", false),
        ("gcc -c foo.c", false),
        ("cargo test --workspace", true),
        ("cargo check --workspace --all-targets", true),
        ("cargo +nightly clippy", true),
        ("cargo metadata", false),
        ("cargo tree -i foo", false),
        ("cargo fmt --check", false),
        ("", false),
    ] {
        assert_eq!(is_long_running_command(command), long, "{command}");
    }
    assert_eq!(resolve_terminal_wait_ms("make -j8", false, false, 30_000), 0);
    assert_eq!(resolve_terminal_wait_ms("make -j8", false, true, 5_000), 5_000);
    assert_eq!(resolve_terminal_wait_ms("echo hi", false, false, 30_000), 30_000);
    assert_eq!(resolve_terminal_wait_ms("echo hi", true, true, 30_000), 0);
}

#[tokio::test]
async fn listeners_hear_of_the_start_the_output_and_the_end() {
    let test = fixture();
    let (events, subscription) = test.events();
    let id = test.start("echo live-update");
    assert_eq!(*lock(&events), [JobEvent::Started]);
    test.end(&id).await;
    assert_eq!(*lock(&events), [JobEvent::Started, JobEvent::Updated, JobEvent::Completed]);
    drop(subscription);
    test.end(&test.start("echo unheard")).await;
    assert_eq!(lock(&events).len(), 3);
}

#[tokio::test]
async fn callbacks_get_the_output_and_the_end() {
    let test = fixture();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (output, complete) = (seen.clone(), seen.clone());
    let id = test.jobs.start(StartJob {
        display_command: Some("shown".into()),
        on_output: Some(Box::new(move |job| lock(&output).push((job.status, job.stdout.to_string())))),
        on_complete: Some(Box::new(move |job| lock(&complete).push((job.status, job.stdout.to_string())))),
        ..StartJob::new("echo one", test.cwd())
    });
    let job = test.end(&id).await;
    assert_eq!(job.command, "shown");
    let line = job.stdout.to_string();
    let mut seen = lock(&seen).clone();
    // `cmd` may write the end of the line on its own.
    seen.retain(|(_, text)| *text == line);
    assert_eq!(seen, [(JobStatus::Running, line.clone()), (JobStatus::Exited, line)]);
}

#[tokio::test]
async fn only_finished_jobs_are_dismissed() {
    let test = fixture();
    let (running, done) = (test.start(HANG), test.start("echo dismiss-me"));
    test.end(&done).await;
    assert!(!test.jobs.dismiss(&running));
    assert!(test.jobs.dismiss(&done));
    assert_eq!(test.jobs.get(&done), None);
    let done = test.start("echo clear-me");
    test.end(&done).await;
    assert_eq!(test.jobs.dismiss_finished(), 1);
    assert_eq!(test.jobs.get(&done), None);
    assert_eq!(test.jobs.get(&running).unwrap().status, JobStatus::Running);
}

#[tokio::test]
async fn the_oldest_finished_jobs_are_forgotten() {
    let test = fixture();
    let running = test.start(HANG);
    let mut ids = Vec::new();
    for number in 0..MAX_COMPLETED_SHELL_JOBS + 3 {
        ids.push(test.start(&format!("echo prune-{number}")));
        test.end(ids.last().unwrap()).await;
        // Times are in milliseconds, and the oldest has to be one.
        sleep(Duration::from_millis(2)).await;
    }
    let kept: Vec<String> = test.jobs.list().into_iter().map(|job| job.id).collect();
    assert_eq!(kept, [&[running], &ids[3..]].concat());
}

#[tokio::test]
async fn a_folder_that_does_not_exist_ends_the_job_once() {
    let test = fixture();
    let (events, _subscription) = test.events();
    for pty in [false, true] {
        lock(&events).clear();
        let id = test.jobs.start(StartJob { pty, ..StartJob::new("echo should-not-run", display(&test.dir.path().join("none"))) });
        let job = test.end(&id).await;
        assert_eq!((job.status, job.exit_code, job.pty_native), (JobStatus::Exited, Some(1), false));
        assert!(job.stderr.contains("ENOENT"), "{}", job.stderr);
        assert_eq!(job_output_since(&job, 0), format!("\n{}\n", job.stderr));
        assert_eq!(*lock(&events), [JobEvent::Started, JobEvent::Completed]);
    }
}

#[tokio::test(start_paused = true)]
async fn reports_are_throttled_after_the_first() {
    let mut throttle = Throttle::new(30);
    assert!(throttle.push(Instant::now()));
    assert!(!throttle.push(Instant::now()));
    assert!(!throttle.fire(Instant::now()));
    sleep(Duration::from_millis(30)).await;
    assert!(throttle.fire(Instant::now()));
    assert!(!throttle.fire(Instant::now()) && !throttle.flush());
    assert!(!throttle.push(Instant::now()));
    assert!(throttle.flush() && !throttle.flush());
}

#[tokio::test]
async fn the_log_has_the_whole_output_under_the_global_folder() {
    let global = GlobalDir::new();
    let jobs = ShellJobs::new();
    let job = StartJob { display_command: Some("make".into()), ..StartJob::new("echo   CC foo.o&& echo foo.c:1:1: error: x", display(global.path())) };
    let id = jobs.start(job);
    let job = jobs.wait(&id, WaitOptions::default()).await.unwrap();
    let path = global.path().join("jobs").join(format!("{id}.log"));
    assert_eq!(job.log_path.as_ref(), Some(&path));
    let log = std::fs::read_to_string(path).unwrap();
    assert!(log.starts_with(&format!("# command: make\n# cwd: {}\n# started: ", display(global.path()))), "{log}");
    assert!(log.contains("\n# ---\n") && log.contains("foo.c:1:1: error: x"));
}

/// HL-15
#[tokio::test]
async fn output_is_read_from_a_byte_on() {
    let test = fixture();
    let job = test.end(&test.start("echo line-a&& echo line-b&& echo error: boom")).await;
    assert_eq!(job.output_bytes, job.stdout.len() as u64);
    assert_eq!(job_output_since(&job, 0), *job.stdout);
    let first = job.stdout.find("line-b").unwrap();
    assert_eq!(job_output_since(&job, first as u64), job.stdout[first..]);
    assert_eq!(job_output_since(&job, 10_000), "");
    // The log may have grown since the snapshot.
    let earlier = JobSnapshot { output_bytes: first as u64, ..job.clone() };
    assert_eq!(job_output_since(&earlier, 0), job.stdout[..first]);
    let no_log = JobSnapshot { log_path: None, stderr: "err".into(), ..job.clone() };
    assert_eq!(job_output_since(&no_log, first as u64), format!("{}err", &job.stdout[first..]));
    assert_eq!(job_output_since(&no_log, 10_000), "");
}

#[tokio::test]
async fn a_job_runs_without_a_log() {
    let test = fixture();
    let file = test.dir.path().join("file");
    std::fs::write(&file, "").unwrap();
    test.jobs.configure(JobsOptions { log_dir: Some(display(&file)), await_timeout_ms: None });
    let job = test.end(&test.start("echo no-log")).await;
    assert_eq!((job.log_path.as_ref(), job.exit_code), (None, Some(0)));
    assert!(job_output_since(&job, 0).contains("no-log"));
}

#[test]
fn the_log_folder_and_the_wait_are_configured() {
    let global = GlobalDir::new();
    let jobs = ShellJobs::new();
    let dir = TempDir::new("agent-jobs");
    jobs.configure(JobsOptions { log_dir: Some(format!(" {} ", display(dir.path()))), await_timeout_ms: Some(45_000) });
    assert_eq!((jobs.log_dir(), jobs.await_timeout_ms()), (dir.path().to_path_buf(), 45_000));
    jobs.configure(JobsOptions { log_dir: Some("~/logs".into()), await_timeout_ms: Some(1) });
    assert_eq!((jobs.log_dir(), jobs.await_timeout_ms()), (std::env::home_dir().unwrap().join("logs"), 1_000));
    jobs.configure(JobsOptions { log_dir: Some(" ".into()), await_timeout_ms: None });
    assert_eq!((jobs.log_dir(), jobs.await_timeout_ms()), (global.path().join("jobs"), 600_000));
}

#[test]
fn a_tail_keeps_the_newest_text() {
    let mut tail = Tail::default();
    let line = "é😀-\n";
    for _ in 0..150_000 {
        tail.push(line);
    }
    let kept = tail.share();
    assert_eq!((js::len(&kept), tail.truncated), (MAX_SHELL_OUTPUT_CHARS, true));
    assert!(kept.ends_with(line) && Arc::ptr_eq(&kept, &tail.share()));
    tail.push("end");
    assert!(tail.share().ends_with("\nend") && !Arc::ptr_eq(&kept, &tail.share()));
}

#[tokio::test]
async fn input_reaches_the_process() {
    let test = fixture();
    let program = if cfg!(windows) { "sort" } else { "cat" };
    let id = test.jobs.start(StartJob { stdin: true, ..StartJob::new(program, test.cwd()) });
    assert!(test.jobs.write_stdin(&id, "typed\n") && test.jobs.close_stdin(&id));
    assert!(!test.jobs.write_stdin(&id, "late") && !test.jobs.close_stdin(&id));
    let job = test.end(&id).await;
    assert!(job.stdin && !job.pty_native && job.stdout.contains("typed"));
    assert!(!test.jobs.write_stdin(&id, "over"));

    let closed = test.start(HANG);
    assert!(!test.jobs.write_stdin(&closed, "no input") && !test.jobs.close_stdin("sh_9"));
}

#[cfg(unix)]
#[tokio::test]
async fn a_signal_only_reaches_a_running_job() {
    let test = fixture();
    let id = test.start("trap 'echo got-int; exit 7' INT; echo ready; while :; do sleep 0.02; done");
    test.jobs.wait_output(&id, WaitOutputOptions::default()).await.unwrap();
    assert!(test.jobs.signal(&id, Signal::Interrupt));
    let job = test.end(&id).await;
    assert_eq!((job.status, job.exit_code), (JobStatus::Exited, Some(7)));
    assert!(job.stdout.contains("got-int") && !test.jobs.signal(&id, Signal::Interrupt));
}

#[cfg(unix)]
#[tokio::test]
async fn split_characters_and_both_streams_arrive_whole() {
    let test = fixture();
    let command = format!("printf '\\342'; sleep 0.05; printf '\\202\\254'; printf %s {} >&2; kill -9 $$", shell_quote("it's"));
    let job = test.end(&test.start(&command)).await;
    assert_eq!((&*job.stdout, &*job.stderr, job.output_bytes), ("€", "it's", 7));
    // A signal leaves no exit code.
    assert_eq!((job.status, job.exit_code), (JobStatus::Exited, Some(1)));
}

mod pty {
    use super::*;

    #[tokio::test]
    async fn a_terminal_echoes_and_takes_keys() {
        // As the app does. GitHub's runner starts programs that ignore Ctrl-C.
        knox_util::console::allow_ctrl_c();
        let test = fixture();
        let program =
            if cfg!(windows) { "set /p line=& call echo %line%& ping -t 127.0.0.1" } else { "stty size; echo \"$TERM\"; test -t 0 && test -t 1 && cat" };
        let id = test.jobs.start(StartJob { pty: true, ..StartJob::new(program, test.cwd()) });
        assert!(id.starts_with("pty_"));
        let job = test.jobs.get(&id).unwrap();
        assert!(job.pty_native && job.stdin);
        assert!(test.jobs.write_stdin(&id, "xhello\r"));
        let mut job = job;
        let started = Instant::now();
        // The terminal shows it, and then the program. ping says that it sends 32 bytes: a Ctrl-C before it runs ends nothing.
        while job.stdout.matches("xhello").count() < 2 || cfg!(windows) && !job.stdout.contains(" 32 ") {
            assert!(started.elapsed() < Duration::from_secs(20) && job.status == JobStatus::Running, "{:?}, only {:?}", job.status, job.stdout);
            let more = WaitOutputOptions { since_byte: Some(job.output_bytes), ..WaitOutputOptions::default() };
            job = test.jobs.wait_output(&id, more).await.unwrap();
        }
        assert!(!job.stdout.contains("\x1b[6n"), "{:?}", job.stdout);
        assert!(test.jobs.signal(&id, Signal::Interrupt));
        let job = test.end(&id).await;
        assert_eq!(job.status, JobStatus::Exited);
        assert_ne!(job.exit_code, Some(0));
        if cfg!(unix) {
            assert!(job.stdout.contains("24 80") && job.stdout.contains("xterm-256color"), "{}", job.stdout);
        }
    }

    /// `cmd` answers 9009 for a command that it does not know.
    #[cfg(windows)]
    #[tokio::test]
    async fn commands_with_and_without_quotes_run() {
        let test = fixture();
        for command in ["exit /b 7", r#"cd "." & exit /b 7"#, r#"echo "a b">"made it" & if exist "made it" exit /b 7"#] {
            let id = test.jobs.start(StartJob { pty: true, ..StartJob::new(command, test.cwd()) });
            let job = test.end(&id).await;
            assert!(job.pty_native);
            assert_eq!((job.status, job.exit_code), (JobStatus::Exited, Some(7)), "{command}: {}", job.stdout);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn its_end_and_exit_code_are_seen() {
        let test = fixture();
        let start = |command: &str| test.jobs.start(StartJob { pty: true, ..StartJob::new(command, test.cwd()) });
        let id = start("pwd; exit 4");
        let job = test.end(&id).await;
        assert_eq!((job.status, job.exit_code), (JobStatus::Exited, Some(4)));
        assert!(job.stdout.trim().ends_with(&test.cwd()), "{}", job.stdout);
        // ^D ends the input.
        let id = start("cat; echo end-of-input");
        assert!(test.jobs.close_stdin(&id));
        assert!(test.end(&id).await.stdout.contains("end-of-input"));
        assert_eq!(test.end(&start("kill -9 $$")).await.exit_code, Some(1));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_kill_reaches_what_runs_in_it() {
        let test = fixture();
        let id = test.jobs.start(StartJob { pty: true, ..StartJob::new("sh -c 'echo pid=$$; sleep 30' | cat; echo never", test.cwd()) });
        let mut job = test.jobs.get(&id).unwrap();
        let pid: u32 = loop {
            if let Some((_, line)) = job.stdout.split_once("pid=")
                && let Some((pid, _)) = line.split_once("\r\n")
            {
                break pid.parse().unwrap();
            }
            job = test.jobs.wait_output(&id, WaitOutputOptions { since_byte: Some(job.output_bytes), ..WaitOutputOptions::default() }).await.unwrap();
        };
        test.jobs.kill(&id);
        assert_eq!(test.finished(&id).await.status, JobStatus::Killed);
        gone(pid).await;
    }

    #[tokio::test]
    async fn without_terminals_it_runs_on_pipes() {
        let dir = TempDir::new("no-pty");
        let jobs = ShellJobs::without_ptys();
        jobs.configure(JobsOptions { log_dir: Some(display(dir.path())), await_timeout_ms: None });
        let program = if cfg!(windows) { "sort" } else { "cat" };
        let id = jobs.start(StartJob { pty: true, ..StartJob::new(program, display(dir.path())) });
        assert!(!jobs.get(&id).unwrap().pty_native);
        assert!(jobs.write_stdin(&id, "piped\n") && jobs.close_stdin(&id));
        assert!(jobs.wait(&id, wait_for(5_000)).await.unwrap().stdout.contains("piped"));
    }
}
