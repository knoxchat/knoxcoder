// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The trees of the folder and repository map tools.

use knox_util::js;
use serde_json::{Map, Value};

use super::ansi::{Color, Painted, Style};
use crate::state::ToolOutputItem;

/// Lines of a tree on a card that is not open.
pub const PREVIEW_LINES: usize = 24;

const CONNECTORS: [char; 4] = ['│', '├', '└', '─'];

/// The first lines, and how many there are after them.
pub fn preview(plain: &str) -> (&str, usize) {
    let end = plain.match_indices('\n').nth(PREVIEW_LINES - 1).map_or(plain.len(), |(at, _)| at);
    (&plain[..end], plain[end..].matches('\n').count())
}

fn file_color(name: &str) -> Color {
    let lower = name.to_lowercase();
    if lower.contains("config") || lower.contains("rc") || matches!(lower.as_str(), "package.json" | ".gitignore" | ".env") {
        return Color::GRAY;
    }
    match lower.rsplit('.').next().unwrap_or_default() {
        "ts" | "tsx" => Color::CYAN,
        "js" | "jsx" | "mjs" | "cjs" => Color::YELLOW,
        "json" | "py" | "pyi" => Color::GREEN,
        "css" | "scss" | "sass" | "less" => Color::MAGENTA,
        "html" | "htm" | "rs" | "toml" => Color::RED,
        _ => Color::Foreground,
    }
}

/// A tree in colours. A list of paths becomes a tree first.
pub fn paint(content: &str) -> Painted {
    let is_heading = |line: &str| ["Below is a repository map", "For each file", "this map contains"].iter().any(|start| js::trim(line).starts_with(start));
    let lines: Vec<_> = content.split('\n').filter(|line| !js::trim(line).is_empty() && !is_heading(line)).collect();
    let mut painted = Painted::default();
    if lines.iter().any(|line| line.contains("├──") || line.contains("└──")) {
        for (at, line) in lines.iter().enumerate() {
            painted.push(if at == 0 { "" } else { "\n" }, Style::default());
            paint_line(&mut painted, line);
        }
    } else {
        let mut root = Folder::default();
        lines.iter().for_each(|line| root.add(js::trim(line)));
        root.paint(&mut painted, "");
    }
    painted
}

fn paint_line(painted: &mut Painted, line: &str) {
    let name_at = line.find(|c: char| !CONNECTORS.contains(&c) && !js::is_space(c)).unwrap_or(line.len());
    let (connectors, rest) = line.split_at(name_at);
    painted.push(connectors, Color::GRAY);
    // A size or count in brackets at the end, and the state in Git.
    let details_at = re!(r"(?:\s+\[[MAD?]\]|\s+\([^)]+\))*\s*$").find(rest).map_or(rest.len(), |found| found.start());
    let (name, details) = rest.split_at(details_at);
    if name.ends_with('/') {
        painted.push(name, Style { bold: true, ..Color::BLUE.into() });
    } else if name.contains('.') {
        painted.push(name, file_color(name));
    } else {
        painted.push(name, Style::default());
    }
    for part in details.split_inclusive(js::is_space) {
        let style = match js::trim(part) {
            "[M]" => Color::YELLOW.into(),
            "[A]" => Color::GREEN.into(),
            "[D]" => Color::RED.into(),
            "[?]" => Color::GRAY.into(),
            _ => Style { dim: true, ..Style::default() },
        };
        painted.push(part, style);
    }
}

/// `None` = a file.
#[derive(Default)]
struct Folder(Vec<(String, Option<Folder>)>);

impl Folder {
    fn add(&mut self, path: &str) {
        let Some((name, rest)) = path.trim_start_matches('/').split_once('/').map(|(name, rest)| (name, rest.trim_start_matches('/'))) else {
            if !path.is_empty() && self.0.iter().all(|(name, _)| name != path) {
                self.0.push((path.into(), None));
            }
            return;
        };
        if rest.is_empty() {
            return self.add(name);
        }
        let at = self.0.iter().position(|(other, _)| other == name).unwrap_or_else(|| {
            self.0.push((name.into(), None));
            self.0.len() - 1
        });
        self.0[at].1.get_or_insert_default().add(rest);
    }

    /// Folders first, both by name.
    fn paint(mut self, painted: &mut Painted, prefix: &str) {
        self.0.sort_by(|(a, a_children), (b, b_children)| a_children.is_none().cmp(&b_children.is_none()).then_with(|| js::locale_compare(a, b)));
        let last = self.0.len().saturating_sub(1);
        for (at, (name, children)) in self.0.into_iter().enumerate() {
            painted.push(if painted.text.is_empty() { "" } else { "\n" }, Style::default());
            painted.push(prefix, Color::GRAY);
            painted.push(if at == last { "└── " } else { "├── " }, Color::GRAY);
            match children {
                None => painted.push(&name, file_color(&name)),
                Some(children) => {
                    painted.push(&format!("{name}/"), Color::BLUE);
                    children.paint(painted, &format!("{prefix}{}", if at == last { "    " } else { "│   " }));
                }
            }
        }
    }
}

/// The analysis of a folder in colours.
pub fn paint_summary(summary: &str) -> Painted {
    let mut painted = Painted::default();
    for (at, line) in summary.split('\n').enumerate() {
        painted.push(if at == 0 { "" } else { "\n" }, Style::default());
        if line.contains("══") {
            painted.push(line, Color::CYAN);
            continue;
        }
        let icon = re!(r"^(?:📁|📊|📂|💾|📏|🔢|📈|📋|📦|🕐|🔍|⚠️)").find(line).map_or(0, |icon| icon.end());
        painted.push(&line[..icon], Color::YELLOW);
        let mut end = icon;
        while let Some(found) =
            re!(r"(Path: )(.+)$|(\(\d+\.\d+%\))|(\d+)(?: files| folders| directories| B| KB| MB| GB|%|\))|(\.\w+):|(█+)").captures_at(line, end)
        {
            let part = |index| found.get(index);
            let (part, style) = match (part(2), part(3), part(4), part(5), part(6)) {
                (Some(path), ..) => (path, Color::BLUE.into()),
                (_, Some(percent), ..) => (percent, Style { dim: true, ..Style::default() }),
                (_, _, Some(number), ..) => (number, Color::GREEN.into()),
                (_, _, _, Some(extension), _) => (extension, Color::CYAN.into()),
                (_, _, _, _, Some(bar)) => (bar, Color::GREEN.into()),
                _ => break,
            };
            painted.push(&line[end..part.start()], Style::default());
            painted.push(part.as_str(), style);
            end = part.end();
        }
        painted.push(&line[end..], Style::default());
    }
    painted
}

/// What the folder tool returned.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FolderOutput<'a> {
    pub summary: &'a str,
    pub notice: &'a str,
    pub tree: &'a str,
}

fn find<'a>(items: &'a [ToolOutputItem], in_name: &str, in_description: &str) -> Option<&'a str> {
    let contains = |text: &Option<String>, part: &str| !part.is_empty() && text.as_ref().is_some_and(|text| text.contains(part));
    let item = items.iter().find(|item| contains(&item.name, in_name) || contains(&item.description, in_description))?;
    Some(item.content.as_str()).filter(|content| !content.is_empty())
}

pub fn folder_output(items: &[ToolOutputItem]) -> FolderOutput<'_> {
    let summary = find(items, "Summary", "Analysis").unwrap_or_default();
    let tree = find(items, "Structure", "Structure").unwrap_or_default();
    let is_analysis = summary.contains("Directory Analysis Summary") || tree.contains("├──") || tree.contains("└──");
    let tree = if is_analysis { tree } else { find(items, "directory", "directory").unwrap_or(tree) };
    FolderOutput { summary, notice: find(items, "Notice", "").unwrap_or_default(), tree }
}

pub fn repo_map(items: &[ToolOutputItem]) -> &str {
    find(items, "repo", "repo").or_else(|| find(items, "", "structure")).or(items.first().map(|item| item.content.as_str())).unwrap_or_default()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub files: usize,
    pub folders: usize,
    pub size: Option<String>,
}

/// The numbers of a tree: from the summary, or counted.
pub fn stats(tree: &str, summary: &str) -> Stats {
    let number = |found: Option<regex::Captures>| found.and_then(|found| found[1].parse().ok());
    let files = number(re!(r"Total Files:\s*(\d+)").captures(summary));
    let folders = number(re!(r"Total Directories:\s*(\d+)").captures(summary));
    if files.is_some() || folders.is_some() {
        let size = re!(r"Total Size:\s*([\d.]+\s*[BKMG]B?)").captures(summary).map(|found| found[1].to_string());
        return Stats { files: files.unwrap_or(0), folders: folders.unwrap_or(0), size };
    }
    let (folders, files): (Vec<_>, Vec<_>) =
        tree.split('\n').filter(|line| !js::trim(line).is_empty()).partition(|line| line.ends_with('/') || !line.contains(['.', '└', '├']));
    Stats { files: files.len(), folders: folders.len(), size: None }
}

/// The filters of a call of the folder tool.
pub fn filter_badges(args: &Map<String, Value>) -> Vec<String> {
    let mut badges = Vec::new();
    if let Some(Value::Array(types)) = args.get("fileTypes")
        && !types.is_empty()
    {
        badges.push(types.iter().map(|kind| kind.as_str().map_or_else(|| kind.to_string(), Into::into)).collect::<Vec<_>>().join(", "));
    }
    badges.extend(args.get("pattern").and_then(Value::as_str).filter(|pattern| !pattern.is_empty()).map(Into::into));
    if let Some(depth) = args.get("depth").and_then(Value::as_i64).filter(|depth| *depth != -1) {
        badges.push(format!("depth: {depth}"));
    }
    badges.extend(
        [("includeStats", "stats"), ("includeGitStatus", "git")]
            .iter()
            .filter(|(key, _)| args.get(*key) == Some(&Value::Bool(true)))
            .map(|(_, badge)| badge.to_string()),
    );
    badges
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn styles(painted: &Painted) -> Vec<(&str, Style)> {
        painted.styles.iter().map(|(range, style)| (&painted.text[range.clone()], *style)).filter(|(text, _)| !text.contains(CONNECTORS)).collect()
    }

    #[test]
    fn paths_become_a_tree() {
        let tree = paint("Below is a repository map.\nsrc/a.ts\nsrc/b.py\nREADME.md\nsrc/tools/x.rs");
        assert_eq!(tree.text, "├── src/\n│   ├── tools/\n│   │   └── x.rs\n│   ├── a.ts\n│   └── b.py\n└── README.md");
        assert_eq!(
            styles(&tree),
            [
                ("src/", Color::BLUE.into()),
                ("tools/", Color::BLUE.into()),
                ("x.rs", Color::RED.into()),
                ("a.ts", Color::CYAN.into()),
                ("b.py", Color::GREEN.into()),
                ("README.md", Color::Foreground.into())
            ]
        );
    }

    #[test]
    fn a_tree_gets_colors() {
        let text = "├── src/\n│   ├── main.rs (2 KB) [M]\n└── LICENSE";
        let tree = paint(text);
        assert_eq!(tree.text, text);
        let dim = Style { dim: true, ..Style::default() };
        let expected = [
            ("src/", Style { bold: true, ..Color::BLUE.into() }),
            ("main.rs", Color::RED.into()),
            (" ", dim),
            ("(2 ", dim),
            ("KB) ", dim),
            ("[M]", Color::YELLOW.into()),
        ];
        assert_eq!(styles(&tree), expected);
    }

    #[test]
    fn a_summary_gets_colors() {
        let summary = paint_summary("══ Summary ══\n📁 Path: /src\n12 files\n.rs: █ 3 (12.5%)");
        assert_eq!(summary.text, "══ Summary ══\n📁 Path: /src\n12 files\n.rs: █ 3 (12.5%)");
        assert_eq!(
            summary.styles.iter().map(|(range, style)| (&summary.text[range.clone()], style.color, style.dim)).collect::<Vec<_>>(),
            [
                ("══ Summary ══", Some(Color::CYAN), false),
                ("📁", Some(Color::YELLOW), false),
                ("/src", Some(Color::BLUE), false),
                ("12", Some(Color::GREEN), false),
                (".rs", Some(Color::CYAN), false),
                ("█", Some(Color::GREEN), false),
                ("(12.5%)", None, true)
            ]
        );
    }

    #[test]
    fn numbers_and_filters() {
        assert_eq!(stats("src\nsrc/app.ts", ""), Stats { files: 1, folders: 1, size: None });
        let summary = "Total Files: 12\nTotal Directories: 3\nTotal Size: 4.5 KB";
        assert_eq!(stats("", summary), Stats { files: 12, folders: 3, size: Some("4.5 KB".into()) });
        let args = json!({"fileTypes": ["rs", "ts"], "pattern": "*.x", "depth": 2, "includeStats": true, "includeGitStatus": false});
        assert_eq!(filter_badges(args.as_object().unwrap()), ["rs, ts", "*.x", "depth: 2", "stats"]);
        let many = vec!["x"; 30].join("\n");
        assert_eq!((preview(&many).0.len(), preview(&many).1, preview("a\nb")), (47, 6, ("a\nb", 0)));
    }

    #[test]
    fn parts_of_the_output() {
        let item = |name: &str, description: &str, content: &str| ToolOutputItem {
            name: Some(name.into()),
            description: Some(description.into()),
            content: content.into(),
        };
        let analysis = [item("Directory Summary", "Analysis", "Directory Analysis Summary"), item("Structure", "", "├── a"), item("Notice", "", "cut")];
        assert_eq!(folder_output(&analysis), FolderOutput { summary: "Directory Analysis Summary", notice: "cut", tree: "├── a" });
        assert_eq!(folder_output(&[item("x", "directory listing", "a\nb")]).tree, "a\nb");
        assert_eq!((repo_map(&[item("x", "", "1"), item("repo map", "", "2")]), repo_map(&[item("x", "", "1")]), repo_map(&[])), ("2", "1", ""));
    }
}
