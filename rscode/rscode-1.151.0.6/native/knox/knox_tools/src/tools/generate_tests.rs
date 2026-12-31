// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_generate_tests` (`implementations/generateTests.ts`): the model of the chat writes a test file.

use crate::context::ToolContext;
use crate::tool::{Args, BuiltinTool, Effect, Spec, file_item, flag, required, text};
use crate::tools::write_file::{FILE_ALIASES, current, explain_write};
use crate::write::{self, Change, Writer, Written};
use anyhow::{Result, bail};
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::{CompletionOptions, ContextItem};
use knox_util::i18n::{t, t_with};
use knox_util::{js, uri};
use serde_json::{Value, json};

pub struct GenerateTests;

#[async_trait]
impl BuiltinTool for GenerateTests {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::GENERATE_TESTS,
            titles: ["generateTestsToolTitle", "generateTestsToolWants", "generateTestsToolRuns", "generateTestsToolRan"],
            readonly: false,
            group: "Testing",
            description: r#"Generate comprehensive tests for code:
- Unit tests for functions and methods
- Integration tests for modules
- Edge case detection
- Mock generation for dependencies
- Test framework integration (Vitest, Mocha, pytest, etc.)"#
                .into(),
            parameters: json!({
                "type": "object",
                "required": ["filepath"],
                "properties": {
                    "filepath": {"type": "string", "description": "Path to the file to generate tests for"},
                    "testFramework": {"type": "string", "enum": ["vitest", "mocha", "pytest", "auto"], "description": "Testing framework to use"},
                    "coverage": {"type": "string", "enum": ["basic", "comprehensive", "edge_cases"], "description": "Level of test coverage"},
                    "functions": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Specific functions to test (optional, all if not specified)",
                    },
                    "includeMocks": {"type": "boolean", "description": "Generate mocks for dependencies"},
                    "outputPath": {"type": "string", "description": "Where to save generated tests"},
                },
            }),
        }
    }

    fn aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[FILE_ALIASES]
    }

    fn effect(&self) -> Effect {
        Effect::Edits
    }

    fn written_paths(&self, args: &Args) -> Vec<String> {
        output_path(args).into_iter().collect()
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let path = required(&args, "filepath")?;
        let source_uri = write::target(cx, path).await?;
        if !cx.ide.file_exists(&source_uri).await? {
            bail!(t_with("fileDoesNotExist", &[("filepath", &path)]));
        }
        let source = cx.ide.read_file(&source_uri).await?;
        let output = output_path(&args).unwrap_or_else(|| path.into());
        let output_uri = write::target(cx, &output).await?;
        let before = current(cx, &output_uri).await?;

        let functions: Vec<&str> = args.get("functions").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        let request = Request { path, output: &output, source: &source, existing: before.as_deref().unwrap_or_default(), functions: &functions, args: &args };
        let answer = cx.llm.complete(request.prompt(), cx.cancel.clone(), CompletionOptions::default()).await?;
        let tests = without_fence(&answer);
        if js::trim(tests).is_empty() {
            bail!(t("emptyTestGeneration"));
        }

        let result = json!({
            "success": true,
            "test_file_path": output,
            "test_file_content": tests,
            "test_count": count_tests(tests),
            // Not known without running them.
            "coverage": null,
            "functions_with_tests": functions,
        });
        let change = Change { path: output.clone(), uri: output_uri.clone(), before, after: Some(tests.into()), move_to: None };
        let writer = Writer { tool: tool_names::GENERATE_TESTS, action: "Generate tests" };
        let warnings = match write::commit(cx, writer, vec![change]).await.map_err(|failure| explain_write(failure, &output, "failedToWriteFile"))? {
            Written::Done(warnings) => warnings,
            Written::Blocked(item) => return Ok(vec![item]),
        };
        let description = format!("Generated tests written to {output}");
        let mut items = vec![file_item(uri::basename(&output_uri), description, js::stringify(&result)?, &output_uri)];
        items.extend(warnings);
        Ok(items)
    }
}

fn output_path(args: &Args) -> Option<String> {
    ["outputPath", "output_path"].iter().find_map(|key| text(args, key)).map(Into::into).or_else(|| text(args, "filepath").map(default_test_path))
}

/// `defaultTestPath`. Tests of Rust stay in the file they test, or in `tests/`; never in `src/foo_test.rs`.
fn default_test_path(source: &str) -> String {
    let (folder, name) = source.rfind('/').map_or(("", source), |at| source.split_at(at + 1));
    let (base, extension) = name.rfind('.').filter(|at| *at > 0).map_or((name, ""), |at| name.split_at(at));
    match extension {
        ".rs" => source.into(),
        ".py" => format!("{folder}test_{base}.py"),
        ".go" => format!("{folder}{base}_test.go"),
        "" => format!("{source}.test.ts"),
        _ => format!("{folder}{base}.test{extension}"),
    }
}

struct Request<'a> {
    path: &'a str,
    output: &'a str,
    source: &'a str,
    existing: &'a str,
    functions: &'a [&'a str],
    args: &'a Args,
}

impl Request<'_> {
    fn prompt(&self) -> String {
        let Self { path, output, source, existing, functions, args } = self;
        let coverage = args.get("coverage").and_then(Value::as_str).unwrap_or("basic");
        let framework = args.get("testFramework").and_then(Value::as_str).filter(|name| *name != "auto").unwrap_or("auto-detect from project");
        let mocks = if flag(args, "includeMocks") == Some(false) {
            "Avoid mocks unless necessary."
        } else {
            "Include mocks/stubs for external dependencies where useful."
        };
        let focus = if functions.is_empty() {
            "Cover the main exported/public behavior.".to_string()
        } else {
            format!("Focus on these functions: {}", functions.join(", "))
        };
        let rust = if path.ends_with(".rs") {
            "- Rust layout: prefer `#[cfg(test)] mod tests` in the same file for unit tests.\n\
             - Integration tests go in `tests/<name>.rs`. Never write `src/foo_test.rs`.\n\
             - Libs: `Result` + `thiserror`. No `unwrap()` in helpers without `expect(\"...\")`.\n\
             - After writing, the rust profile oracle is `cargo test`, not LSP."
        } else {
            ""
        };
        let (merge, existing) = if existing.is_empty() {
            ("", String::new())
        } else {
            ("- Merge with or improve the existing test file rather than ignoring it.\n", format!("\nExisting tests:\n```\n{existing}\n```\n"))
        };
        format!(
            "You are an expert software engineer writing automated tests.\n\
             Generate {coverage} tests for the source file below.\n\n\
             Requirements:\n\
             - Framework preference: {framework}\n\
             - {mocks}\n\
             - {focus}\n\
             {rust}\n\
             - Return ONLY the full test file contents — no markdown fences, no explanation.\n\
             {merge}\n\n\
             Source path: {path}\n\
             Output path: {output}\n\n\
             Source:\n```\n{source}\n```\n{existing}"
        )
    }
}

/// `stripCodeFences`.
fn without_fence(answer: &str) -> &str {
    let answer = js::trim(answer);
    let start = re!(r"^```(?:[\w+-]+)?\n").find(answer).map_or(0, |fence| fence.end());
    let answer = &answer[start..];
    answer.strip_suffix("\n```").unwrap_or(answer)
}

fn count_tests(code: &str) -> usize {
    let patterns = [re!(r"\b(?:it|test|specify)\s*\("), re!(r"\bdef\s+test_"), re!(r"\bfunc\s+Test[A-Z]"), re!(r"#\[test\]")];
    patterns.iter().map(|pattern| pattern.find_iter(code).count()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{MemoryIde, TestLlm, context, run};
    use serde_json::from_str;

    #[test]
    fn tests_go_beside_the_code() {
        for (source, tests) in [
            ("src/lib.rs", "src/lib.rs"),
            ("src/foo.rs", "src/foo.rs"),
            ("tests/integration.rs", "tests/integration.rs"),
            ("pkg/util.py", "pkg/test_util.py"),
            ("util.py", "test_util.py"),
            ("pkg/util.go", "pkg/util_test.go"),
            ("src/a.b.tsx", "src/a.b.test.tsx"),
            ("bin/run", "bin/run.test.ts"),
        ] {
            assert_eq!(default_test_path(source), tests);
        }
    }

    #[tokio::test]
    async fn the_answer_of_the_model_is_the_file() {
        let ide = MemoryIde::with([("file:///ws/src/a.ts", "export const a = 1;")]);
        let llm = TestLlm::with(["```ts\nit('a', () => {});\ntest(\"b\");\n```\n", "```\n\n```"]);
        let mut cx = context(ide.clone());
        cx.llm = llm.clone();
        let args = json!({"filepath": "src/a.ts", "functions": ["a"], "testFramework": "vitest"});
        let item = run(&GenerateTests, args.clone(), &cx).await.unwrap().remove(0);
        assert_eq!((item.name.as_str(), item.description.as_str()), ("a.test.ts", "Generated tests written to src/a.test.ts"));
        let result: Value = from_str(&item.content).unwrap();
        assert_eq!((&result["test_count"], &result["coverage"], &result["functions_with_tests"]), (&json!(2), &Value::Null, &json!(["a"])));
        assert_eq!(ide.0.text("file:///ws/src/a.test.ts").unwrap(), "it('a', () => {});\ntest(\"b\");");
        let prompt = llm.prompts.lock().unwrap()[0].clone();
        assert!(
            prompt.contains("- Framework preference: vitest\n- Include mocks") && prompt.contains("- Focus on these functions: a\n\n- Return ONLY"),
            "{prompt}"
        );
        assert!(prompt.ends_with("Source path: src/a.ts\nOutput path: src/a.test.ts\n\nSource:\n```\nexport const a = 1;\n```\n"));

        let error = run(&GenerateTests, args, &cx).await.unwrap_err();
        assert!(error.to_string().starts_with("Test generation returned empty content."), "{error}");
        let prompt = llm.prompts.lock().unwrap()[1].clone();
        assert!(
            prompt.contains("- Merge with or improve") && prompt.ends_with("\n\nExisting tests:\n```\nit('a', () => {});\ntest(\"b\");\n```\n"),
            "{prompt}"
        );
    }
}
