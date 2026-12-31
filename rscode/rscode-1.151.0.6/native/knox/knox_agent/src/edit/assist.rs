// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Places where an edit on request helps (an empty file, a stub, a TODO comment) and the prompts for them.
//!
//! No fill-in-the-middle model is involved: the edit goes to the normal edit model and ends in a diff to review.

use knox_util::js;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssistKind {
    EmptyFile,
    Stub,
    Todo,
    /// The editor adds these, [`find_assist_targets`] does not.
    Diagnostic,
}

/// Lines count from 0, and `end_line` belongs to the target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssistTarget {
    pub kind: AssistKind,
    pub start_line: usize,
    pub end_line: usize,
    /// The line that shows the code lens.
    pub lens_line: usize,
    pub title: &'static str,
    pub prompt: String,
}

const MAX_BODY_LINES: usize = 80;
const MAX_TODO_CONTEXT: usize = 30;
const MAX_SIGNATURE_LINES: usize = 15;

pub fn find_assist_targets(text: &str, language_id: &str) -> Vec<AssistTarget> {
    if js::trim(text).is_empty() {
        return vec![AssistTarget {
            kind: AssistKind::EmptyFile,
            start_line: 0,
            end_line: 0,
            lens_line: 0,
            title: "Knox: Generate this file",
            prompt: empty_file_prompt(language_id),
        }];
    }
    let lines = super::split_lines(text);
    let mut targets = if language_id == "python" { python_stubs(&lines) } else { brace_stubs(&lines) };
    let todos = todo_targets(&lines, &targets);
    targets.extend(todos);
    targets.sort_by_key(|target| target.lens_line);
    targets
}

/// The smallest target around `line`, for an edit without a selection.
pub fn target_at_line(targets: &[AssistTarget], line: usize) -> Option<&AssistTarget> {
    targets.iter().filter(|target| (target.start_line..=target.end_line).contains(&line)).min_by_key(|target| target.end_line - target.start_line)
}

fn stub(start_line: usize, end_line: usize, name: &str) -> AssistTarget {
    AssistTarget { kind: AssistKind::Stub, start_line, end_line, lens_line: start_line, title: "Knox: Implement", prompt: stub_prompt(name) }
}

fn is_stub_body(line: &str) -> bool {
    re!(
        r#"(?i)^(?:pass|\.\.\.|throw\s+new\s+\w*Error\(\s*["'`][^"'`]*(?:not\s+implemented|todo|unimplemented)[^"'`]*["'`]\s*\);?|raise\s+NotImplementedError.*|(?:todo|unimplemented)!\(.*\);?|panic\(\s*"[^"]*(?:todo|not\s+implemented|unimplemented)[^"]*"\s*\)|throw\s+new\s+NotImplementedException\(.*\);?|fatalError\(.*\))$"#
    )
    .is_match(line)
}

fn indentation(line: &str) -> usize {
    line.chars().map_while(|c| if c == ' ' { Some(1) } else { (c == '\t').then_some(4) }).sum()
}

fn python_stubs(lines: &[&str]) -> Vec<AssistTarget> {
    let mut stubs = Vec::new();
    for (start, line) in lines.iter().enumerate() {
        let Some(head) = re!(r"^(\s*)(?:async\s+)?def\s+([A-Za-z_]\w*)\s*\(").captures(line) else { continue };
        let mut signature_end = start;
        while signature_end + 1 < lines.len() && signature_end - start <= MAX_SIGNATURE_LINES && !re!(r":\s*(#.*)?$").is_match(lines[signature_end]) {
            signature_end += 1;
        }
        let mut last = signature_end;
        let mut body = Vec::new();
        for (at, line) in lines.iter().enumerate().skip(signature_end + 1).take(MAX_BODY_LINES) {
            let text = js::trim(line);
            if text.is_empty() {
                continue;
            }
            if indentation(line) <= indentation(lines[start]) {
                break;
            }
            // Comments and docstrings of one line do not implement anything.
            if !text.starts_with('#') && !re!(r#"^(?:"""|''').*(?:"""|''')$"#).is_match(text) {
                body.push(text);
            }
            last = at;
        }
        if body.len() <= 2 && body.iter().all(|line| is_stub_body(line)) {
            stubs.push(stub(start, last, &head[2]));
        }
    }
    stubs
}

fn is_function_head(line: &str) -> bool {
    let is_other_block = re!(
        r"^\s*(?:\}\s*)?(?:if|else|for|foreach|while|do|switch|try|catch|finally|with|using|lock|class|interface|enum|namespace|struct|impl|trait|module|object)\b"
    );
    !is_other_block.is_match(line)
        && line.contains('(')
        && line.contains(')')
        && re!(r"(?:function\b|=>|\b[A-Za-z_$][\w$]*\s*(?:<[^>]*>)?\s*\()").is_match(line)
}

fn is_comment_or_empty(line: &str) -> bool {
    let line = js::trim(line);
    line.is_empty() || ["//", "#", "/*", "*", "--"].iter().any(|start| line.starts_with(start))
}

fn brace_stubs(lines: &[&str]) -> Vec<AssistTarget> {
    let mut stubs = Vec::new();
    for (start, line) in lines.iter().enumerate().filter(|(_, line)| is_function_head(line)) {
        if re!(r"\)\s*(?::\s*[^{]+)?\s*(?:=>\s*)?\{\s*\}\s*;?\s*$").is_match(line) {
            stubs.push(stub(start, start, function_name(line)));
            continue;
        }
        if !line.trim_end_matches(js::is_space).ends_with('{') {
            continue;
        }
        let mut depth = 0_i32;
        let end = lines.iter().enumerate().skip(start).take(MAX_BODY_LINES + 1).find_map(|(at, line)| {
            for c in line.chars() {
                depth += i32::from(c == '{') - i32::from(c == '}');
            }
            (depth <= 0).then_some(at)
        });
        let Some(end) = end else { continue };
        let body: Vec<&str> = lines[(start + 1).min(end)..end].iter().copied().filter(|line| !is_comment_or_empty(line)).collect();
        if body.is_empty() || matches!(body.as_slice(), [line] if is_stub_body(js::trim(line))) {
            stubs.push(stub(start, end, function_name(line)));
        }
    }
    stubs
}

fn function_name(line: &str) -> &str {
    re!(r"function\s+\*?\s*([A-Za-z_$][\w$]*)")
        .captures(line)
        .or_else(|| re!(r"\b([A-Za-z_$][\w$]*)\s*(?:<[^>]*>)?\s*\(").captures(line))
        .and_then(|found| found.get(1))
        .map_or("this function", |name| name.as_str())
}

fn todo_targets(lines: &[&str], stubs: &[AssistTarget]) -> Vec<AssistTarget> {
    let mut targets = Vec::new();
    for (start, line) in lines.iter().enumerate() {
        let Some(found) = re!(r"(?i)(?:\/\/|#|--|\/\*+|<!--|^\s*\*)\s*(?:TODO|FIXME)\b[:\s(-]*(.*)$").captures(line) else { continue };
        // The stub has a code lens already.
        if stubs.iter().any(|stub| (stub.start_line..=stub.end_line).contains(&start)) {
            continue;
        }
        // The code that the comment is about goes up to the next empty line.
        let context = lines[start + 1..].iter().take(MAX_TODO_CONTEXT).take_while(|line| !js::trim(line).is_empty()).count();
        let text = re!(r"\*\/\s*$|-->\s*$").replace(&found[1], "");
        targets.push(AssistTarget {
            kind: AssistKind::Todo,
            start_line: start,
            end_line: start + context,
            lens_line: start,
            title: "Knox: Do this TODO",
            prompt: todo_prompt(js::trim(&text)),
        });
    }
    targets
}

fn empty_file_prompt(language_id: &str) -> String {
    let language = if language_id.is_empty() { String::new() } else { format!(" ({language_id})") };
    format!(
        "This file is empty. Write its complete contents for a sensible first version, judging from the file name, its folder and the language{language}. \
         Follow the style of neighbouring files. Keep it small and runnable; no placeholder code."
    )
}

fn stub_prompt(name: &str) -> String {
    format!(
        "Implement {name}. Keep its signature, comments and docstring. Replace the stub body (empty, pass, TODO, or not-implemented error) with a real \
         implementation that fits how it is used elsewhere in the project."
    )
}

fn todo_prompt(text: &str) -> String {
    let text = if text.is_empty() { String::new() } else { format!(" (\"{text}\")") };
    format!("Do what this TODO comment asks{text}, changing only the code it refers to. Remove the TODO comment once it is done.")
}

/// The prompt for an edit that fixes an error of the editor.
pub fn diagnostic_prompt(message: &str) -> String {
    format!("Fix this problem with a minimal change: {message}")
}

/// The prompt for the one edit that follows an accepted one.
pub fn next_edit_prompt(accepted_prompt: &str) -> String {
    format!(
        "The user just accepted this change: \"{}\". Find at most ONE closely related spot in this file that now needs a matching change (a caller, a \
         duplicate, a type, a doc comment, an import). Make only that change. If nothing in this file needs one, return the code unchanged.",
        js::truncate(accepted_prompt, 300)
    )
}

/// An edit that waits for the user to accept it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NextEditState {
    pub file_uri: String,
    pub prompt: String,
    /// This edit is itself the next edit of another one. There is only one per chain.
    pub follow_up: bool,
}

pub fn should_offer_next_edit(state: Option<&NextEditState>, accepted_file_uri: &str, enabled: bool) -> bool {
    enabled && state.is_some_and(|state| !state.follow_up && state.file_uri == accepted_file_uri)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines_of(targets: &[AssistTarget], kind: AssistKind) -> Vec<(usize, usize)> {
        targets.iter().filter(|target| target.kind == kind).map(|target| (target.start_line, target.end_line)).collect()
    }

    #[test]
    fn offers_to_generate_an_empty_file() {
        for text in ["", "  \n\n"] {
            let targets = find_assist_targets(text, "typescript");
            assert_eq!(lines_of(&targets, AssistKind::EmptyFile), [(0, 0)]);
            assert_eq!((targets.len(), targets[0].lens_line), (1, 0));
        }
    }

    #[test]
    fn finds_empty_todo_and_not_implemented_stubs_in_braces() {
        let source = r#"export function a(x: number) {
}

function b() { }

class C {
  run(y: string): void {
    // TODO: write me
  }
  real(z: number) {
    return z + 1;
  }
  nope() {
    throw new Error("not implemented");
  }
}
if (a) { }"#;
        let targets = find_assist_targets(source, "typescript");
        assert_eq!(lines_of(&targets, AssistKind::Stub), [(0, 1), (3, 3), (6, 8), (12, 14)]);
        // The TODO in a stub has no code lens of its own.
        assert_eq!(targets.len(), 4);
    }

    #[test]
    fn finds_python_stubs() {
        let source = "def a(x):\n    pass\n\ndef b(x):\n    \"\"\"Doc.\"\"\"\n    raise NotImplementedError\n\ndef c(x):\n    return x * 2";
        assert_eq!(lines_of(&find_assist_targets(source, "python"), AssistKind::Stub), [(0, 1), (3, 5)]);
    }

    #[test]
    fn finds_todo_comments_with_the_lines_after_them() {
        let source = "const a = 1;\n// TODO: validate input\nconst b = a;\n\n# fixme handle errors\nx = 2";
        let targets = find_assist_targets(source, "typescript");
        assert_eq!(lines_of(&targets, AssistKind::Todo), [(1, 2), (4, 5)]);
        assert_eq!(targets.len(), 2);
        assert!(targets[0].prompt.contains("validate input"));
    }

    #[test]
    fn leaves_loops_conditions_and_catch_blocks() {
        assert_eq!(find_assist_targets("try {\n  x();\n} catch (e) {}\nwhile (a) {}\nfor (;;) {}\n", "typescript"), []);
    }

    #[test]
    fn takes_the_smallest_target_at_a_line() {
        let targets = find_assist_targets("class C {\n  m() {\n  }\n}\n// TODO: x\nfoo();\n", "typescript");
        let kind = |line| target_at_line(&targets, line).map(|target| target.kind);
        assert_eq!((kind(1), kind(5), kind(3)), (Some(AssistKind::Stub), Some(AssistKind::Todo), None));
    }

    #[test]
    fn offers_the_next_edit_once_for_the_same_file() {
        let state = NextEditState { file_uri: "file:///a.ts".into(), prompt: "p".into(), follow_up: false };
        assert!(should_offer_next_edit(Some(&state), "file:///a.ts", true));
        assert!(!should_offer_next_edit(Some(&state), "file:///b.ts", true));
        assert!(!should_offer_next_edit(Some(&state), "file:///a.ts", false));
        assert!(!should_offer_next_edit(Some(&NextEditState { follow_up: true, ..state }), "file:///a.ts", true));
        assert!(!should_offer_next_edit(None, "file:///a.ts", true));
    }

    #[test]
    fn asks_for_at_most_one_change() {
        assert!(next_edit_prompt("rename x").contains("at most ONE"));
    }
}
