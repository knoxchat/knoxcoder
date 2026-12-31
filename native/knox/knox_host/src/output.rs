// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What Knox tells beside its pages: the output channels, the status bar entry of the judgments (K-007,
//! `memory/statusBar.ts`), and the notice about a second Knox (KN-121, `activation/marketplaceConflict.ts`).

use crate::editor::StatusItem;
use crate::{TEXTS, Window};
use anyhow::Result;
use knox_llm::Jev;
use knox_llm::jev::{Activity, Event, Runtime, config::is_gemini};
use knox_types::ToastType;
use knox_util::clock;
use serde_json::{Value, json};
use std::sync::{Arc, PoisonError};

/// The channel with what `knox_util::log` writes. The app fills it.
pub const LOG_CHANNEL: &str = "Knox";
const JUDGMENTS: &str = "Knox Judgments";
const JUDGMENTS_COMMAND: &str = "knoxchat.showJevLog";
const JUDGMENTS_SETTING: &str = "knoxchat.jev.showStatusBar";

/// Knox from the marketplace; the one that comes with the editor is `vscode.knox`. It does not start beside it.
const MARKETPLACE_KNOX: &str = "knoxchat.knoxchat";
const NOTICE_SHOWN: &str = "knox.marketplaceNoticeShown";

/// The entry of the status bar; `None` while the judgments are off or the user does not want it.
fn judgments_item(runtime: &Runtime, activity: Activity, is_wanted: bool) -> Option<StatusItem> {
    if !runtime.enabled || !is_wanted {
        return None;
    }
    let rests = activity.resting_until > clock::now_ms();
    let icon = if activity.in_flight > 0 {
        "sync~spin"
    } else if rests {
        "warning"
    } else {
        "pulse"
    };
    let model = if is_gemini(&runtime.model) { "Gemini" } else { "Jev" };
    Some(StatusItem {
        text: format!("$({icon}) {model}"),
        tooltip: TEXTS.t(if rests { "jev.statusBar.paused" } else { "jev.statusBar.tooltip" }),
        command: JUDGMENTS_COMMAND,
    })
}

impl Window {
    /// Shows what `jev` does in the status bar and in an output channel. The agent calls it once with the `Jev` it asks.
    pub fn show_judgments(self: &Arc<Self>, jev: Jev) {
        for entry in jev.log() {
            self.editor.append_output(JUDGMENTS, entry.to_string());
        }
        let window = Arc::downgrade(self);
        jev.observe(move |event| {
            let Some(window) = window.upgrade() else { return };
            match event {
                Event::Asked(entry) => window.editor.append_output(JUDGMENTS, entry.to_string()),
                Event::Configured | Event::Activity => window.judgments_changed(),
            }
        });
        *self.judgments.lock().unwrap_or_else(PoisonError::into_inner) = Some(jev);
        let window = Arc::downgrade(self);
        let changed = move || {
            if let Some(window) = window.upgrade() {
                window.judgments_changed();
            }
        };
        self.editor.on_did_change_setting(JUDGMENTS_SETTING, Arc::new(changed));
        self.judgments_changed();
    }

    fn judgments_changed(&self) {
        let Some(jev) = self.judgments.lock().unwrap_or_else(PoisonError::into_inner).clone() else { return };
        let is_wanted = self.editor.setting(JUDGMENTS_SETTING) != false;
        self.editor.set_judgments_item(judgments_item(&jev.runtime(), jev.activity(), is_wanted));
    }

    /// Offers once to uninstall the Knox of the marketplace. The app calls it when it knows the extensions.
    pub async fn tell_of_marketplace_knox(&self) -> Result<()> {
        if !self.editor.has_extension(MARKETPLACE_KNOX).await? || self.editor.global_state(NOTICE_SHOWN).await? == Some(json!(true)) {
            return Ok(());
        }
        // Before the answer, which may never come.
        self.editor.set_global_state(NOTICE_SHOWN, Some(json!(true))).await?;
        let uninstall = TEXTS.t("ext.uninstallMarketplaceKnox");
        let pressed = self.editor.notify(ToastType::Info, &TEXTS.t("ext.marketplaceBuiltinNotice"), std::slice::from_ref(&uninstall)).await?;
        if pressed.as_ref() == Some(&uninstall) {
            self.editor.run_command("workbench.extensions.uninstallExtension", vec![json!(MARKETPLACE_KNOX)]).await?;
        }
        Ok(())
    }
}

/// 2.x opened the developer tools, where its log was.
pub(crate) async fn show_log(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.editor.show_output(LOG_CHANNEL).await.map(|()| Value::Null)
}

pub(crate) async fn show_judgments_log(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.editor.show_output(JUDGMENTS).await.map(|()| Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Shared;
    use crate::testing::{FakeEditor, open_window};
    use knox_llm::oauth::session::SessionKeys;
    use knox_types::JevConfig;
    use knox_util::testing::{GlobalDir, TempDir};

    fn window(name: &str, editor: FakeEditor) -> ((GlobalDir, TempDir), Arc<FakeEditor>, Arc<Window>) {
        let (home, dir) = (GlobalDir::new(), TempDir::new(name));
        let editor = Arc::new(editor);
        let shared = Arc::new(Shared::new(dir.path().into(), editor.clone()));
        let (window, _) = open_window(&shared, &editor);
        ((home, dir), editor, window)
    }

    fn config(enabled: bool, model: Option<&str>) -> JevConfig {
        JevConfig { enabled: Some(enabled), model: model.map(String::from), ..JevConfig::default() }
    }

    #[test]
    fn the_judgments_are_in_the_status_bar_while_they_are_on() {
        let (_dir, editor, window) = window("judgments", FakeEditor::default());
        let jev = Jev::new(SessionKeys::default());
        window.show_judgments(jev.clone());
        let text = || editor.judgments.lock().unwrap().as_ref().map(|item| item.text.clone());
        assert_eq!(text(), None);
        jev.configure(Some(&config(true, None)), &[]);
        assert_eq!(text().as_deref(), Some("$(pulse) Jev"));
        jev.configure(Some(&config(true, Some("google/gemini-decision-1"))), &[]);
        assert_eq!(text().as_deref(), Some("$(pulse) Gemini"));
        editor.change_setting(JUDGMENTS_SETTING, json!(false));
        assert_eq!(text(), None);
        editor.change_setting(JUDGMENTS_SETTING, json!(true));
        assert!(text().is_some());
        jev.configure(Some(&config(false, None)), &[]);
        assert_eq!(text(), None);
        let held = Arc::downgrade(&window);
        drop(window);
        assert!(held.upgrade().is_none(), "the observer keeps no window open");
    }

    #[test]
    fn the_entry_says_when_jev_works_and_rests() {
        let jev = Jev::new(SessionKeys::default());
        jev.configure(Some(&config(true, None)), &[]);
        let item = |activity| judgments_item(&jev.runtime(), activity, true).unwrap();
        assert_eq!(item(Activity { in_flight: 1, ..Activity::default() }).text, "$(sync~spin) Jev");
        let resting = item(Activity { resting_until: clock::now_ms() + 60_000, ..Activity::default() });
        assert_eq!((resting.text.as_str(), resting.tooltip), ("$(warning) Jev", TEXTS.t("jev.statusBar.paused")));
        assert_eq!(item(Activity { resting_until: 1, ..Activity::default() }).text, "$(pulse) Jev");
    }

    #[tokio::test]
    async fn a_second_knox_is_told_of_once() {
        let (_dir, editor, one) = window(
            "marketplace",
            FakeEditor { extensions: vec![MARKETPLACE_KNOX], pressed: Some("Uninstall marketplace Knox".into()), ..FakeEditor::default() },
        );
        one.tell_of_marketplace_knox().await.unwrap();
        one.tell_of_marketplace_knox().await.unwrap();
        assert_eq!(editor.said(), ["Knox is built into KnoxCoder; you can uninstall the marketplace extension."]);
        assert_eq!(*editor.commands.lock().unwrap(), [("workbench.extensions.uninstallExtension".into(), vec![json!(MARKETPLACE_KNOX)])]);
        let (_dir, editor, alone) = window("no-marketplace", FakeEditor::default());
        alone.tell_of_marketplace_knox().await.unwrap();
        assert!(editor.said().is_empty() && editor.global.lock().unwrap().is_empty());
    }
}
