// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `/pr`: describes a pull request from the commits of the branch (`pr.ts`). `--base=main` names the branch to compare with.

use super::{Call, Output};
use async_stream::try_stream;
use futures::StreamExt;
use knox_types::ChatMessage;
use knox_util::git::{self, LogOptions};
use knox_util::js;
use knox_util::log::Logger;

const LOG: Logger = Logger("/pr");

const MAX_DIFF_CHARS: usize = 15_000;

struct Changes {
    branch: String,
    base: String,
    commits: String,
    stat: String,
    diff: String,
}

fn prompt(Changes { branch, base, commits, stat, diff }: &Changes) -> String {
    let or = |text: &str, none: &str| if text.is_empty() { none.to_string() } else { text.to_string() };
    let (commits, stat) = (or(commits, "(no commit log available)"), or(stat, "(not available)"));
    let diff = if js::len(diff) > MAX_DIFF_CHARS { format!("{}\n\n... (diff truncated)", js::truncate(diff, MAX_DIFF_CHARS)) } else { diff.clone() };
    format!(
        "You are generating a Pull Request description. Here is the context:

**Branch**: `{branch}` → `{base}`

**Commits**:
{commits}

**Diff Stats**:
{stat}

**Full Diff**:
{diff}

Generate a well-structured PR description in markdown with these sections:
## Title
A concise PR title (one line).

## Summary
2-3 sentences summarizing the overall purpose of this PR.

## Changes
A categorized bullet list of changes grouped by type:
- **Features**: New functionality added
- **Fixes**: Bug fixes
- **Refactoring**: Code improvements
- **Other**: Documentation, tests, config, etc.

Only include categories that have changes.

## Testing
Suggest what should be tested for this PR.

Output ONLY the PR description in markdown."
    )
}

pub fn run(call: Call) -> Output {
    try_stream! {
        let Some(dir) = call.first_folder().await? else {
            yield "No workspace directory found.".to_string();
            return;
        };
        let branch = git::branch(&dir).await;
        let base = re!(r"--base=(\S+)").captures(&call.input).map_or("main".to_string(), |found| found[1].to_string());

        // Where the branch is only known from the remote.
        let mut compared = base.clone();
        let mut diff = git::diff_range(&dir, &format!("{base}...HEAD"), false).await;
        if diff.is_err() {
            compared = format!("origin/{base}");
            diff = git::diff_range(&dir, &format!("{compared}...HEAD"), false).await;
        }
        let diff = match diff {
            Ok(diff) => diff,
            Err(error) => {
                LOG.debug(error);
                yield format!("Could not compute diff against `{base}`. Make sure the base branch exists.");
                return;
            }
        };
        if js::trim(&diff).is_empty() {
            yield format!("No changes found between `{base}` and current branch `{branch}`.");
            return;
        }
        // The description can do without these two.
        let range = format!("{compared}..HEAD");
        let commits = git::log(&dir, "%h %s", LogOptions { range: Some(&range), without_merges: true, ..LogOptions::default() }).await;
        let commits = commits.map(|commits| if commits.is_empty() { commits } else { commits + "\n" });
        let stat = git::diff_range(&dir, &format!("{compared}...HEAD"), true).await;
        let [commits, stat] = [commits, stat].map(|text| text.inspect_err(|error| LOG.debug(error)).unwrap_or_default());

        let mut answer = call.ask(vec![ChatMessage::user(prompt(&Changes { branch, base, commits, stat, diff }))]).await?;
        while let Some(chunk) = answer.next().await.transpose()? {
            yield chunk;
        }
    }
    .boxed()
}
