// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which language code is in, by the names of VS Code's languages.

use knox_util::js;

/// The language of a file extension or of the word after ```` ``` ````.
pub fn of_name(name: &str) -> Option<&'static str> {
    Some(match name.to_lowercase().as_str() {
        "ts" | "tsx" | "cts" | "mts" | "typescript" => "typescript",
        "js" | "jsx" | "cjs" | "mjs" | "javascript" => "javascript",
        "py" | "pyi" | "python" => "python",
        "sh" | "bash" | "zsh" | "shell" | "shellscript" => "shellscript",
        "ps1" | "pwsh" | "powershell" => "powershell",
        "rs" | "rust" => "rust",
        "go" | "golang" => "go",
        "rb" | "ruby" => "ruby",
        "java" => "java",
        "kt" | "kotlin" => "kotlin",
        "swift" => "swift",
        "scala" => "scala",
        "c" | "h" => "c",
        "cpp" | "hpp" | "cc" | "hh" => "cpp",
        "cs" | "csharp" => "csharp",
        "php" => "php",
        "html" | "htm" => "html",
        "css" => "css",
        "scss" => "scss",
        "less" => "less",
        "json" => "json",
        "jsonc" => "jsonc",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        "xml" => "xml",
        "md" | "markdown" => "markdown",
        "sql" => "sql",
        "tex" | "latex" => "latex",
        "dockerfile" | "docker" => "dockerfile",
        "makefile" | "make" => "makefile",
        "vue" => "vue",
        "svelte" => "svelte",
        "diff" | "patch" => "diff",
        "objc" | "mm" => "objective-c",
        "pl" => "perl",
        "hs" => "haskell",
        "fs" => "fsharp",
        "clj" => "clojure",
        "ex" => "elixir",
        "erl" => "erlang",
        "jl" => "julia",
        _ => return None,
    })
}

/// By the extension; `Dockerfile` has none. A search result may have lines after the name: `a.rs (1-9)`.
pub fn of_file(path: &str) -> Option<&'static str> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    of_name(name.split(" (").next().unwrap_or(name).rsplit('.').next().unwrap_or_default())
}

/// The language of a code block in a reply.
pub fn of_fence(language: &str, filepath: Option<&str>) -> String {
    let language = js::trim(language).to_lowercase();
    if language.is_empty() {
        return filepath.and_then(of_file).unwrap_or("plaintext").into();
    }
    of_name(&language).map_or(language, Into::into)
}

/// The language of the code on a tool's card. `key` is the argument with the code. Markdown is shown as plain text.
pub fn of_card(filepath: &str, key: Option<&str>) -> &'static str {
    if matches!(key, Some("patch" | "diff")) {
        return "diff";
    }
    of_file(filepath).filter(|language| *language != "markdown").unwrap_or("plaintext")
}

/// Guesses from the first lines while a block without a language streams. `None` until they say enough; a caller keeps the
/// first answer.
pub fn sniff(code: &str) -> Option<&'static str> {
    let head = js::truncate(code, 2000).trim_start_matches(js::is_space);
    if head.is_empty() {
        return None;
    }
    if re!(r"(?i)^<!doctype html|^<\?xml").is_match(head) {
        return Some(if head.starts_with("<?") { "xml" } else { "html" });
    }
    let patterns = [
        ("html", re!(r"(?i)^<\/?[a-z][\w-]*(?:[\s>/]|$)")),
        ("shellscript", re!(r"^#!.*\b(?:ba|z|da)?sh\b|^(?:\$ |npm |npx |pnpm |yarn |git |cd |mkdir |curl |brew |sudo )")),
        ("json", re!(r#"^[{\[]\s*(?:"[^"\n]*"\s*:|[{\[\]"\d-]|$)"#)),
        ("go", re!(r"(?m)^package\s+\w+\s*$|^func\s+\w*\(")),
        ("rust", re!(r"(?m)^(?:fn\s+\w+|use\s+[\w:]+::|pub\s+(?:fn|struct|enum)\b|impl\b)")),
        ("python", re!(r"(?m)^(?:def\s+\w+\(|class\s+\w+(?:\([^)]*\))?:|from\s+[\w.]+\s+import\b|import\s+\w+\s*$|if\s+__name__)")),
        (
            "javascript",
            re!(
                r#"(?m)^(?:interface\s+\w+|type\s+\w+\s*=|enum\s+\w+|export\s+(?:default\s+)?(?:interface|type|enum|class|function|const|async)\b|import\s+.+\s+from\s+['"]|(?:const|let|var)\s+\w+\s*[:=]|(?:async\s+)?function\s*\w*\s*\()"#
            ),
        ),
    ];
    let is_script = re!(r"\b(?:const|let|var|function)\b").is_match(head);
    let found = patterns.iter().find(|(language, pattern)| pattern.is_match(head) && !(*language == "json" && is_script));
    match found.map(|(language, _)| *language) {
        Some("javascript") if re!(r"\b(?:interface|type\s+\w+\s*=|enum)\b|:\s*(?:string|number|boolean|void)\b").is_match(head) => Some("typescript"),
        Some(language) => Some(language),
        None => {
            let has_rule = re!(r"(?m)^(?:@(?:media|import|keyframes)\b|[.#:]?[\w-][\w\s.#:>,*-]*\{\s*$)").is_match(head);
            (has_rule && re!(r"(?m)^\s+[\w-]+\s*:\s*[^;]+;?\s*$").is_match(head)).then_some("css")
        }
    }
}

/// Whether a block offers Run: it names a shell, or it has no name and is one line or starts with a common command.
pub fn is_terminal(language: &str, code: &str) -> bool {
    if matches!(language.to_lowercase().as_str(), "bash" | "sh" | "zsh" | "shell" | "powershell" | "pwsh" | "fish") {
        return true;
    }
    const COMMANDS: [&str; 15] = ["npm", "pnpm", "yarn", "bun", "deno", "npx", "cd", "ls", "pwd", "pip", "python", "node", "git", "curl", "wget"];
    let code = js::trim(code);
    language.is_empty() && (!code.contains('\n') || COMMANDS.iter().any(|command| code.starts_with(command)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_files() {
        for (language, filepath, expected) in [
            ("ts", None, "typescript"),
            ("", Some("app.rs"), "rust"),
            ("rb", None, "ruby"),
            ("patch", None, "diff"),
            ("golang", None, "go"),
            ("mjs", None, "javascript"),
            ("", None, "plaintext"),
            ("Mermaid", None, "mermaid"),
        ] {
            assert_eq!(of_fence(language, filepath), expected, "{language}");
        }
        for (path, expected) in [
            ("App.vue", Some("vue")),
            ("Dockerfile", Some("dockerfile")),
            ("styles.less", Some("less")),
            ("Widget.svelte", Some("svelte")),
            ("src/a.rs (1-9)", Some("rust")),
            ("LICENSE", None),
        ] {
            assert_eq!(of_file(path), expected, "{path}");
        }
        assert_eq!((of_card("src/main.ts", None), of_card("README.md", None), of_card("a.ts", Some("patch"))), ("typescript", "plaintext", "diff"));
        assert!(is_terminal("bash", "ls") && !is_terminal("ts", "const x = 1") && is_terminal("", "git status\nls") && !is_terminal("", "a\nb"));
    }

    #[test]
    fn guesses() {
        for (code, expected) in [
            ("<form id=\"login-form\" novalidate>\n  <div class=\"field\">", Some("html")),
            ("{\n  \"name\": \"knox\"", Some("json")),
            ("def main():\n    pass", Some("python")),
            ("interface Foo {\n  a: string", Some("typescript")),
            ("const x = 1;", Some("javascript")),
            (".a {\n  color: red;\n}", Some("css")),
            ("pub fn x() {", Some("rust")),
            ("package main\n", Some("go")),
            ("$ ls", Some("shellscript")),
            ("<?xml version", Some("xml")),
            ("hello world", None),
            ("", None),
        ] {
            assert_eq!(sniff(code), expected, "{code}");
        }
    }
}
