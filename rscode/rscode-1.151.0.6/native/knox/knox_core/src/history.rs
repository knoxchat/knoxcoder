// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The saved chats (`core/core/history.ts`).

use crate::Core;
use anyhow::Result;
use knox_config::sessions;
use knox_types::protocol::core::{HistoryDelete, HistoryList, HistoryLoad, HistorySave, HistorySearch};
use knox_util::paths::carried;
use std::sync::Arc;
use tokio::task::spawn_blocking;

/// Reads or writes files on a thread that may wait for them.
pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    Ok(spawn_blocking(carried(work)).await?)
}

pub(crate) fn serve(core: &Arc<Core>) {
    core.on(|_, request: HistoryList| async move { blocking(move || sessions::list(&request)).await });
    core.on(|_, request: HistorySearch| async move { blocking(move || sessions::search(&request)).await });
    core.on(|core, request: HistoryDelete| async move {
        // First the turn, which would go on with a chat that nobody can see.
        core.forget_session(&request.id).await;
        blocking(move || sessions::delete(&request.id)).await?
    });
    core.on(|_, request: HistoryLoad| async move { blocking(move || sessions::for_ui(sessions::load(&request.id))).await });
    core.on(|_, request: HistorySave| async move { blocking(move || sessions::save(&request.session)).await? });
}
