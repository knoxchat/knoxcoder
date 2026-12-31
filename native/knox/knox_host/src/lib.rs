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
pub mod checkpoints;
pub mod commands;
pub mod completion;
pub mod connect;
mod debug;
pub mod editor;
pub mod ide;
pub mod inline_diff;
pub mod language;
mod memory;
mod org;
pub mod output;
mod providers;
mod recipes;
pub mod secrets;
pub mod sign_in;
mod terminal;
#[cfg(test)]
mod testing;
pub mod tips;
pub mod window;

pub use connect::PROMPT_CHANNEL;
pub use editor::Editor;
pub use ide::EditorIde;
pub use knox_core::features::Features;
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

static RESOURCES: OnceLock<PathBuf> = OnceLock::new();

/// The folder with what comes with Knox beside the program: the grammars. The app says it once, when it starts.
pub fn set_resources(folder: PathBuf) {
    drop(RESOURCES.set(folder));
}

fn resources() -> PathBuf {
    RESOURCES.get().cloned().unwrap_or_default()
}

/// Sends Knox's requests through the proxy of the editor. `resolve` answers for a URL as a PAC script does.
pub fn set_proxy(resolve: fn(&str) -> Option<String>) {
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
    #[test]
    fn every_text_has_both_languages() {
        assert_eq!(super::TEXTS.untranslated(), Vec::<&str>::new());
        assert_eq!(super::TEXTS.t("ide.showLog"), "Show Log");
    }

    #[test]
    fn the_first_proxy_counts() {
        assert_eq!(super::proxy_url("PROXY proxy.example:3128;DIRECT").as_deref(), Some("http://proxy.example:3128"));
        assert_eq!(super::proxy_url("SOCKS5 127.0.0.1:1080").as_deref(), Some("socks5h://127.0.0.1:1080"));
        assert_eq!(super::proxy_url("DIRECT;PROXY other:1"), None);
        assert_eq!(super::proxy_url(""), None);
    }
}
