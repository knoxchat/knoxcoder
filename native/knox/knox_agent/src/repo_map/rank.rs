// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which files of a tree as large as the kernel matter most, by their names, dates and the Git log (HL-20).

use indexmap::IndexMap;
use knox_util::js;
use std::collections::{HashMap, HashSet};

/// What is known about the files besides their paths. Paths are relative to the workspace.
#[derive(Default)]
pub(super) struct Signals {
    /// Files whose path contains it come first.
    pub query: Option<String>,
    pub modified: HashMap<String, i64>,
    pub git_touched: HashSet<String>,
}

fn score(path: &str, signals: &Signals, newest: i64) -> i32 {
    let slashed = path.replace('\\', "/");
    let clean = slashed.strip_prefix("./").unwrap_or(&slashed);
    let name = clean.rsplit('/').next().unwrap_or_default();
    let age = match signals.modified.get(path) {
        Some(modified) if *modified != 0 && newest > 0 => *modified as f64 / newest as f64,
        _ => 0.0,
    };
    let query = signals.query.as_ref().map(|query| query.to_lowercase().replace('\\', "/")).filter(|query| !query.is_empty());
    let points = [
        (name == "MAINTAINERS", 100),
        (re!(r"(?i)^(Makefile|GNUmakefile|Kbuild)$").is_match(name), 80),
        (re!(r"(?i)^Kconfig").is_match(name), 80),
        (matches!(name, "meson.build" | "CMakeLists.txt" | "configure"), 40),
        (re!(r"^(mm|kernel|fs|arch|drivers|net|virt|block|crypto|init|ipc|lib|security|sound|usr|tools|scripts|include)\/").is_match(clean), 15),
        (re!(r"(?i)\.(c|h|cc|cpp|S|s|dts|dtsi|lds)$").is_match(name), 8),
        (signals.git_touched.contains(path), 45),
        (query.is_some_and(|query| clean.to_lowercase().contains(&query)), 40),
        (age > 0.9, 50),
        (age > 0.7 && age <= 0.9, 20),
        (re!(r"(?i)\.(mod\.c|o|ko|a|cmd)$").is_match(name) || re!(r"(?i)\/generated\/").is_match(clean), -80),
    ];
    points.into_iter().filter(|(applies, _)| *applies).map(|(_, points)| points).sum()
}

/// The paths with the most important one first.
pub(super) fn rank<'a>(paths: &'a [String], signals: &Signals) -> Vec<&'a str> {
    let newest = signals.modified.values().copied().max().unwrap_or_default();
    let mut ranked: Vec<(i32, &str)> = paths.iter().map(|path| (score(path, signals, newest), path.as_str())).collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| js::locale_compare(a.1, b.1)));
    ranked.into_iter().map(|(_, path)| path).collect()
}

/// How many files each folder at the top has, the fullest first.
pub(super) fn directory_map(paths: &[String]) -> String {
    let mut counts: IndexMap<String, usize> = IndexMap::new();
    for path in paths {
        let path = path.replace('\\', "/");
        let mut parts = path.split('/').filter(|part| !part.is_empty());
        let Some(first) = parts.next() else { continue };
        *counts.entry(if parts.next().is_some() { format!("{first}/") } else { "(root)".into() }).or_default() += 1;
    }
    if counts.is_empty() {
        return "## Subsystems\n(no files)\n".into();
    }
    counts.sort_by(|a, a_count, b, b_count| b_count.cmp(a_count).then_with(|| js::locale_compare(a, b)));
    let width = counts.keys().map(|folder| js::len(folder)).max().unwrap_or_default().max(8);
    let line = |(folder, count): (&String, &usize)| format!("  {folder}{}  {count:>6} files\n", " ".repeat(width - js::len(folder)));
    format!("## Subsystems ({} files)\n{}", paths.len(), counts.iter().map(line).collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| (*path).to_owned()).collect()
    }

    fn plain(path: &str) -> i32 {
        score(path, &Signals::default(), 0)
    }

    #[test]
    fn ranks_maintainers_makefile_and_kconfig_over_other_files() {
        for path in ["MAINTAINERS", "Makefile", "mm/Kconfig"] {
            assert!(plain(path) > plain("drivers/gpu/foo.c"), "{path}");
        }
    }

    #[test]
    fn prefers_files_of_the_query_and_of_recent_commits() {
        let query = Signals { query: Some("mm".into()), ..Default::default() };
        assert!(score("mm/filemap.c", &query, 0) > plain("mm/filemap.c"));
        let touched = Signals { git_touched: HashSet::from(["kernel/exit.c".to_owned()]), ..Default::default() };
        assert!(score("kernel/exit.c", &touched, 0) > plain("kernel/exit.c"));
    }

    #[test]
    fn ranks_build_output_last() {
        assert!(plain("mm/filemap.c") > plain("mm/filemap.o"));
    }

    const FILES: [&str; 7] = ["drivers/gpu/foo.c", "drivers/gpu/bar.c", "mm/filemap.c", "Makefile", "Kconfig", "MAINTAINERS", "arch/x86/entry.S"];

    #[test]
    fn puts_the_files_about_the_kernel_first() {
        assert_eq!(rank(&files(&FILES), &Signals::default())[..3], ["MAINTAINERS", "Kconfig", "Makefile"]);
    }

    #[test]
    fn counts_the_files_of_the_folders_at_the_top() {
        assert_eq!(
            directory_map(&files(&FILES)),
            "## Subsystems (7 files)\n  (root)         3 files\n  drivers/       2 files\n  arch/          1 files\n  mm/            1 files\n"
        );
        assert_eq!(directory_map(&[]), "## Subsystems\n(no files)\n");
    }
}
