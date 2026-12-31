// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox inside the editor, without drawing anything (`extensions/knox/src/host`). The workbench implements [`Editor`],
//! which is small on purpose; what 2.x built on the extension API is here, on top of it.

mod debug;
pub mod editor;
pub mod ide;
pub mod inline_diff;
pub mod secrets;
mod terminal;
#[cfg(test)]
mod testing;

pub use editor::Editor;
pub use ide::EditorIde;

use knox_util::i18n::Dictionary;
use std::sync::LazyLock;
use tokio::runtime::{Builder, Runtime};

/// Knox's own threads, shared by all windows of the app: the workbench has no async runtime for files, processes and the
/// network. They end with the process.
pub fn runtime() -> &'static Runtime {
    static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| Builder::new_multi_thread().worker_threads(4).thread_name("knox").enable_all().build().expect("Knox's threads start"));
    &RUNTIME
}

macro_rules! locale {
    ($lang:literal) => {
        &[
            include_str!(concat!("../locales/", $lang, "/agent.json")),
            include_str!(concat!("../locales/", $lang, "/commands.json")),
            include_str!(concat!("../locales/", $lang, "/diff.json")),
            include_str!(concat!("../locales/", $lang, "/extension.json")),
            include_str!(concat!("../locales/", $lang, "/history.json")),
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
}
