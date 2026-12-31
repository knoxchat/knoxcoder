// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What Knox adds to the text editors of a window (`registerAllCodeLensProviders.ts`, `registerLanguageModelFeatures.ts`):
//! the light bulb's "Ask Knox", actions above functions, help in `.prompt` files and `config.yaml`, and ghost text.

use crate::completion::{self, InlineCompletions, PickModel, pick_model};
use crate::editor::Provider;
use crate::{Editor, Window, language};
use futures::FutureExt;
use knox_types::{Llm, ModelDescription};
use knox_util::log::Logger;
use std::sync::{Arc, Weak};
use tokio::sync::Notify;

const LOG: Logger = Logger("Knox");
const QUICK_ACTIONS_SETTING: &str = "knoxchat.enableQuickActions";
const EDIT_ASSISTS_SETTING: &str = "knoxchat.editAssist.codeLens";

/// Adds them, and keeps those that depend on the config and the settings current for as long as the window is open.
pub(crate) fn serve(window: &Arc<Window>, completions: Arc<InlineCompletions>) {
    let (editor, weak) = (window.editor.clone(), Arc::downgrade(window));
    let changed = Arc::new(Notify::new());
    for setting in [completion::ENABLED_SETTING, QUICK_ACTIONS_SETTING, EDIT_ASSISTS_SETTING] {
        let changed = changed.clone();
        editor.on_did_change_setting(setting, Arc::new(move || changed.notify_one()));
    }
    let mut configs = window.config.configs();
    crate::runtime().spawn(async move {
        for provider in [language::ask_knox, language::prompt_mentions, language::prompt_keys, language::prompt_links, language::config_links] {
            add(&*editor, provider(editor.clone())).await;
        }
        let mut actions = Slot::default();
        let mut assists = Slot::default();
        let mut ghost_text = Slot::default();
        loop {
            // Actions of the config that are switched off are not registered: their provider would ask for all symbols.
            let custom = configs.borrow_and_update().config.as_ref().and_then(|config| config.settings.experimental.as_ref()?.quick_actions.clone());
            let custom = (editor.setting(QUICK_ACTIONS_SETTING) == true).then(|| custom.unwrap_or_default());
            actions.set(&*editor, custom, |custom| language::quick_actions(editor.clone(), custom)).await;
            let assisted = (editor.setting(EDIT_ASSISTS_SETTING) != false).then_some(());
            assists.set(&*editor, assisted, |()| language::edit_assists(editor.clone())).await;
            let enabled = (editor.setting(completion::ENABLED_SETTING) == true).then_some(());
            ghost_text.set(&*editor, enabled, |()| completions.provider(editor.clone(), model_for_typing(weak.clone()))).await;
            tokio::select! {
                closed = configs.changed() => if closed.is_err() { return },
                () = changed.notified() => {}
            }
        }
    });
}

async fn add(editor: &dyn Editor, provider: Provider) -> Option<u64> {
    let method = provider.method;
    editor.add_provider(provider).await.inspect_err(|error| LOG.warn(format!("{method}: {error:#}"))).ok()
}

/// A provider that comes, goes and is replaced with what it is made of.
struct Slot<T> {
    of: Option<T>,
    handle: Option<u64>,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self { of: None, handle: None }
    }
}

impl<T: Clone + PartialEq> Slot<T> {
    async fn set(&mut self, editor: &dyn Editor, of: Option<T>, provider: impl FnOnce(T) -> Provider) {
        if self.of == of {
            return;
        }
        if let Some(handle) = self.handle.take() {
            drop(editor.remove_provider(handle).await);
        }
        if let Some(of) = of.clone() {
            self.handle = add(editor, provider(of)).await;
        }
        self.of = of;
    }
}

/// The model of the last request is kept, as each has its own connections.
fn model_for_typing(window: Weak<Window>) -> PickModel {
    let last: Arc<tokio::sync::Mutex<Option<(ModelDescription, Arc<dyn Llm>)>>> = Arc::default();
    Arc::new(move || {
        let (window, last) = (window.clone(), last.clone());
        async move {
            let window = window.upgrade()?;
            let config = window.config.config().await.ok()?;
            let preferred = window.editor.setting(completion::MODEL_SETTING);
            let description = pick_model(preferred.as_str().unwrap_or_default(), &config.settings)?;
            let mut last = last.lock().await;
            if let Some((_, model)) = last.as_ref().filter(|(of, _)| of == description) {
                return Some(model.clone());
            }
            let model = window.llm(description).await.inspect_err(|error| LOG.warn(format!("{error:#}"))).ok()?;
            *last = Some((description.clone(), model.clone()));
            Some(model)
        }
        .boxed()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Shared;
    use crate::testing::{FakeEditor, eventually, open_window};
    use knox_util::testing::{GlobalDir, TempDir};
    use serde_json::json;

    fn methods(editor: &FakeEditor) -> Vec<&'static str> {
        editor.providers.lock().unwrap().iter().flatten().map(|provider| provider.method).collect()
    }

    #[tokio::test]
    async fn what_a_setting_enables_comes_and_goes_with_it() {
        const GHOST_TEXT: &str = "$registerInlineCompletionsSupport";
        const LENSES: &str = "$registerCodeLensSupport";
        let (_home, dir) = (GlobalDir::new(), TempDir::new("providers"));
        let editor = Arc::new(FakeEditor::default());
        let shared = Arc::new(Shared::new(dir.path().to_owned(), editor.clone()));
        let (window, _events) = open_window(&shared, &editor);
        eventually(|| methods(&editor).len() == 6).await;
        assert!(!methods(&editor).contains(&GHOST_TEXT));
        editor.change_setting(EDIT_ASSISTS_SETTING, json!(false));
        eventually(|| !methods(&editor).contains(&LENSES)).await;
        editor.change_setting(completion::ENABLED_SETTING, json!(true));
        editor.change_setting(QUICK_ACTIONS_SETTING, json!(true));
        eventually(|| methods(&editor).contains(&GHOST_TEXT) && methods(&editor).contains(&LENSES)).await;
        editor.change_setting(completion::ENABLED_SETTING, json!(false));
        eventually(|| !methods(&editor).contains(&GHOST_TEXT)).await;
        assert!(methods(&editor).contains(&LENSES));
        drop(window);
    }
}
