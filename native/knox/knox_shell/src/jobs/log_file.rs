// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The whole output of a job on disk: a short header, then the text of both streams in the order it came.
//!
//! Secrets are masked. A mask is as long as what it covers, because readers count the bytes of the output.

use super::{JOB_LOG_BODY_MARKER, JobSnapshot, LOG, display};
use knox_util::clock;
use knox_util::redact::{mask_secrets, redact_secrets};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Logs of ended jobs go after this time.
const MAX_AGE: Duration = Duration::from_secs(7 * DAY);
/// Of more logs than these the oldest go after a day.
const MOST_LOGS: usize = 100;
const DAY: u64 = 24 * 60 * 60;
const HEADER: &str = "# command: ";

/// How much of a line or of a private key is looked at again when more of it comes.
const MOST_OPEN: usize = 16 * 1024;
/// What is looked at again of a longer line.
const END_OF_LONG_LINE: usize = 4 * 1024;

pub(super) struct JobLog {
    pub path: PathBuf,
    file: File,
    /// The end of the output, as it came, while more output can make it a secret: a line or a private key that has not ended.
    open: String,
}

impl JobLog {
    /// None when the log cannot be written; the job runs without it.
    pub fn create(dir: &Path, id: &str, command: &str, cwd: &str) -> Option<Self> {
        let path = dir.join(format!("{id}.log"));
        let create = || {
            fs::create_dir_all(dir)?;
            let mut file = create_own(&path)?;
            write!(file, "{HEADER}{}\n# cwd: {cwd}\n# started: {}\n{JOB_LOG_BODY_MARKER}", redact_secrets(command), clock::now_iso())?;
            Ok(file)
        };
        match create() {
            Ok(file) => Some(Self { path, file, open: String::new() }),
            Err(error) => {
                let error: io::Error = error;
                LOG.warn(format!("no job log in {}: {error}", display(dir)));
                None
            }
        }
    }

    /// Keeps the log from being deleted for as long as it lives.
    pub fn keeper(&self) -> Option<File> {
        self.file.try_clone().ok()
    }

    pub fn append(&mut self, text: &str) -> io::Result<()> {
        let written = self.open.len();
        self.open.push_str(text);
        let masked = mask_secrets(&self.open);
        // A secret that came in two parts is masked in the first one too, which is in the file already.
        let from = masked.bytes().zip(self.open.bytes()).take(written).position(|(masked, raw)| masked != raw).unwrap_or(written);
        if from < written {
            self.file.seek(SeekFrom::End(from as i64 - written as i64))?;
        }
        self.file.write_all(&masked.as_bytes()[from..])?;
        self.open.drain(..end_of_finished(&self.open));
        Ok(())
    }
}

/// Where the part starts that more output can make a secret.
fn end_of_finished(text: &str) -> usize {
    let line = text.rfind(['\n', '\r']).map_or(0, |at| at + 1);
    let key = text.rfind("-----BEGIN ").filter(|at| {
        let key = &text[*at..];
        key.lines().next().is_some_and(|line| line.contains("PRIVATE KEY")) && !key.contains("-----END ")
    });
    let starts = key.into_iter().filter(|key| *key < line).chain([line]);
    starts.into_iter().find(|start| text.len() - start <= MOST_OPEN).unwrap_or_else(|| text.floor_char_boundary(text.len() - END_OF_LONG_LINE))
}

/// Creates a log that only the user can read, and that [`delete_old`] leaves alone while it is open here.
fn create_own(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    // Others may read and write it, but not delete it.
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 1 | 2);
    let file = options.open(path)?;
    #[cfg(unix)]
    let _ = file.try_lock();
    Ok(file)
}

/// Deletes logs of ended jobs in `dir`. A log stays while a window, this one or another, has its job in the list.
pub(super) fn delete_old(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let log = |entry: fs::DirEntry| {
        let file = entry.metadata().ok().filter(|file| file.is_file())?;
        is_name_of_log(entry.file_name().to_str()?).then_some((file.modified().ok()?, entry.path()))
    };
    let mut logs: Vec<(SystemTime, PathBuf)> = entries.flatten().filter_map(log).collect();
    logs.sort_by(|a, b| b.0.cmp(&a.0));
    let now = SystemTime::now();
    for (newer, (written, path)) in logs.iter().enumerate() {
        let age = now.duration_since(*written).unwrap_or_default();
        // 2.x does not lock the logs of its jobs, so also one too many stays for a day.
        let is_old = age > MAX_AGE || (newer >= MOST_LOGS && age > Duration::from_secs(DAY));
        if is_old && let Err(error) = delete_unused(path) {
            LOG.debug(format!("the log {} stays: {error}", display(path)));
        }
    }
}

/// `sh_1_a1b2c3.log`. The folder may be one of the user, with other files in it.
fn is_name_of_log(name: &str) -> bool {
    let Some(id) = name.strip_suffix(".log") else { return false };
    let mut parts = id.split('_');
    let word = |part: Option<&str>| part.is_some_and(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_alphanumeric()));
    matches!(parts.next(), Some("sh" | "pty")) && word(parts.next()) && word(parts.next()) && parts.next().is_none()
}

fn delete_unused(path: &Path) -> io::Result<()> {
    let mut file = File::open(path)?;
    let mut start = [0; HEADER.len()];
    file.read_exact(&mut start)?;
    if start != HEADER.as_bytes() {
        return Err(io::Error::other("it is no log of a job"));
    }
    // Windows does not delete a file that a window has open.
    #[cfg(unix)]
    file.try_lock()?;
    #[cfg(windows)]
    drop(file);
    fs::remove_file(path)
}

/// `length` bytes of the log from `start`, both counted after the header.
fn read_body(path: &Path, start: u64, length: u64) -> io::Result<Vec<u8>> {
    let mut log = BufReader::new(File::open(path)?);
    let mut header = 0;
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = log.read_until(b'\n', &mut line)?;
        header += read as u64;
        if line.ends_with(JOB_LOG_BODY_MARKER.as_bytes()) {
            break;
        }
        if read == 0 {
            // No header: everything is output.
            header = 0;
            break;
        }
    }
    log.seek(SeekFrom::Start(header.saturating_add(start)))?;
    let mut body = Vec::new();
    log.take(length).read_to_end(&mut body)?;
    Ok(body)
}

/// The output from byte `since` to where the snapshot was taken. Without a log it is what is left of the two streams.
pub fn job_output_since(snapshot: &JobSnapshot, since: u64) -> String {
    let bytes = match &snapshot.log_path {
        Some(path) => read_body(path, since, snapshot.output_bytes.saturating_sub(since)).unwrap_or_else(|error| {
            LOG.warn(format!("cannot read the job log {}: {error}", display(path)));
            Vec::new()
        }),
        None => {
            let mut kept = snapshot.stdout.as_bytes().to_vec();
            kept.extend_from_slice(snapshot.stderr.as_bytes());
            kept.split_off(usize::try_from(since).unwrap_or(usize::MAX).min(kept.len()))
        }
    };
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;

    fn log(dir: &Path, id: &str) -> JobLog {
        JobLog::create(dir, id, "deploy --token=fake-token-0123456789", "/w").unwrap()
    }

    fn body(path: &Path) -> String {
        String::from_utf8(read_body(path, 0, u64::MAX).unwrap()).unwrap()
    }

    #[test]
    fn secrets_are_masked_however_they_are_split() {
        let key = format!("-----BEGIN RSA PRIVATE KEY-----\r\n{}-----END RSA PRIVATE KEY-----\r\n", "FAKEkeyFAKEkey+/0123\r\n".repeat(40));
        let output = format!("start ü\nDB_PASSWORD=fake-secret-123\n{key}Authorization: Bearer fake-bearer-0123456789\r\ndone API_KEY=fake-secret-456");
        for size in [1, 2, 3, 7, 16, 100, 4_096] {
            let dir = TempDir::new("job-log");
            let mut log = log(dir.path(), "sh_1_abcdef");
            for part in output.chars().collect::<Vec<_>>().chunks(size) {
                log.append(&part.iter().collect::<String>()).unwrap();
            }
            let (text, whole) = (body(&log.path), fs::read_to_string(&log.path).unwrap());
            assert!(!whole.contains("fake") && !whole.contains("FAKE"), "{size}: {whole}");
            assert_eq!(text.len(), output.len(), "{size}: places in the output stay right");
            assert!(text.starts_with("start ü\nDB_PASSWORD=***") && text.contains("\r\ndone API_KEY=***"), "{size}: {text}");
        }
    }

    /// A word that only looks like the start of a key does not blank the rest of the log, and little is kept of a long line.
    #[test]
    fn little_is_looked_at_again() {
        let dir = TempDir::new("job-log");
        let mut log = log(dir.path(), "sh_1_abcdef");
        log.append("grep: const BEGIN = '-----BEGIN PRIVATE KEY-----';\n").unwrap();
        for _ in 0..1_000 {
            log.append(&format!("{}\n", "line ".repeat(10))).unwrap();
        }
        assert_eq!(log.open, "");
        log.append("the end\n").unwrap();
        assert!(body(&log.path).ends_with("line \nthe end\n"));
        for _ in 0..100 {
            log.append(&"long ".repeat(100)).unwrap();
            assert!(log.open.len() <= MOST_OPEN);
        }
    }

    #[test]
    fn old_logs_go_and_logs_in_use_stay() {
        let dir = TempDir::new("job-log");
        let days = |days: u64| SystemTime::now() - Duration::from_secs(days * DAY + 60);
        let write = |name: &str, text: &str, written: SystemTime| {
            fs::write(dir.path().join(name), text).unwrap();
            File::options().write(true).open(dir.path().join(name)).unwrap().set_modified(written).unwrap();
        };
        let old = "# command: make\n# ---\n";
        write("sh_1_aaaaaa.log", old, days(8));
        write("pty_2_aaaaaa.log", old, days(6));
        write("sh_3_notes.log", "my own notes, not of Knox", days(8));
        write("build.log", old, days(8));
        // The log of a job that a window still has in its list: the writer is gone, the keeper is not.
        let running = log(dir.path(), "sh_9_bbbbbb");
        let (path, keeper) = (running.path.clone(), running.keeper());
        drop(running);
        File::options().write(true).open(&path).unwrap().set_modified(days(30)).unwrap();
        let there = |name: &str| dir.path().join(name).exists();
        delete_old(dir.path());
        assert!(!there("sh_1_aaaaaa.log") && there("pty_2_aaaaaa.log") && there("sh_3_notes.log") && there("build.log") && path.exists());
        drop(keeper);
        // A process that another test starts at this moment still has the lock until it runs its own program.
        for _ in 0..200 {
            delete_old(dir.path());
            if !path.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!path.exists());

        for number in 0..MOST_LOGS {
            write(&format!("sh_{number}_cccccc.log"), old, days(0));
        }
        delete_old(dir.path());
        assert!(!there("pty_2_aaaaaa.log"), "the oldest of too many");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), MOST_LOGS + 2);
    }
}
