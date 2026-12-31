// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The last lines of QEMU, pseudo terminals and serial consoles (HL-45, `context/serialContext.ts`), with the kernel oops in them.

use knox_shell::build::oops::{format_oops, parse_oops};
use knox_shell::jobs::JobSnapshot;
use knox_util::js;

pub(super) const TITLE: &str = "Serial / dmesg";
const TAIL_LINES: usize = 80;
const MAX_JOBS: usize = 4;

fn is_serial(job: &JobSnapshot) -> bool {
    job.stdin || re!(r"(?i)qemu-system-[\w-]+|builtin_qemu|\bpty\b|-serial\b|dmesg|kgdb|gdbstub").is_match(&job.command)
}

fn tail(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.trim_end_matches(js::is_space).split('\n').collect();
    let count = lines.len();
    // Only the end of a line belongs to its break, so the last one keeps a lone `\r`.
    let line = |(index, line): (usize, &&str)| if index + 1 < count { line.strip_suffix('\r').unwrap_or(line).to_string() } else { line.to_string() };
    lines.iter().enumerate().skip(count.saturating_sub(max_lines)).map(line).collect::<Vec<_>>().join("\n")
}

/// `formatSerialContext`; `None` when no job talks to a console.
pub fn format(jobs: &[JobSnapshot]) -> Option<String> {
    let mut lines = vec![format!("## {TITLE}")];
    for job in jobs.iter().filter(|job| is_serial(job)).take(MAX_JOBS) {
        let output: Vec<&str> = [&*job.stdout, &*job.stderr].into_iter().filter(|text| !text.is_empty()).collect();
        let output = output.join("\n");
        let tail = tail(&output, TAIL_LINES);
        lines.extend([
            format!("### Job {} ({})", job.id, job.status.name()),
            job.command.clone(),
            job.log_path.as_ref().map(|path| format!("Full log: {}", path.display())).unwrap_or_default(),
            parse_oops(&output).map(|oops| format_oops(&oops)).unwrap_or_default(),
            if tail.is_empty() { "(empty)".into() } else { tail },
        ]);
    }
    if lines.len() == 1 {
        return None;
    }
    // Of several empty lines one stays.
    lines.dedup_by(|line, before| line.is_empty() && before.is_empty());
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::fixture;
    use knox_types::protocol::jobs::JobStatus;
    use serde_json::Value;

    fn job(job: &Value) -> JobSnapshot {
        let text = |key: &str| job[key].as_str().unwrap_or_default();
        JobSnapshot {
            id: text("id").into(),
            command: text("command").into(),
            cwd: String::new(),
            started_at: 0,
            ended_at: None,
            stdout: text("stdout").into(),
            stderr: text("stderr").into(),
            exit_code: None,
            status: match text("status") {
                "running" => JobStatus::Running,
                "exited" => JobStatus::Exited,
                _ => JobStatus::Killed,
            },
            truncated: false,
            log_path: job["logPath"].as_str().map(Into::into),
            output_bytes: 0,
            stdin: job["stdin"].as_bool().unwrap_or_default(),
            pty_native: false,
        }
    }

    #[test]
    fn texts_are_those_of_2_x() {
        let cases = fixture::<Value>("context_cards.json");
        for case in cases["serial"].as_array().unwrap() {
            let jobs: Vec<JobSnapshot> = case["jobs"].as_array().unwrap().iter().map(job).collect();
            assert_eq!(format(&jobs).unwrap_or_default(), case["text"].as_str().unwrap());
        }
    }

    #[test]
    fn a_tail_is_the_last_lines() {
        assert_eq!(tail("a\nb\nc\nd", 2), "c\nd");
        assert_eq!(tail("a\r\nb\r\n\n", 5), "a\nb");
    }
}
