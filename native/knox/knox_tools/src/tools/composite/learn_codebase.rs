// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `composite_learn_codebase`.

use crate::context::ToolContext;
use crate::tool::{Args, BuiltinTool, Spec, text};
use anyhow::Result;
use async_trait::async_trait;
use knox_types::{ContextItem, FileType};
use serde_json::json;

pub struct LearnCodebase;

#[async_trait]
impl BuiltinTool for LearnCodebase {
    fn spec(&self) -> Spec {
        Spec {
            name: "composite_learn_codebase",
            titles: ["compositeLearnCodebaseToolTitle", "compositeLearnCodebaseToolWants", "compositeLearnCodebaseToolRuns", "compositeLearnCodebaseToolRan"],
            readonly: true,
            group: "Composite",
            description: r#"Generate learning materials for a codebase:
1. Create architecture overview
2. Map key components and their relationships
3. Identify entry points
4. Document important patterns used
5. Generate learning path
6. Create guided tour of important files

Perfect for onboarding or understanding new projects."#
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "focusArea": {"type": "string", "description": "Specific area to focus on (e.g., 'authentication', 'API')"},
                    "depth": {
                        "type": "string",
                        "enum": ["overview", "detailed", "deep-dive"],
                        "description": "How detailed the learning materials should be",
                    },
                    "outputFormat": {"type": "string", "enum": ["markdown", "interactive", "diagrams"], "description": "Format for learning materials"},
                    "includeExercises": {"type": "boolean", "description": "Include practice exercises"},
                },
            }),
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let Some(root) = cx.ide.workspace_dirs().await?.into_iter().next() else {
            return Ok(vec![ContextItem::new("No Workspace", "Cannot analyze", "No workspace folders found.")]);
        };
        let entries = cx.ide.list_dir(&root).await?;
        let names: Vec<&str> = entries.iter().map(|(name, _)| name.as_str()).collect();
        let project = Project::detect(&names);
        let or_none = |list: &[&str]| if list.is_empty() { "None detected".into() } else { list.join(", ") };
        let icon = |kind: FileType| if kind == FileType::Directory { "📁" } else { "📄" };
        let listing: Vec<String> = entries.iter().take(20).map(|(name, kind)| format!("{} {name}", icon(*kind))).collect();
        let overview = format!(
            "## Project Type: {}\n    \n**Languages:** {}\n**Frameworks:** {}\n**Build Tools:** {}\n\n### Directory Structure:\n{}",
            project.kind,
            project.languages.join(", "),
            or_none(&project.frameworks),
            or_none(&project.build_tools),
            listing.join("\n")
        );
        let entry_points: Vec<String> = entry_points(&names).iter().map(|(file, description)| format!("- **{file}**: {description}")).collect();
        let path = learning_path(project.kind == "Rust", text(&args, "depth").unwrap_or("overview"), text(&args, "focusArea"));
        Ok(vec![
            ContextItem::new("Project Overview", "Basic project information", overview),
            ContextItem::new("Entry Points", "Key starting files", format!("## Recommended Starting Points\n\n{}", entry_points.join("\n"))),
            ContextItem::new("Learning Path", "Suggested order to explore", path),
        ])
    }
}

struct Project {
    kind: &'static str,
    languages: Vec<&'static str>,
    frameworks: Vec<&'static str>,
    build_tools: Vec<&'static str>,
}

impl Project {
    /// `detectProjectType`, from the names in the root.
    fn detect(names: &[&str]) -> Self {
        let has = |name: &str| names.contains(&name);
        let mut project = Self { kind: "Unknown", languages: Vec::new(), frameworks: Vec::new(), build_tools: Vec::new() };
        if has("package.json") {
            project.kind = "Node.js";
            project.languages = vec!["JavaScript", "TypeScript"];
            project.build_tools.push("npm");
        }
        if has("tsconfig.json") {
            project.languages = vec!["TypeScript"];
        }
        if has("Cargo.toml") {
            project.kind = "Rust";
            project.languages.push("Rust");
            project.build_tools.push("Cargo");
        }
        if has("requirements.txt") || has("setup.py") {
            project.kind = "Python";
            project.languages.push("Python");
            project.build_tools.push("pip");
        }
        if has("go.mod") {
            project.kind = "Go";
            project.languages.push("Go");
        }
        let frameworks = [("react", "React"), ("vue", "Vue"), ("next", "Next.js"), ("angular", "Angular")];
        project.frameworks = frameworks.iter().filter(|(part, _)| names.iter().any(|name| name.contains(part))).map(|(_, name)| *name).collect();
        project
    }
}

fn entry_points(names: &[&str]) -> Vec<(&'static str, &'static str)> {
    let has = |any: &[&str]| any.iter().any(|name| names.contains(name));
    let (is_cargo, has_source) = (has(&["Cargo.toml"]), has(&["src", "src/"]));
    let points = [
        (has(&["src/"]), "src/", "Main source directory"),
        (has(&["index.ts", "index.js"]), "index.*", "Main entry point"),
        (has(&["main.ts", "main.js"]), "main.*", "Application entry"),
        (has(&["README.md"]), "README.md", "Project documentation"),
        (has(&["package.json"]), "package.json", "Dependencies and scripts"),
        (is_cargo, "Cargo.toml", "Cargo manifest"),
        (is_cargo && has_source, "src/lib.rs", "Library crate root (if present)"),
        (is_cargo && has_source, "src/main.rs", "Binary crate root (if present)"),
    ];
    points.into_iter().filter(|(is_there, ..)| *is_there).map(|(_, file, description)| (file, description)).collect()
}

fn learning_path(is_rust: bool, depth: &str, focus: Option<&str>) -> String {
    let mut path = String::from("## Suggested Learning Path\n\n");
    path.push_str(if is_rust {
        "1. **Start Here**: Read Cargo.toml + README.md
2. **Entry Point**: src/lib.rs or src/main.rs
3. **Oracle**: builtin_build (cargo check), not eslint
4. **Tests**: `#[cfg(test)]` / tests/ and cargo test"
    } else {
        "1. **Start Here**: Read README.md for project overview
2. **Configuration**: Review package.json/config files
3. **Entry Point**: Find and understand the main entry file
4. **Core Logic**: Explore the main source directory
5. **Tests**: Review test files to understand expected behavior"
    });
    if let Some(focus) = focus {
        path.push_str(&format!("\n\n### Focus Area: {focus}\nSearch for files and functions related to \"{focus}\""));
    }
    if matches!(depth, "detailed" | "deep-dive") {
        path.push_str(
            "\n\n### Advanced Topics
- Understand the build process
- Review CI/CD configuration
- Explore error handling patterns
- Study the testing strategy",
        );
    }
    path
}
