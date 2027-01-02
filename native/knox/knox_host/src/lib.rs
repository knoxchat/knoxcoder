// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox inside the editor, without drawing anything (`extensions/knox/src/host`). The workbench implements [`Editor`],
//! which is small on purpose; what 2.x built on the extension API is here, on top of it.

/// A constant pattern in JavaScript's syntax and meaning ([`knox_util::js::regex`]), compiled once.
macro_rules! re {
    ($pattern:expr) => {{
        static PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| knox_util::js::regex($pattern));
        &*PATTERN
    }};
}

pub mod accounts;
mod agent;
pub mod api;
pub mod checkpoints;
pub mod commands;
pub mod completion;
pub mod connect;
mod debug;
pub mod editor;
pub mod ide;
pub mod inline_diff;
pub mod language;
pub mod lm;
mod memory;
mod org;
pub mod output;
mod providers;
mod recipes;
pub mod secrets;
pub mod sign_in;
mod terminal;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
pub mod tips;
pub mod window;

pub use connect::PROMPT_CHANNEL;
pub use editor::Editor;
pub use ide::EditorIde;
pub use knox_core::features::Features;
pub use knox_llm::http::{PasswordQuestion, ProxyLogin};
pub use knox_llm::model::PromptLogger;
pub use window::{Shared, Window};

use knox_util::i18n::Dictionary;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, OnceLock};
use tokio::runtime::{Builder, Runtime};

/// Knox's own threads, shared by all windows of the app: the workbench has no async runtime for files, processes and the
/// network. They end with the process.
pub fn runtime() -> &'static Runtime {
    static RUNTIME: LazyLock<Runtime> =
        LazyLock::new(|| Builder::new_multi_thread().worker_threads(4).thread_name("knox").enable_all().build().expect("Knox's threads start"));
    &RUNTIME
}

static GRAMMARS: OnceLock<PathBuf> = OnceLock::new();

/// The folder of the tree-sitter grammars. The app says it once, when it starts.
pub fn set_grammars(folder: PathBuf) {
    drop(GRAMMARS.set(folder));
}

/// Sends Knox's requests through the proxy of the editor. `resolve` answers for a URL as a PAC script does; `login` counts when
/// the proxy wants one.
pub fn set_proxy(resolve: fn(&str) -> Option<String>, login: Arc<dyn ProxyLogin>) {
    knox_llm::http::set_proxy_login(login);
    knox_llm::http::set_proxy_resolver(Arc::new(move |url| proxy_url(&resolve(url)?)));
}

/// The first entry of `PROXY host:port;DIRECT`; `None` = no proxy.
fn proxy_url(pac: &str) -> Option<String> {
    let (kind, address) = pac.split(';').next()?.trim().split_once(' ')?;
    let scheme = match kind {
        "PROXY" | "HTTP" => "http",
        "HTTPS" => "https",
        "SOCKS5" => "socks5h",
        "SOCKS" | "SOCKS4" => "socks4a",
        _ => return None,
    };
    Some(format!("{scheme}://{}", address.trim()))
}

macro_rules! locale {
    ($lang:literal) => {
        &[
            include_str!(concat!("../locales/", $lang, "/agent.json")),
            include_str!(concat!("../locales/", $lang, "/commands.json")),
            include_str!(concat!("../locales/", $lang, "/diff.json")),
            include_str!(concat!("../locales/", $lang, "/extension.json")),
            include_str!(concat!("../locales/", $lang, "/ui.json")),
        ]
    };
}

/// The texts of `host/`; the ones of the checkpoints are in `knox_checkpoints`.
pub static TEXTS: LazyLock<Dictionary> = LazyLock::new(|| Dictionary::new(locale!("en"), locale!("zh")));

#[cfg(test)]
mod tests {
    use knox_util::i18n::Dictionary;
    use regex::Regex;
    use std::path::{Path, PathBuf};

    #[test]
    fn every_text_has_both_languages() {
        const NAMES: &str = include_str!("../../../../extensions/builtin/knox/package.nls.json");
        assert_eq!(super::TEXTS.untranslated(), Vec::<&str>::new());
        assert_eq!(super::TEXTS.t("ide.showLog"), "Show Log");
        // The names of the commands and settings.
        let names = Dictionary::new(&[NAMES], &[include_str!("../../../../extensions/builtin/knox/package.nls.zh-cn.json")]);
        assert_eq!(names.untranslated(), Vec::<&str>::new());

        // A name or a description in the manifest itself has one language only.
        fn plain<'a>(value: &'a serde_json::Value, name: &str, found: &mut Vec<&'a str>) {
            match value {
                serde_json::Value::String(text) => {
                    let shown = matches!(name, "title" | "category" | "label")
                        || name.to_lowercase().ends_with("description")
                        || name.to_lowercase().ends_with("message")
                        || matches!(name, "enumDescriptions" | "markdownEnumDescriptions" | "enumItemLabels");
                    let key = text.strip_prefix('%').and_then(|text| text.strip_suffix('%'));
                    if shown && text != "Knox" && !key.is_some_and(|key| NAMES.contains(&format!("\"{key}\":"))) {
                        found.push(text);
                    }
                }
                serde_json::Value::Array(items) => items.iter().for_each(|item| plain(item, name, found)),
                serde_json::Value::Object(fields) => fields.iter().for_each(|(name, field)| plain(field, name, found)),
                _ => {}
            }
        }
        let manifest = serde_json::from_str(include_str!("../../../../extensions/builtin/knox/package.json")).unwrap();
        let mut found = Vec::new();
        plain(&manifest, "", &mut found);
        assert_eq!(found, Vec::<&str>::new());
    }

    /// Every `.rs` file below a folder that is not a test, with its text.
    fn sources(folder: &Path, found: &mut Vec<(PathBuf, String)>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, found);
            } else if path.extension().is_some_and(|extension| extension == "rs") && !path.to_string_lossy().contains("test") {
                let text = std::fs::read_to_string(&path).unwrap();
                found.push((path, text.split("#[cfg(test)]\nmod tests {").next().unwrap().into()));
            }
        }
    }

    #[test]
    fn what_the_user_is_told_is_translated() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let told = Regex::new(r#"\b(?:notify\(\s*(?:ToastType|Level)::\w+,|show_error\()\s*&?(?:format!\(|String::from\()?\s*"([A-Za-z][^"]*)""#).unwrap();
        let keys = Regex::new(r#"\b(?:TEXTS\.t(?:_with)?|inform)\(\s*"([^"]+)""#).unwrap();
        let (mut raw, mut unknown) = (Vec::new(), Vec::new());
        let is_known = |key: &str| [&super::TEXTS, &knox_checkpoints::TEXTS].iter().any(|texts| texts.key(key).is_some());
        for folder in ["src", "../knox_checkpoints/src"] {
            let mut files = Vec::new();
            sources(&here.join(folder), &mut files);
            assert!(files.len() > 10, "{folder}");
            for (file, source) in &files {
                raw.extend(told.captures_iter(source).map(|found| format!("{}: {}", file.display(), &found[1])));
                unknown.extend(keys.captures_iter(source).filter(|found| !is_known(&found[1])).map(|found| format!("{}: {}", file.display(), &found[1])));
            }
        }
        assert_eq!(raw, Vec::<String>::new(), "these need a key in the locales");
        assert_eq!(unknown, Vec::<String>::new(), "the user would see these keys");
    }

    #[test]
    fn the_first_proxy_counts() {
        assert_eq!(super::proxy_url("PROXY proxy.example:3128;DIRECT").as_deref(), Some("http://proxy.example:3128"));
        assert_eq!(super::proxy_url("SOCKS5 127.0.0.1:1080").as_deref(), Some("socks5h://127.0.0.1:1080"));
        assert_eq!(super::proxy_url("DIRECT;PROXY other:1"), None);
        assert_eq!(super::proxy_url(""), None);
    }
}
