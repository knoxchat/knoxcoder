//! What the extension waits for outside its own code - a process, an HTTP request - bounded by a time limit and
//! given up when the extension stops, so no wait holds the extension's thread forever.

use std::io::Read;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How often a wait looks at the stop flag and the clock.
const POLL: Duration = Duration::from_millis(50);

pub(crate) const STOPPED: &str = "the extension is stopped";

/// Runs `command` to its end and collects its output; killed when the extension stops or `limit` passes.
pub(crate) fn output(mut command: Command, name: &str, stopped: &AtomicBool, limit: Duration) -> Result<Output, String> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| format!("{name}: {error}"))?;
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let deadline = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|error| format!("{name}: {error}"))? {
            break status;
        }
        let failure = if stopped.load(Ordering::Relaxed) {
            STOPPED.to_owned()
        } else if Instant::now() >= deadline {
            format!("{name} did not finish within {}", seconds(limit))
        } else {
            std::thread::sleep(POLL);
            continue;
        };
        let _ = child.kill();
        let _ = child.wait();
        return Err(failure);
    };
    Ok(Output { status, stdout: stdout.join().unwrap_or_default(), stderr: stderr.join().unwrap_or_default() })
}

/// A limit as the errors name it: `600 seconds`, `0.3 seconds`.
pub(crate) fn seconds(limit: Duration) -> String {
    format!("{} seconds", limit.as_secs_f64())
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    })
}

/// Runs `work` on a thread of its own and waits for its answer until the extension stops or `limit` passes. A
/// request given up keeps its thread until its own idle timeout ends it; its answer is dropped.
pub(crate) fn wait<R: Send + 'static>(work: impl FnOnce() -> Result<R, String> + Send + 'static, name: &str, stopped: &AtomicBool, limit: Duration) -> Result<R, String> {
    let (sender, receiver) = channel();
    std::thread::Builder::new()
        .name("zed-extension-request".into())
        .spawn(move || {
            let _ = sender.send(work());
        })
        .map_err(|error| format!("{name}: {error}"))?;
    let deadline = Instant::now() + limit;
    loop {
        match receiver.recv_timeout(POLL) {
            Ok(result) => return result,
            Err(RecvTimeoutError::Disconnected) => return Err(format!("{name}: the request failed")),
            Err(RecvTimeoutError::Timeout) if stopped.load(Ordering::Relaxed) => return Err(STOPPED.to_owned()),
            Err(RecvTimeoutError::Timeout) if Instant::now() >= deadline => return Err(format!("{name} did not finish within {}", seconds(limit))),
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(test)]
mod tests;
