// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `composite_implement_feature`.

use super::WRITES_ANY_FILE;
use crate::call::call_builtin;
use crate::context::ToolContext;
use crate::tool::{Args, BuiltinTool, Effect, Spec, flag, required, text};
use anyhow::{Context as _, Result};
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::{ContextItem, ToolCallError, ToolCallErrorCode};
use knox_util::js;
use regex::Captures;
use serde::Serialize;
use serde_json::{Value, json};

pub struct ImplementFeature;

#[async_trait]
impl BuiltinTool for ImplementFeature {
    fn spec(&self) -> Spec {
        Spec {
            name: "composite_implement_feature",
            titles: [
                "compositeImplementFeatureToolTitle",
                "compositeImplementFeatureToolWants",
                "compositeImplementFeatureToolRuns",
                "compositeImplementFeatureToolRan",
            ],
            readonly: false,
            group: "Composite",
            description: r#"Scaffold a new feature (structural stubs only):
1. Inspect directory layout / conventions
2. Plan files to create
3. Write scaffold source/types (execute() throws NotImplemented until filled in)
4. Optionally add test scaffolds and markdown docs

Does not implement real business logic or create git commits."#
                .into(),
            parameters: json!({
                "type": "object",
                "required": ["featureName", "description"],
                "properties": {
                    "featureName": {"type": "string", "description": "Name of the feature to implement"},
                    "description": {"type": "string", "description": "Detailed description of the feature"},
                    "targetFiles": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Specific files to modify (optional, auto-detect if not specified)",
                    },
                    "generateTests": {"type": "boolean", "description": "Generate tests for the feature"},
                    "generateDocs": {"type": "boolean", "description": "Generate documentation"},
                    "commitChanges": {"type": "boolean", "description": "Automatically commit changes"},
                    "dryRun": {"type": "boolean", "description": "Preview changes without applying them"},
                },
            }),
        }
    }

    fn effect(&self) -> Effect {
        WRITES_ANY_FILE
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let (name, description) = (required(&args, "featureName")?, required(&args, "description")?);
        let folder = text(&args, "targetDirectory");
        let mut items = call_builtin(tool_names::VIEW_SUBDIRECTORY, &json!({"directory_path": folder.unwrap_or(".")}), cx).await?;
        let conventions = Conventions::detect(cx).await;
        items.push(ContextItem::new("Code Conventions", "Detected patterns in codebase", js::stringify_pretty(&conventions)?));

        let feature = Feature { name, description, class: pascal_case(name), file: kebab_case(name), folder: folder.unwrap_or("src"), conventions };
        let plan = feature.files();
        let listed: Vec<String> = plan.iter().map(|file| format!("📄 {}: {}", file.path, file.description)).collect();
        items.push(ContextItem::new("Scaffold Plan", format!("Files to create for {name}"), listed.join("\n")));

        // 2.x wrote the files of a dry run too, and did not know the name `generateTests` of the schema.
        let is_dry_run = flag(&args, "dryRun") == Some(true);
        if !is_dry_run {
            items.push(ContextItem::new(
                "Scaffold notice",
                "Files are structural scaffolds, not a finished feature",
                "Generated files include intentional NotImplemented placeholders in execute(). Replace them with real logic before shipping.",
            ));
            for ScaffoldFile { path, description, content } in &plan {
                items.push(match create(path, content, cx).await? {
                    Ok(()) => {
                        let text = format!("Wrote structural scaffold at {path} with a NotImplemented execute() stub — not a finished feature.");
                        ContextItem::new(format!("Scaffolded: {path}"), *description, text)
                    }
                    Err(error) => ContextItem::new(format!("Failed: {path}"), "Could not create file", format!("Error: {error}")),
                });
            }
            if flag(&args, "includeTests").or_else(|| flag(&args, "generateTests")) != Some(false) {
                let (path, content) = feature.test();
                items.push(match create(&path, &content, cx).await? {
                    Ok(()) => {
                        let text = "It is a structural stub; implement assertions before treating the feature as done.";
                        let text = format!("Wrote test scaffold at {path}. {text}");
                        ContextItem::new(format!("Test scaffold: {path}"), "Stub test file only — not a passing suite", text)
                    }
                    Err(error) => ContextItem::new(format!("Test scaffold failed: {path}"), "Could not create test scaffold", format!("Error: {error}")),
                });
            }
        }
        if flag(&args, "generateDocs") != Some(false) {
            let listed: Vec<String> = plan.iter().map(|file| format!("- `{}`: {}", file.path, file.description)).collect();
            let content = feature.render(DOCUMENTATION).replace("«files»", &listed.join("\n"));
            items.push(ContextItem::new("Documentation", format!("Documentation for {name}"), content));
        }
        Ok(items)
    }
}

/// Creates a file under the policy and the lock of the tool for that. The outer error: the user stopped the call.
async fn create(path: &str, content: &str, cx: &ToolContext) -> Result<Result<(), String>, ToolCallError> {
    match call_builtin(tool_names::CREATE_NEW_FILE, &json!({"filepath": path, "contents": content}), cx).await {
        Ok(_) => Ok(Ok(())),
        Err(error) if error.code == ToolCallErrorCode::Cancelled => Err(error),
        Err(error) => Ok(Err(error.message)),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Conventions {
    naming_style: &'static str,
    indentation: &'static str,
    indent_size: u64,
    quotes: &'static str,
    semicolons: bool,
    file_naming: &'static str,
    test_pattern: &'static str,
    component_pattern: &'static str,
}

impl Conventions {
    /// Those of `.prettierrc`, if there is one in JSON.
    async fn detect(cx: &ToolContext) -> Self {
        let read = async {
            let root = cx.ide.workspace_dirs().await?.into_iter().next().context("no folder")?;
            anyhow::Ok(serde_json::from_str::<Value>(&cx.ide.read_file(&format!("{root}/.prettierrc")).await?)?)
        };
        let config = read.await.unwrap_or_default();
        let is = |key: &str| config.get(key).and_then(Value::as_bool);
        Self {
            naming_style: "camelCase",
            indentation: if is("useTabs") == Some(true) { "tabs" } else { "spaces" },
            indent_size: config.get("tabWidth").and_then(Value::as_u64).filter(|size| (1..=16).contains(size)).unwrap_or(2),
            quotes: if is("singleQuote") == Some(false) { "double" } else { "single" },
            semicolons: is("semi") != Some(false),
            file_naming: "kebab-case",
            test_pattern: "*.test.ts",
            component_pattern: "PascalCase",
        }
    }
}

struct ScaffoldFile {
    path: String,
    description: &'static str,
    content: String,
}

struct Feature<'a> {
    name: &'a str,
    description: &'a str,
    class: String,
    file: String,
    folder: &'a str,
    conventions: Conventions,
}

impl Feature<'_> {
    fn render(&self, template: &str) -> String {
        let Conventions { indentation, indent_size, quotes, semicolons, .. } = &self.conventions;
        let indent = if *indentation == "tabs" { "\t".into() } else { " ".repeat(*indent_size as usize) };
        let marks = [
            ("«i»", indent.as_str()),
            ("«q»", if *quotes == "single" { "'" } else { "\"" }),
            ("«;»", if *semicolons { ";" } else { "" }),
            ("«Class»", &self.class),
            ("«file»", &self.file),
            ("«name»", self.name),
            ("«description»", self.description),
        ];
        marks.iter().fold(template.to_string(), |text, (mark, value)| text.replace(mark, value))
    }

    fn files(&self) -> [ScaffoldFile; 3] {
        let file = |name: &str, description, template| ScaffoldFile {
            path: format!("{}/{}/{name}.ts", self.folder, self.file),
            description,
            content: self.render(template),
        };
        [file("index", "Main entry point", INDEX), file(&self.file, "Core implementation", IMPLEMENTATION), file("types", "Type definitions", TYPES)]
    }

    fn test(&self) -> (String, String) {
        (format!("{0}/{1}/{1}.test.ts", self.folder, self.file), self.render(TEST))
    }
}

fn kebab_case(name: &str) -> String {
    let parts = re!(r"([a-z])([A-Z])").replace_all(name, "$1-$2");
    re!(r"[\s_]+").replace_all(&parts, "-").to_lowercase()
}

fn pascal_case(name: &str) -> String {
    let joined = re!(r"[-_\s]+(.)?").replace_all(name, |part: &Captures| part.get(1).map_or(String::new(), |letter| letter.as_str().to_uppercase()));
    let mut letters = joined.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

const INDEX: &str = "/**
 * «Class» - «description»
 */

export * from «q»./«file»«q»«;»
export * from «q»./types«q»«;»
";

const IMPLEMENTATION: &str = "/**
 * «Class» Implementation
 * 
 * «description»
 */

import { «Class»Options, «Class»Result } from «q»./types«q»«;»

/**
 * Main «Class» class
 */
export class «Class» {
«i»private options: «Class»Options«;»

«i»constructor(options: «Class»Options = {}) {
«i»«i»this.options = options«;»
«i»}

«i»/**
«i» * Execute the main «name» logic
«i» */
«i»async execute(): Promise<«Class»Result> {
«i»«i»// Scaffold placeholder — replace with real «name» logic.
«i»«i»throw new Error(
«i»«i»«i»«q»[scaffold] «Class».execute() is not implemented — add «name» logic«q»
«i»«i»)«;»
«i»}
}

/**
 * Factory function for quick instantiation
 */
export function create«Class»(options?: «Class»Options): «Class» {
«i»return new «Class»(options)«;»
}
";

const TYPES: &str = "/**
 * Types for «Class»
 */

export interface «Class»Options {
«i»/** Enable debug mode */
«i»debug?: boolean«;»
«i»/** Custom configuration */
«i»config?: Record<string, unknown>«;»
}

export interface «Class»Result {
«i»success: boolean«;»
«i»message: string«;»
«i»data?: unknown«;»
«i»error?: Error«;»
}
";

const TEST: &str = "/**
 * Tests for «Class»
 */

import { «Class», create«Class» } from «q»./«file»«q»«;»

describe(«q»«Class»«q», () => {
  describe(«q»constructor«q», () => {
    it(«q»should create instance with default options«q», () => {
      const instance = new «Class»()«;»
      expect(instance).toBeInstanceOf(«Class»)«;»
    })«;»

    it(«q»should create instance with custom options«q», () => {
      const instance = new «Class»({ debug: true })«;»
      expect(instance).toBeInstanceOf(«Class»)«;»
    })«;»
  })«;»

  describe(«q»execute«q», () => {
    it(«q»should execute successfully«q», async () => {
      const instance = create«Class»()«;»
      const result = await instance.execute()«;»
      expect(result.success).toBe(true)«;»
    })«;»
  })«;»
})«;»
";

const DOCUMENTATION: &str = "# «Class»

## Overview
«description»

## Files Created

«files»

## Usage

```typescript
import { «Class», create«Class» } from './«file»';

// Using the class directly
const instance = new «Class»({ debug: true });
const result = await instance.execute();

// Using the factory function
const quick = create«Class»();
await quick.execute();
```

## API Reference

### `«Class»`

Main class for «name» functionality.

#### Constructor

```typescript
new «Class»(options?: «Class»Options)
```

#### Methods

- `execute(): Promise<«Class»Result>` - Execute the main logic

### Types

- `«Class»Options` - Configuration options
- `«Class»Result` - Execution result
";
