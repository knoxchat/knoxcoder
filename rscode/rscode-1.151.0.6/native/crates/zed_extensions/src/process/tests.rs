use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::{STOPPED, output, wait};

#[cfg(unix)]
#[test]
fn a_process_past_its_limit_is_killed() {
    let mut sleep = Command::new("sleep");
    sleep.arg("30");
    let started = Instant::now();
    let error = output(sleep, "sleep 30", &AtomicBool::new(false), Duration::from_millis(300)).unwrap_err();
    assert_eq!(error, "sleep 30 did not finish within 0.3 seconds");
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
}

#[cfg(unix)]
#[test]
fn stopping_the_extension_kills_its_process() {
    let stopped = Arc::new(AtomicBool::new(false));
    let stopping = stopped.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        stopping.store(true, Ordering::Relaxed);
    });
    let mut sleep = Command::new("sleep");
    sleep.arg("30");
    let started = Instant::now();
    assert_eq!(output(sleep, "sleep 30", &stopped, Duration::from_secs(60)).unwrap_err(), STOPPED);
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
}

#[cfg(unix)]
#[test]
fn a_finished_process_gives_its_output() {
    let mut echo = Command::new("sh");
    echo.args(["-c", "echo out; echo err >&2; exit 3"]);
    let finished = output(echo, "sh", &AtomicBool::new(false), Duration::from_secs(60)).unwrap();
    assert_eq!((finished.status.code(), finished.stdout.as_slice(), finished.stderr.as_slice()), (Some(3), b"out\n".as_slice(), b"err\n".as_slice()));
}

#[test]
fn a_wait_ends_at_its_limit_or_when_the_extension_stops() {
    let slow = || {
        std::thread::sleep(Duration::from_secs(5));
        Ok(())
    };
    let started = Instant::now();
    assert_eq!(wait(slow, "the request", &AtomicBool::new(false), Duration::from_millis(200)), Err("the request did not finish within 0.2 seconds".to_owned()));
    assert_eq!(wait(slow, "the request", &AtomicBool::new(true), Duration::from_secs(60)), Err(STOPPED.to_owned()));
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    assert_eq!(wait(|| Ok(7), "the request", &AtomicBool::new(false), Duration::from_secs(60)), Ok(7));
}
