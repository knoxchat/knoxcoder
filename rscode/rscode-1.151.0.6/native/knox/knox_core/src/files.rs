// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What changes when files do: the config, and what `@` offers (`core/core/files.ts`).

use crate::{Core, lock};
use anyhow::Result;
use knox_config::config::is_assistant_file;
use knox_config::rules::RULES_FILE;
use knox_types::ToastType;
use knox_types::protocol::core::{DidChangeActiveTextEditor, FilesChanged, FilesClosed, FilesCreated, FilesDeleted, FilesOpened};
use knox_types::protocol::events::UiEvent;
use knox_util::i18n::t;
use knox_util::log::Logger;
use knox_util::{global_context, uri};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

const LOG: Logger = Logger("Files");

/// Files often come in numbers, so the list waits until there are no more.
const SUBMENU_REFRESH_DELAY: Duration = Duration::from_millis(1_500);
const SHOWS_TOAST: &str = "showConfigUpdateToast";

pub(crate) fn serve(core: &Arc<Core>) {
    core.on(|core, request: FilesChanged| async move {
        core.files_changed(&request.uris).await;
        Ok(())
    });
    core.on(|core, request: FilesCreated| async move { core.files_created(&request.uris).await });
    core.on(|core, request: FilesDeleted| async move {
        core.refresh_file_submenus(&request.uris);
        Ok(())
    });
    core.on(|core, request: FilesClosed| async move {
        core.messenger.send(UiEvent::FilesClosed { uris: request.uris });
        Ok(())
    });
    core.on(|_, _: FilesOpened| async move { Ok(()) });
    core.on(|_, _: DidChangeActiveTextEditor| async move { Ok(()) });
}

/// Prompt files, and the instructions that are part of the system prompt.
fn is_part_of_config(uri: &str) -> bool {
    uri.ends_with(".prompt") || uri.ends_with(RULES_FILE) || matches!(&*uri::basename(uri), "AGENTS.md" | "CLAUDE.md")
}

impl Core {
    /// Files changed on disk, or were saved in the editor: loads the config again when it is made of them.
    pub async fn files_changed(self: &Arc<Self>, uris: &[String]) {
        let profiles = self.config.profiles();
        let selected = profiles.profiles.iter().flatten().find(|profile| Some(&profile.id) == profiles.selected_profile_id.as_ref());
        let own = selected.and_then(|profile| profile.uri.as_deref());
        let is_config = own.is_some_and(|own| uris.iter().any(|changed| uri::equal(changed, own)));
        if is_config {
            let core = Arc::clone(self);
            self.spawn(async move { core.tell_about_config().await });
        }
        if is_config || uris.iter().any(|uri| is_part_of_config(uri)) {
            self.config.reload().await;
        }
    }

    pub async fn files_created(self: &Arc<Self>, uris: &[String]) -> Result<()> {
        self.refresh_file_submenus(uris);
        if uris.iter().any(|uri| is_assistant_file(uri)) {
            self.config.reload_profiles().await?;
        }
        Ok(())
    }

    async fn tell_about_config(&self) {
        if global_context::get(SHOWS_TOAST).unwrap_or(Value::Bool(true)) != Value::Bool(true) {
            return;
        }
        let never = t("dontShowAgain");
        match self.ide.show_toast(ToastType::Info, &t("configUpdated"), std::slice::from_ref(&never)).await {
            Ok(Some(answer)) if answer == never => {
                global_context::update(SHOWS_TOAST, Value::Bool(false));
            }
            Ok(_) => {}
            Err(error) => LOG.warn(format_args!("the user was not told that the config changed: {error:#}")),
        }
    }

    /// Offers other files after `@` when some came or went.
    pub fn refresh_file_submenus(&self, uris: &[String]) {
        if uris.is_empty() {
            return;
        }
        let messenger = Arc::clone(&self.messenger);
        let closed = self.closed.clone();
        let refresh = self.runtime.spawn(async move {
            if closed.run_until_cancelled(tokio::time::sleep(SUBMENU_REFRESH_DELAY)).await.is_some() {
                messenger.send(UiEvent::RefreshSubmenuItems { providers: Some(vec!["file".into(), "repo-map".into()]) });
            }
        });
        if let Some(earlier) = lock(&self.submenu_refresh).replace(refresh.abort_handle()) {
            earlier.abort();
        }
    }
}
