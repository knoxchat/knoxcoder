// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-45: hands a draft to the `gh` of the user. It is off by default, and each draft needs a yes of its own.

use super::issue::Draft;
use async_trait::async_trait;
use knox_util::js;
use regex::Regex;
use std::fmt;
use std::sync::LazyLock;

#[derive(Clone, Debug, Default)]
pub struct Output {
    /// 127 when `gh` could not be started.
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Starts `gh` with these arguments, without a shell, for at most a minute, and gives it `input`.
#[async_trait]
pub trait Runner: Send + Sync {
    async fn run(&self, args: &[&str], input: &str) -> Output;
}

#[derive(Clone, Copy, Debug)]
pub enum Kind<'a> {
    Issue,
    /// From a branch that the remote has.
    PullRequest {
        head: &'a str,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    /// The setting `selfImprove.enabled`, and that the user wants `gh` to be used.
    pub is_enabled: bool,
    /// That the user has read [`Draft::preview`] of this draft and said yes.
    pub is_confirmed: bool,
    pub kind: Kind<'a>,
    /// `owner/name`; without it `gh` takes the repository of the folder.
    pub repo: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    Disabled,
    NotConfirmed,
    InvalidRepo,
    InvalidHead,
    NoGh,
    Failed(String),
}

impl Refusal {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::NotConfirmed => "not_confirmed",
            Self::InvalidRepo | Self::InvalidHead => "invalid",
            Self::NoGh => "gh_missing",
            Self::Failed(_) => "gh_failed",
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Disabled => "gh hand-off is off",
            Self::NotConfirmed => "user confirmation required for each submission",
            Self::InvalidRepo => "invalid repo name",
            Self::InvalidHead => "a valid head branch is required for a PR",
            Self::NoGh => "`gh` is not installed or not on PATH",
            Self::Failed(message) => message,
        })
    }
}

impl std::error::Error for Refusal {}

pub async fn is_available(runner: &dyn Runner) -> bool {
    runner.run(&["--version"], "").await.code == 0
}

/// Opens the issue or the pull request, and returns its address.
pub async fn submit(draft: &Draft, request: &Request<'_>, runner: &dyn Runner) -> Result<String, Refusal> {
    static REPO: LazyLock<Regex> = LazyLock::new(|| js::regex(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$"));
    static BRANCH: LazyLock<Regex> = LazyLock::new(|| js::regex(r"^[A-Za-z0-9._/][A-Za-z0-9._/-]*$"));
    if !request.is_enabled {
        return Err(Refusal::Disabled);
    }
    if !request.is_confirmed {
        return Err(Refusal::NotConfirmed);
    }
    if request.repo.is_some_and(|repo| !REPO.is_match(repo)) {
        return Err(Refusal::InvalidRepo);
    }
    // The text goes in through a pipe, so nothing of it is read as a flag, and no copy of it stays on the disk.
    let mut args = match request.kind {
        Kind::Issue => vec!["issue", "create", "--title", draft.title(), "--body-file", "-"],
        Kind::PullRequest { head } if BRANCH.is_match(head) => vec!["pr", "create", "--title", draft.title(), "--body-file", "-", "--head", head],
        Kind::PullRequest { .. } => return Err(Refusal::InvalidHead),
    };
    args.extend(request.repo.iter().flat_map(|repo| ["--repo", *repo]));
    if !is_available(runner).await {
        return Err(Refusal::NoGh);
    }
    let Output { code, stdout, stderr } = runner.run(&args, draft.body()).await;
    if code != 0 {
        let message = js::truncate(js::trim(&stderr), 300);
        return Err(Refusal::Failed(if message.is_empty() { format!("gh exited {code}") } else { message.into() }));
    }
    Ok(js::trim(&stdout).rsplit('\n').next().unwrap_or_default().into())
}

#[cfg(test)]
mod tests {
    use super::super::issue::{Draft, Report};
    use super::*;
    use parking_lot::Mutex;

    /// Answers `--version` with the first code and all else with the second.
    #[derive(Default)]
    struct Gh {
        codes: (i32, i32),
        stdout: &'static str,
        stderr: &'static str,
        calls: Mutex<Vec<(Vec<String>, String)>>,
    }

    #[async_trait]
    impl Runner for Gh {
        async fn run(&self, args: &[&str], input: &str) -> Output {
            self.calls.lock().push((args.iter().map(|arg| (*arg).to_owned()).collect(), input.into()));
            let code = if args == ["--version"] { self.codes.0 } else { self.codes.1 };
            Output { code, stdout: self.stdout.into(), stderr: self.stderr.into() }
        }
    }

    const YES: Request<'static> = Request { is_enabled: true, is_confirmed: true, kind: Kind::Issue, repo: None };

    fn draft() -> Draft {
        Draft::new(&Report { title: Some("--web"), ..Report::default() }, 0)
    }

    #[tokio::test]
    async fn nothing_starts_without_a_yes() {
        let gh = Gh::default();
        for (request, refusal) in [
            (Request { is_enabled: false, ..YES }, Refusal::Disabled),
            (Request { is_confirmed: false, ..YES }, Refusal::NotConfirmed),
            (Request { kind: Kind::PullRequest { head: "" }, ..YES }, Refusal::InvalidHead),
            (Request { kind: Kind::PullRequest { head: "--web" }, ..YES }, Refusal::InvalidHead),
            (Request { repo: Some("--evil"), ..YES }, Refusal::InvalidRepo),
        ] {
            assert_eq!(submit(&draft(), &request, &gh).await, Err(refusal));
        }
        assert!(gh.calls.lock().is_empty());
    }

    #[tokio::test]
    async fn an_issue_after_a_yes() {
        let gh = Gh { stdout: "Creating issue in o/r\nhttps://github.com/o/r/issues/7\n", ..Gh::default() };
        assert_eq!(submit(&draft(), &Request { repo: Some("o/r"), ..YES }, &gh).await.unwrap(), "https://github.com/o/r/issues/7");
        submit(&draft(), &Request { kind: Kind::PullRequest { head: "fix/a" }, ..YES }, &gh).await.unwrap();
        let calls = gh.calls.lock();
        assert_eq!(calls[0], (vec!["--version".to_owned()], String::new()));
        assert_eq!(calls[1].0, ["issue", "create", "--title", "--web", "--body-file", "-", "--repo", "o/r"]);
        assert_eq!(calls[1].1, draft().body());
        assert_eq!(calls[3].0, ["pr", "create", "--title", "--web", "--body-file", "-", "--head", "fix/a"]);
    }

    #[tokio::test]
    async fn a_gh_that_is_missing_or_fails() {
        let missing = Gh { codes: (127, 0), ..Gh::default() };
        assert!(!is_available(&missing).await);
        assert_eq!(submit(&draft(), &YES, &missing).await.unwrap_err().code(), "gh_missing");
        let failing = |stderr| Gh { codes: (0, 1), stderr, ..Gh::default() };
        assert_eq!(submit(&draft(), &YES, &failing(" boom\n")).await, Err(Refusal::Failed("boom".into())));
        assert_eq!(submit(&draft(), &YES, &failing("")).await.unwrap_err().to_string(), "gh exited 1");
    }
}
