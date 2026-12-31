// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `/changelog`: sorts the last commits into a changelog (`changelog.ts`). `--since=v1.0` starts after a revision, `--count=20` limits it.

use super::{Call, Output};
use async_stream::try_stream;
use futures::StreamExt;
use knox_types::ChatMessage;
use knox_util::git::{self, LogOptions};
use knox_util::js;
use knox_util::log::Logger;

const LOG: Logger = Logger("/changelog");

const COMMITS: usize = 50;
const MAX_COMMITS: usize = 200;

fn prompt(commits: &str, stat: &str) -> String {
    let stat = if stat.is_empty() { String::new() } else { format!("**File Changes Summary**:\n{stat}\n") };
    format!(
        "You are generating a changelog from git commit history. Here are the commits:

{commits}

{stat}

Generate a well-organized changelog in this format:

## Changelog

### Features
- Description of new features (reference commit hash)

### Bug Fixes
- Description of fixes (reference commit hash)

### Improvements
- Refactoring, performance, DX improvements

### Documentation
- Doc updates

### Other
- Build, CI, deps, etc.

Rules:
- Only include sections that have matching commits
- Group related commits into single entries where appropriate
- Use clear, user-facing language (not raw commit messages)
- Reference commit hashes in parentheses
- Sort entries by importance within each section

Output ONLY the changelog in markdown."
    )
}

pub fn run(call: Call) -> Output {
    try_stream! {
        let Some(dir) = call.first_folder().await? else {
            yield "No workspace directory found.".to_string();
            return;
        };
        let range = re!(r"--since=(\S+)").captures(&call.input).map(|found| format!("{}..HEAD", &found[1]));
        let count = re!(r"--count=(\d+)").captures(&call.input).map_or(COMMITS, |found| found[1].parse().unwrap_or(MAX_COMMITS).min(MAX_COMMITS));
        let options = LogOptions { range: range.as_deref(), count: range.is_none().then_some(count), without_merges: true, ..LogOptions::default() };
        let commits = match git::log(&dir, "%h %s (%an, %ar)", options).await {
            Ok(commits) => commits,
            Err(error) => {
                LOG.debug(error);
                yield "Failed to read git log. Make sure you're in a git repository.".to_string();
                return;
            }
        };
        if js::trim(&commits).is_empty() {
            yield "No commits found in the specified range.".to_string();
            return;
        }
        let stat = match &range {
            // The changelog can do without it.
            Some(range) => git::diff_range(&dir, range, true).await.inspect_err(|error| LOG.debug(error)).unwrap_or_default(),
            None => String::new(),
        };
        let mut answer = call.ask(vec![ChatMessage::user(prompt(&commits, &stat))]).await?;
        while let Some(chunk) = answer.next().await.transpose()? {
            yield chunk;
        }
    }
    .boxed()
}
