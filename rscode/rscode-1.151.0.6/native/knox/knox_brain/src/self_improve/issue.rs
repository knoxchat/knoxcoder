// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-44: the draft of an issue on GitHub from what went wrong again and again. It is kept in a file; nothing is sent here.

use crate::recipes::self_review::Finding;
use indexmap::IndexSet;
use knox_util::js;
use knox_util::redact::redact_secrets;
use regex::{NoExpand, Regex, RegexBuilder};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const MAX_TITLE: usize = 120;
const MAX_EVIDENCE: usize = 1200;

/// A part of a log, the summary of a checkpoint and so on.
#[derive(Clone, Copy, Debug)]
pub struct Evidence<'a> {
    pub label: &'a str,
    pub text: &'a str,
    pub checkpoint_id: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Report<'a> {
    pub findings: &'a [Finding],
    pub evidence: &'a [Evidence<'a>],
    pub suspected_files: &'a [String],
    pub folders: Folders<'a>,
    /// Without it, the first finding is the title.
    pub title: Option<&'a str>,
    /// The steps to reproduce it.
    pub steps: &'a [String],
}

/// The folders that no draft may name.
#[derive(Clone, Copy, Debug, Default)]
pub struct Folders<'a> {
    /// Becomes `<repo>`.
    pub workspace: Option<&'a str>,
    /// Becomes `~`, as the home of any user does.
    pub home: Option<&'a str>,
}

/// A text that may leave the machine: without secrets, and without the names of folders and users (`scrubForSharing`).
pub fn scrub(text: &str, folders: Folders<'_>) -> String {
    static HOMES: LazyLock<[Regex; 2]> = LazyLock::new(|| [js::regex(r#"/(?:Users|home)/[^/\s"'`]+"#), js::regex(r#"[A-Za-z]:\\Users\\[^\\\s"'`]+"#)]);
    let mut text = redact_secrets(text).into_owned();
    for (folder, name) in [(folders.workspace, "<repo>"), (folders.home, "~")] {
        let Some(folder) = folder.filter(|folder| js::len(folder) > 1) else { continue };
        for spelling in IndexSet::from([folder.to_owned(), folder.replace('\\', "/"), folder.replace('/', "\\")]) {
            #[expect(clippy::expect_used, reason = "an escaped text is a pattern")]
            let pattern = RegexBuilder::new(&regex::escape(&spelling)).case_insensitive(true).size_limit(1 << 26).build().expect("a pattern");
            text = pattern.replace_all(&text, NoExpand(name)).into_owned();
        }
    }
    HOMES.iter().fold(text, |text, home| home.replace_all(&text, "~").into_owned())
}

/// Only [`Draft::new`] makes one, so all that a draft holds went through [`scrub`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    id: String,
    title: String,
    body: String,
    files: Vec<String>,
    created_at: String,
}

fn id_of(title: &str, body: &str) -> String {
    let hash = title.chars().chain(['\n']).chain(body.chars()).fold(7u32, |hash, c| {
        // 2.x counted the first half of a character above U+FFFF.
        let unit = c.encode_utf16(&mut [0; 2])[0];
        hash.wrapping_mul(31).wrapping_add(u32::from(unit))
    });
    format!("{hash:08x}")
}

impl Draft {
    pub fn new(report: &Report<'_>, now_ms: i64) -> Self {
        let clean = |text: &str| scrub(text, report.folders);
        let found = report.findings.first().map(|top| format!("Repeated {}: {}", top.kind.as_str().replacen('_', " ", 1), top.signature));
        let title = clean(report.title.or(found.as_deref()).unwrap_or("Issue report"));
        let title = js::truncate(&title, MAX_TITLE).to_owned();

        let mut body = vec!["## Summary".to_owned(), String::new()];
        body.extend(report.findings.iter().map(|found| format!("- {} ({}, seen {}x)", clean(&found.signature), found.kind, found.count)));
        if report.findings.is_empty() {
            body.push("_No repeated findings recorded._".into());
        }

        body.extend(["".into(), "## Steps to reproduce".into(), "".into()]);
        body.extend(report.steps.iter().enumerate().map(|(n, step)| format!("{}. {}", n + 1, clean(step))));
        if report.steps.is_empty() {
            body.push("1. _Not recorded. Please fill in before submitting._".into());
        }

        body.extend(["".into(), "## Evidence".into(), "".into()]);
        for Evidence { label, text, checkpoint_id } in report.evidence {
            let checkpoint = checkpoint_id.filter(|id| !id.is_empty()).map_or_else(String::new, |id| format!(" (checkpoint {})", js::truncate(id, 12)));
            let text = js::truncate(&clean(text), MAX_EVIDENCE).to_owned();
            body.extend([format!("**{}**{checkpoint}", clean(label)), "".into(), "```".into(), text, "```".into(), "".into()]);
        }
        if report.evidence.is_empty() {
            body.push("_None attached._".into());
        }

        body.extend(["## Suspected files".into(), "".into()]);
        let files: IndexSet<_> = report.suspected_files.iter().map(|file| clean(file)).collect();
        body.extend(files.iter().map(|file| format!("- `{file}`")));
        if files.is_empty() {
            body.push("_Unknown._".into());
        }

        let body = body.join("\n");
        Self { id: id_of(&title, &body), title, body, files: files.into_iter().collect(), created_at: js::iso_string(now_ms) }
    }

    /// The same for the same title and text.
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn body(&self) -> &str {
        &self.body
    }

    pub fn suspected_files(&self) -> &[String] {
        &self.files
    }

    pub fn created_at(&self) -> &str {
        &self.created_at
    }

    /// Exactly what would leave the machine, for the user to read before the yes.
    pub fn preview(&self) -> String {
        format!(
            "This will be shared (review before approving):\n\nTitle: {}\nSize: {} characters, {} file path(s)\n\n{}",
            self.title,
            js::len(&self.body),
            self.files.len(),
            self.body
        )
    }

    pub fn save(&self, folder: &Path) -> io::Result<PathBuf> {
        std::fs::create_dir_all(folder)?;
        let path = folder.join(format!("issue-{}.md", self.id));
        knox_util::atomic::write(&path, format!("# {}\n\n{}\n", self.title, self.body))?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::self_review::Kind;
    use knox_util::testing::TempDir;

    const FOLDERS: Folders<'static> = Folders { workspace: Some("/Users/alice/work/proj"), home: Some("/Users/alice") };

    fn draft() -> Draft {
        let finding = Finding { kind: Kind::BuildFail, signature: "cannot find module <q>".into(), count: 4, recipe_ids: IndexSet::new() };
        let log = "error at /Users/alice/work/proj/src/a.ts, cfg /Users/alice/.ssh/config\nOPENAI_API_KEY=sk-abcdefghijklmnopqrstuvwxyz123456";
        let report = Report {
            findings: &[finding],
            evidence: &[Evidence { label: "build log", text: log, checkpoint_id: Some("cp-1234567890abcdef") }],
            suspected_files: &["/Users/alice/work/proj/src/a.ts".into(), "/Users/alice/.knoxcoder/x.json".into()],
            folders: FOLDERS,
            title: None,
            steps: &["cd /Users/alice/work/proj".into(), "run build".into()],
        };
        Draft::new(&report, 1_791_849_600_000)
    }

    #[test]
    fn a_draft_has_no_secret_and_no_folder_of_the_user() {
        let draft = draft();
        assert_eq!(draft.title(), "Repeated build fail: cannot find module <q>");
        assert_eq!(draft.suspected_files(), ["<repo>/src/a.ts", "~/.knoxcoder/x.json"]);
        assert_eq!(draft.created_at(), "2026-10-13T00:00:00.000Z");
        let body = draft.body();
        assert!(!body.contains("sk-abcdefghijklmnopqrstuvwxyz123456") && !body.contains("alice") && !body.contains("/Users/"), "{body}");
        assert!(body.starts_with("## Summary\n\n- cannot find module <q> (build_fail, seen 4x)\n\n## Steps to reproduce\n\n1. cd <repo>\n2. run build\n\n"));
        assert!(body.contains("**build log** (checkpoint cp-123456789)\n\n```\nerror at <repo>/src/a.ts, cfg ~/.ssh/config\n"));
        assert!(body.ends_with("\n```\n\n## Suspected files\n\n- `<repo>/src/a.ts`\n- `~/.knoxcoder/x.json`"));
    }

    #[test]
    fn folders_in_any_spelling() {
        for (text, clean) in [
            ("C:\\Users\\Bob\\proj\\a.ts", "~\\proj\\a.ts"),
            ("/home/bob/x and /Users/Carol", "~/x and ~"),
            ("/USERS/ALICE/WORK/PROJ/a.ts", "<repo>/a.ts"),
            ("\\Users\\alice\\work\\proj\\a.ts", "<repo>\\a.ts"),
            ("/srv/alice", "/srv/alice"),
        ] {
            assert_eq!(scrub(text, FOLDERS), clean);
        }
        let windows = Folders { workspace: Some("D:\\work\\$1"), home: None };
        assert_eq!(scrub("d:/work/$1/a.ts, D:\\WORK\\$1\\b.ts", windows), "<repo>/a.ts, <repo>\\b.ts");
    }

    #[test]
    fn the_preview_is_what_is_shared() {
        let draft = draft();
        let preview = draft.preview();
        assert!(preview.contains(&format!("\n\nTitle: {}\n", draft.title())) && preview.ends_with(draft.body()));
        let folder = TempDir::new("issue");
        let path = draft.save(&folder.path().join("drafts")).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("# {}\n\n{}\n", draft.title(), draft.body()));
        assert_eq!(path.file_name().unwrap().to_str().unwrap(), format!("issue-{}.md", draft.id()));
    }

    #[test]
    fn a_draft_of_nothing() {
        let draft = Draft::new(&Report::default(), 0);
        assert_eq!(draft.title(), "Issue report");
        assert_eq!(
            draft.body(),
            "## Summary\n\n_No repeated findings recorded._\n\n## Steps to reproduce\n\n1. _Not recorded. Please fill in before submitting._\n\n\
             ## Evidence\n\n_None attached._\n## Suspected files\n\n_Unknown._"
        );
    }

    #[test]
    fn the_same_text_has_the_same_id() {
        assert_eq!(draft().id(), draft().id());
        // (7 * 31 + 10) * 31 + 'a', and the first half of the emoji.
        assert_eq!((id_of("", "a"), id_of("", "😀")), (format!("{:08x}", 227 * 31 + 97), format!("{:08x}", 227 * 31 + 0xd83d)));
    }
}
