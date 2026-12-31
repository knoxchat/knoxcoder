// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What became of the files that subagents changed in their own worktrees (K-025).

use knox_util::js;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeStatus {
    Applied,
    Conflict,
    NoChanges,
    Skipped,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubagentMerge {
    pub status: MergeStatus,
    /// `Child 2`, when the output has a heading for each.
    pub label: String,
    pub files: Vec<String>,
    /// Where a patch with conflicts was kept.
    pub patch_path: Option<String>,
}

pub fn parse_merges(output: &str) -> Vec<SubagentMerge> {
    let mut merges = Vec::new();
    let mut label = String::new();
    for line in output.split('\n') {
        if let Some(heading) = line.strip_prefix("### ").filter(|heading| !heading.is_empty()) {
            label = js::trim(heading).into();
        }
        let Some(merge) = line.strip_prefix("Merge: ") else { continue };
        let status = [
            ("applied", MergeStatus::Applied),
            ("CONFLICT", MergeStatus::Conflict),
            ("child made no", MergeStatus::NoChanges),
            ("skipped", MergeStatus::Skipped),
        ];
        let status = status.iter().find(|(start, _)| merge.starts_with(start)).map_or(MergeStatus::Error, |(_, status)| *status);
        let files = re!(r"\(([^()]*)\)").captures(merge).map(|found| found.extract::<1>().1[0]).unwrap_or_default();
        let files = files.split(',').map(js::trim).filter(|file| !file.is_empty() && *file != "none").map(Into::into).collect();
        let patch_path = re!(r"Patch kept at (\S+?)\.(?:\s|$)").captures(merge).map(|found| found[1].to_string());
        merges.push(SubagentMerge { status, label: std::mem::take(&mut label), files, patch_path });
    }
    merges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_of_children() {
        let output = "### Child 1\n## Subagent (general)\nMerge: applied to workspace (a.ts, b.ts).\n\n\
            ### Child 2\nMerge: CONFLICT — patch not applied (a.ts). Patch kept at /tmp/x/two-ab12.patch. Reason:\nerror: patch failed\n\n\
            ### Child 3\nMerge: child made no file changes.";
        let merges = parse_merges(output);
        assert_eq!(
            merges.iter().map(|merge| (merge.label.as_str(), merge.status)).collect::<Vec<_>>(),
            [("Child 1", MergeStatus::Applied), ("Child 2", MergeStatus::Conflict), ("Child 3", MergeStatus::NoChanges)]
        );
        assert_eq!(merges[0].files, ["a.ts", "b.ts"]);
        assert_eq!(merges[1].patch_path.as_deref(), Some("/tmp/x/two-ab12.patch"));
        assert_eq!(parse_merges("## Subagent (explore)\nok"), []);
    }
}
