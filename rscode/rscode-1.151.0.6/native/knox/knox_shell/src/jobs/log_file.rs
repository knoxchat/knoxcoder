// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The whole output of a job on disk: a short header, then the text of both streams in the order it came.

use super::{JOB_LOG_BODY_MARKER, JobSnapshot, LOG, display};
use knox_util::clock;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub(super) struct JobLog {
    pub path: PathBuf,
    file: File,
}

impl JobLog {
    /// None when the log cannot be written; the job runs without it.
    pub fn create(dir: &Path, id: &str, command: &str, cwd: &str) -> Option<Self> {
        let path = dir.join(format!("{id}.log"));
        let create = || {
            fs::create_dir_all(dir)?;
            let mut file = File::create(&path)?;
            write!(file, "# command: {command}\n# cwd: {cwd}\n# started: {}\n{JOB_LOG_BODY_MARKER}", clock::now_iso())?;
            Ok(file)
        };
        match create() {
            Ok(file) => Some(Self { path, file }),
            Err(error) => {
                let error: io::Error = error;
                LOG.warn(format!("no job log in {}: {error}", display(dir)));
                None
            }
        }
    }

    pub fn append(&mut self, text: &str) -> io::Result<()> {
        self.file.write_all(text.as_bytes())
    }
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
