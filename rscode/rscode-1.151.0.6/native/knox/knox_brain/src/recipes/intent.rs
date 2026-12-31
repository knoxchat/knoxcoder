// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-20: the fingerprint of a request, so that the same request in other words, or in Chinese, Japanese or Korean, finds
//! the same recipe (`intentFingerprint.ts`).
//!
//! It does not depend on case, spaces, punctuation or order; the fingerprint of a fingerprint is itself; paths, URLs and
//! numbers are placeholders; secrets are gone before anything is derived.

use knox_util::js;
use knox_util::redact::redact_secrets;
use regex::Regex;
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization as _;

const MAX_TOKENS: usize = 24;

const PLACEHOLDERS: [&str; 3] = ["url", "path", "num"];

fn is_stopword(word: &str) -> bool {
    matches!(
        word,
        "a" | "an"
            | "the"
            | "please"
            | "pls"
            | "can"
            | "could"
            | "would"
            | "will"
            | "you"
            | "i"
            | "me"
            | "my"
            | "we"
            | "us"
            | "our"
            | "want"
            | "wanna"
            | "need"
            | "like"
            | "to"
            | "of"
            | "for"
            | "in"
            | "on"
            | "into"
            | "with"
            | "and"
            | "or"
            | "then"
            | "also"
            | "just"
            | "now"
            | "so"
            | "it"
            | "this"
            | "that"
            | "some"
            | "new"
            | "called"
            | "named"
            | "is"
            | "be"
            | "do"
            | "help"
            | "should"
            | "let"
            | "lets"
            | "s"
            | "there"
            | "here"
    )
}

/// The one word for all words with a meaning.
fn canonical(word: &str) -> &str {
    match word {
        "add" | "make" | "build" | "generate" | "write" | "scaffold" | "implement" | "created" | "creating" | "setup" | "bootstrap" | "introduce"
        | "compose" => "create",
        "remove" | "drop" | "erase" | "deleted" | "uninstall" | "purge" => "delete",
        "renamed" => "rename",
        "repair" | "resolve" | "patch" | "fixed" | "debug" | "correct" => "fix",
        "change" | "modify" | "edit" | "updated" | "tweak" | "adjust" | "alter" => "update",
        "components" => "component",
        "hooks" => "hook",
        "tests" | "unittest" | "spec" | "specs" | "testcase" | "testcases" => "test",
        "functions" => "function",
        "classes" => "class",
        "pages" => "page",
        "routes" => "route",
        "endpoints" => "endpoint",
        "services" => "service",
        "modules" => "module",
        "buttons" => "button",
        "forms" => "form",
        "types" => "type",
        "files" => "file",
        "packages" | "dependency" | "dependencies" | "library" | "lib" => "package",
        "linter" | "eslint" => "lint",
        "prettier" | "formatting" | "fmt" => "format",
        "configuration" | "conf" => "config",
        "utility" | "helper" | "utils" => "util",
        "scripts" => "script",
        "signin" => "login",
        _ => word,
    }
}

/// Words of Chinese, Japanese and Korean with their English one, or nothing for a particle.
#[rustfmt::skip]
const CJK: &[(&str, &str)] = &[
    // Chinese
    ("帮我", ""), ("请你", ""), ("麻烦", ""), ("一下", ""), ("我想", ""), ("我要", ""), ("需要", ""), ("请", ""),
    ("一个", ""), ("这个", ""), ("那个", ""), ("新的", ""), ("叫做", ""), ("名为", ""), ("叫", ""), ("的", ""),
    ("吧", ""), ("吗", ""), ("了", ""), ("把", ""), ("给", ""), ("个", ""), ("并", ""), ("再", ""),
    ("单元测试", "test"), ("重命名", "rename"),
    ("创建", "create"), ("新建", "create"), ("添加", "create"), ("增加", "create"), ("生成", "create"),
    ("编写", "create"), ("写", "create"), ("做", "create"), ("实现", "create"),
    ("删除", "delete"), ("移除", "delete"), ("去掉", "delete"),
    ("修复", "fix"), ("修正", "fix"), ("调试", "fix"), ("修改", "update"), ("更新", "update"),
    ("更改", "update"), ("重构", "refactor"), ("安装", "install"), ("格式化", "format"),
    ("组件", "component"), ("按钮", "button"), ("表单", "form"), ("页面", "page"), ("路由", "route"),
    ("接口", "endpoint"), ("服务", "service"), ("模块", "module"), ("函数", "function"), ("测试", "test"),
    ("类型", "type"), ("文件", "file"), ("依赖", "package"), ("钩子", "hook"),
    ("配置", "config"), ("脚本", "script"), ("登录", "login"), ("登入", "login"),
    // Japanese
    ("してください", ""), ("ください", ""), ("お願い", ""),
    ("を", ""), ("に", ""), ("は", ""), ("が", ""), ("で", ""), ("と", ""), ("の", ""), ("も", ""), ("へ", ""),
    ("コンポーネント", "component"), ("インストール", "install"), ("パッケージ", "package"),
    ("作成", "create"), ("作って", "create"), ("作る", "create"), ("追加", "create"),
    ("削除", "delete"), ("除去", "delete"),
    ("直して", "fix"), ("変更", "update"),
    ("ボタン", "button"), ("ページ", "page"), ("フォーム", "form"), ("テスト", "test"),
    ("関数", "function"), ("ファイル", "file"), ("ルート", "route"),
    // Korean
    ("해주세요", ""), ("주세요", ""), ("해줘", ""),
    ("컴포넌트", "component"), ("패키지", "package"), ("업데이트", "update"),
    ("생성", "create"), ("만들", "create"), ("추가", "create"),
    ("삭제", "delete"), ("제거", "delete"),
    ("수정", "fix"), ("고치", "fix"), ("변경", "update"), ("설치", "install"),
    ("버튼", "button"), ("페이지", "page"), ("테스트", "test"),
    ("함수", "function"), ("파일", "file"), ("폼", "form"),
];

/// The longest first, so that a long word is not taken apart.
static CJK_BY_LENGTH: LazyLock<Vec<(&str, &str)>> = LazyLock::new(|| {
    let mut words = CJK.to_vec();
    words.sort_by_key(|(word, _)| Reverse(word.chars().count()));
    words
});
static HAS_CJK: LazyLock<Regex> = LazyLock::new(|| js::regex(r"[\u3400-\u9fff\uf900-\ufaff\u3040-\u30ff\uac00-\ud7af]"));
static URL: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\bhttps?:\/\/[^\s)]+"));
static PATH: LazyLock<Regex> = LazyLock::new(|| {
    js::regex(
        r"(?:[\w.@~-]+\/)+[\w.@-]+|\b[\w-]+\.(?:tsx?|jsx?|mjs|cjs|json|ya?ml|toml|md|css|scss|html|py|rs|go|java|kt|swift|rb|php|c|h|cpp|sh|sql|vue|svelte)\b",
    )
});
static TOKEN: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\$[a-z]+|[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}ー]+|[a-z0-9_]+"));

/// What a request asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fingerprint {
    /// The tokens with a space between them. This is what is stored.
    pub key: String,
    /// Sorted, each once.
    pub tokens: Vec<String>,
}

pub fn fingerprint(message: &str) -> Fingerprint {
    let text = redact_secrets(message).nfkc().collect::<String>().to_lowercase();
    let text = URL.replace_all(&text, " $$url ");
    let text = PATH.replace_all(&text, " $$path ");
    let mut text = drop_other_dollars(&mark_numbers(&text));
    if HAS_CJK.is_match(&text) {
        for (word, english) in CJK_BY_LENGTH.iter() {
            if text.contains(word) {
                text = text.replace(word, &if english.is_empty() { String::new() } else { format!(" {english} ") });
            }
        }
    }
    let mut tokens = BTreeSet::new();
    for raw in TOKEN.find_iter(&text).map(|found| found.as_str()) {
        if raw.starts_with('$') {
            tokens.insert(raw);
        } else if !is_stopword(raw) {
            let word = canonical(raw);
            // A lone letter says nothing.
            if !matches!(word.as_bytes(), [b'a'..=b'z' | b'_']) {
                tokens.insert(word);
            }
        }
    }
    let mut tokens: Vec<String> = tokens.into_iter().map(str::to_owned).collect();
    tokens.sort_by(|a, b| js::compare(a, b));
    tokens.truncate(MAX_TOKENS);
    Fingerprint { key: tokens.join(" "), tokens }
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// ` $num ` for every number that stands alone: `/(?<![\w$])\d+(?:\.\d+)?(?![\w])/g`.
fn mark_numbers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut before = None;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let starts = c.is_ascii_digit() && !before.is_some_and(|c| is_word(c) || c == '$');
        if starts && let Some(length) = number_length(rest) {
            out.push_str(" $num ");
            before = rest[..length].chars().next_back();
            rest = &rest[length..];
        } else {
            out.push(c);
            before = Some(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// The bytes of the number at the start of `text`: with its fraction, or else without.
fn number_length(text: &str) -> Option<usize> {
    let digits = |text: &str| text.len() - text.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let ends = |at: usize| !text[at..].starts_with(is_word);
    let whole = digits(text);
    let fraction = text[whole..].strip_prefix('.').map_or(0, digits);
    [whole + 1 + fraction, whole].into_iter().skip(usize::from(fraction == 0)).find(|at| ends(*at))
}

/// Only the placeholders keep their `$`.
fn drop_other_dollars(text: &str) -> String {
    let mut parts = text.split('$');
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let is_ours = PLACEHOLDERS.iter().any(|name| part.strip_prefix(name).is_some_and(|rest| !rest.starts_with(is_word)));
        // The text up to the next `$` decides, and a `$` is not part of a word.
        out.push(if is_ours { '$' } else { ' ' });
        out.push_str(part);
    }
    out
}

/// The paths that a message names, each once, for the overlap of files.
pub fn mentioned_paths(message: &str) -> Vec<String> {
    let text = redact_secrets(message);
    let mut seen = HashSet::new();
    PATH.find_iter(&text).map(|found| found.as_str()).filter(|path| seen.insert(path.to_lowercase())).map(str::to_owned).collect()
}

/// How much of the tokens two fingerprints share, 0 to 1.
pub fn similarity(a: &str, b: &str) -> f64 {
    let words = |key: &str| key.split(' ').filter(|word| !word.is_empty()).map(str::to_owned).collect::<HashSet<String>>();
    let (a, b) = (words(a), words(b));
    if a.is_empty() || b.is_empty() { 0.0 } else { crate::text::words::jaccard(&a, &b) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(message: &str) -> String {
        fingerprint(message).key
    }

    #[test]
    fn the_same_request_in_other_words() {
        assert_eq!(key("Please create a React component called Button"), "button component create react");
        for (a, b) in [
            ("Please create a React component called Button", "can you add the button React component"),
            ("Please create a React component called Button", "make a new  Button  react component!"),
            ("请帮我创建一个 React 组件 Button", "create a React component Button"),
            ("新建 Button 组件 react", "create a React component Button"),
            ("删除 login 页面", "请帮我移除一个 login page"),
            ("fix bug in src/app/main.ts line 42", "Fix bug in lib/other/util.ts line 7"),
            ("button component create", "CREATE   component\n button"),
            ("React コンポーネント Button を作成", "create a React component Button"),
            ("React 컴포넌트 Button 생성", "create a React component Button"),
            ("create a コンポーネント Button", "create a component Button"),
            ("add eslint 配置", "add eslint config"),
            ("setup a React component", "create a React component"),
            ("add eslint config", "add lint configuration"),
            ("prettier the file", "format the file"),
        ] {
            assert_eq!(key(a), key(b), "{a}");
        }
        assert_ne!(key("create Button component"), key("delete Button component"));
    }

    #[test]
    fn placeholders_and_secrets() {
        assert_eq!(fingerprint("fetch https://example.com/x 3 times").tokens, ["$num", "$url", "fetch", "times"]);
        assert!(!key("set key sk-abcdefghijklmnopqrstuvwxyz0123456789 in config").contains("abcdefghijklmnop"));
        assert_eq!(key(""), "");
        // An object of JavaScript finds its own methods under these words.
        assert_eq!(key("fix the constructor"), "constructor fix");
        assert_eq!(key("$5 $url2 1.5 1.5x v2 a.1"), "$num 5 5x url2 v2");
    }

    #[test]
    fn a_fingerprint_is_its_own_fingerprint() {
        for message in ["Create the Login page", "请创建 登录 页面 /src/a.ts 5", "  FIX   tests  "] {
            let once = key(message);
            assert_eq!(key(&once), once);
        }
    }

    #[test]
    fn similarity_is_the_shared_part() {
        assert_eq!(similarity("", "a"), 0.0);
        assert_eq!(similarity("a b", "a b"), 1.0);
        assert_eq!(similarity("a b", "b c"), 1.0 / 3.0);
    }
}
