// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The uncommitted changes of the workspace, and the badge of a file's type.

use std::cmp::Reverse;
use std::collections::HashMap;

use knox_util::js;

use crate::state::PanelsState;
use crate::text::Text;

/// The badge before the name of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileType {
    /// `TS`.
    pub label: String,
    pub color: u32,
    /// A gear shows instead of the label.
    pub is_config: bool,
}

impl FileType {
    pub fn new(path: &str) -> Self {
        let name = path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path);
        let extension = name.rsplit_once('.').map(|(_, extension)| extension.to_lowercase()).unwrap_or_default();
        let label = match (name, extension.as_str()) {
            ("go.mod", _) => "MOD",
            ("go.sum", _) => "SUM",
            _ if name.starts_with(".env") => "ENV",
            (".gitignore" | ".gitattributes", _) | (_, "git") => "GIT",
            (_, "yaml" | "yml") => "YAML",
            (_, "sh" | "bash") => "SH",
            (_, "svelte") => "SVEL",
            (_, "node" | "wasm" | "so" | "dll" | "exe") => "BIN",
            (_, "") => "FILE",
            _ => &js::truncate(&extension, 4).to_uppercase(),
        };
        let color = match label {
            "TS" | "TSX" => 0x31_78_c6,
            "JS" | "JSX" => 0xf7_df_1e,
            "PY" => 0x37_76_ab,
            "RS" => 0xde_a5_84,
            "GO" | "MOD" | "SUM" => 0x00_ad_d8,
            "CSS" => 0x26_4d_e4,
            "SCSS" => 0xcc_66_99,
            "HTML" => 0xe3_4c_26,
            "JSON" => 0xcb_cb_41,
            "MD" => 0x08_3f_a1,
            "YAML" => 0xcb_17_1e,
            "SQL" => 0xe3_8c_00,
            "VUE" => 0x42_b8_83,
            "SVEL" => 0xff_3e_00,
            _ => 0x6e_6e_77,
        };
        Self { is_config: matches!(label, "JSON" | "YAML" | "TOML" | "ENV"), color, label: label.into() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFile {
    pub uri: String,
    /// Relative to its folder of the workspace.
    pub path: String,
    /// The path, or only its end when the panel lists several files of that name.
    pub name: String,
    pub file_type: FileType,
    pub additions: u32,
    pub deletions: u32,
    /// `gitDiffBinary` shows instead of the numbers.
    pub is_binary: bool,
    /// A click shows its diff.
    pub is_deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitPanel {
    pub is_open: bool,
    pub title: Text,
    pub additions: u32,
    pub deletions: u32,
    /// The most changed ones first.
    pub files: Vec<ChangedFile>,
}

impl GitPanel {
    pub fn new(panels: &PanelsState) -> Option<Self> {
        let mut files: Vec<_> = panels
            .git_files
            .iter()
            .filter(|file| !file.filepath.is_empty())
            .map(|file| {
                let path = file.filepath.replace('\\', "/");
                let path = path.strip_prefix("./").unwrap_or(&path).to_string();
                let file_type = FileType::new(&path);
                let (additions, deletions) = (file.additions.unwrap_or(0), file.deletions.unwrap_or(0));
                ChangedFile {
                    uri: if file.uri.is_empty() { path.clone() } else { file.uri.clone() },
                    name: path.clone(),
                    additions,
                    deletions,
                    is_binary: file.is_binary.unwrap_or(file_type.label == "BIN") && additions + deletions == 0,
                    is_deleted: file.status == "deleted",
                    file_type,
                    path,
                }
            })
            .collect();
        if files.is_empty() {
            return None;
        }
        let file_name = |path: &str| path.rsplit('/').next().unwrap_or_default().to_string();
        let mut names: HashMap<String, usize> = HashMap::new();
        for file in &files {
            *names.entry(file_name(&file.path)).or_default() += 1;
        }
        for file in files.iter_mut().filter(|file| names.get(&file_name(&file.path)).is_some_and(|count| *count > 1)) {
            if let Some((start, _)) = file.path.rmatch_indices('/').nth(1) {
                file.name = file.path[start + 1..].into();
            }
        }
        files.sort_by(|a, b| Reverse(a.additions + a.deletions).cmp(&Reverse(b.additions + b.deletions)).then_with(|| js::locale_compare(&a.path, &b.path)));
        Some(Self {
            is_open: panels.git_open.unwrap_or(true),
            title: Text::with("filesChanged", &[("count", &files.len())]),
            additions: files.iter().map(|file| file.additions).sum(),
            deletions: files.iter().map(|file| file.deletions).sum(),
            files,
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::text::assert_translated;

    #[test]
    fn badges() {
        let label = |path: &str| FileType::new(path).label;
        for (path, expected) in [
            ("Cargo.toml", "TOML"),
            ("web/.env.local", "ENV"),
            ("go.mod", "MOD"),
            ("a.yml", "YAML"),
            ("App.svelte", "SVEL"),
            ("Makefile", "FILE"),
            ("a.graphql", "GRAP"),
            ("lib.so", "BIN"),
            (".gitignore", "GIT"),
        ] {
            assert_eq!(label(path), expected, "{path}");
        }
        assert_eq!(FileType::new("src/a.tsx"), FileType { label: "TSX".into(), color: 0x31_78_c6, is_config: false });
        assert!(FileType::new("package.json").is_config);
    }

    #[test]
    fn changed_files() {
        let mut panels = PanelsState::default();
        assert_eq!(GitPanel::new(&panels), None);
        panels.git_files = serde_json::from_value(json!([
            { "filepath": "deep/pkg/a.ts", "uri": "file:///w/deep/pkg/a.ts", "status": "modified", "additions": 1, "deletions": 1 },
            { "filepath": "./src/a.ts", "uri": "file:///w/src/a.ts", "status": "modified", "additions": 2, "deletions": 1 },
            { "filepath": "logo.exe", "uri": "file:///w/logo.exe", "status": "untracked", "additions": 0, "deletions": 0 },
            { "filepath": "b/c/gone.ts", "uri": "file:///w/b/c/gone.ts", "status": "deleted", "additions": 0, "deletions": 2 },
        ]))
        .unwrap();
        let panel = GitPanel::new(&panels).unwrap();
        assert_eq!((panel.additions, panel.deletions, panel.is_open), (3, 4, true));
        let shown: Vec<_> = panel.files.iter().map(|file| (file.name.as_str(), file.is_binary, file.is_deleted)).collect();
        assert_eq!(shown, [("src/a.ts", false, false), ("b/c/gone.ts", false, true), ("pkg/a.ts", false, false), ("logo.exe", true, false)]);
        panels.git_open = Some(false);
        assert!(!GitPanel::new(&panels).unwrap().is_open);
        assert_translated(["filesChanged", "gitDiffBinary"]);
    }
}
