// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a view does (`knoxGuiController.ts`). Each area has its module: its operations are methods of [`Controller`],
//! and what they remember that is not drawn is in its `Work`.

mod checkpoints;
mod code_blocks;
mod composer;
mod config;
mod events;
mod find;
mod memory;
mod models;
mod org;
mod panels;
mod persistence;
mod recipes;
mod sessions;
mod shared_turn;
mod stream;
#[cfg(test)]
mod tests;
mod tools;

pub use self::panels::BatchAction;
pub use self::recipes::RecipeChoice;

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use futures::FutureExt;
use futures::future::BoxFuture;
use knox_types::protocol::Request;
use knox_types::{CancellationToken, ToastType};
use knox_util::i18n::Args;
use knox_util::log::Logger;
use knox_util::messenger::Messenger;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{AbortHandle, JoinHandle};

use crate::TEXTS;
use crate::host::ViewHost;
use crate::state::{Route, State};
use crate::store::Store;

use stream::Submit;

const LOG: Logger = Logger("ui");

/// Delayed work of which only the newest counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Timer {
    MentionSearch,
    OpenFiles,
    HistorySearch,
    PendingFiles,
    FocusEdit,
    MemoryChanged,
    MemorySearch,
    MemorySessionSearch,
    MemoryGraphSearch,
    MemoryError,
    MemoryNotice,
    MemorySaved,
    MemoryResult,
    CheckpointSearch,
    CheckpointRestored,
    CheckpointFileRestored,
    CheckpointCopied,
    CheckpointConfigSaved,
}

/// What the areas remember between their operations.
#[derive(Default)]
struct Work {
    timers: HashMap<Timer, AbortHandle>,
    /// `knox.gui.uiState` as this view wrote it last.
    own_ui: Option<String>,
    checkpoints: checkpoints::Work,
    composer: composer::Work,
    config: config::Work,
    events: events::Work,
    memory: memory::Work,
    models: models::Work,
    org: org::Work,
    panels: panels::Work,
    recipes: recipes::Work,
    sessions: sessions::Work,
    stream: stream::Work,
    turn: shared_turn::Work,
}

/// One view: the chat, or History, Memory, the Checkpoint Graph, Settings or the Department.
///
/// The window draws `store` and calls the methods here. Those that are `async` go through [`Self::run`].
pub struct Controller {
    pub store: Store<State>,
    host: Arc<dyn ViewHost>,
    messenger: Arc<Messenger>,
    runtime: Handle,
    closed: CancellationToken,
    calls: mpsc::UnboundedSender<BoxFuture<'static, ()>>,
    events: mpsc::UnboundedSender<shared_turn::TurnMessage>,
    work: Mutex<Work>,
    saver: Mutex<Option<JoinHandle<()>>>,
}

impl Controller {
    /// Opens a view and loads what it shows. `route` pins every view but the chat to its page. The view works until
    /// [`Self::close`], even when nothing holds it any more.
    pub fn start(route: Option<Route>, host: Arc<dyn ViewHost>, messenger: Arc<Messenger>, runtime: Handle) -> Arc<Self> {
        let mut state = State::default();
        persistence::restore(host.as_ref(), &mut state);
        if let Some(route) = route {
            state.lock(route);
        }
        let (calls, queue) = mpsc::unbounded_channel();
        let closed = CancellationToken::new();
        runtime.spawn(start_calls(queue, closed.clone()));
        let (events, turn_events) = mpsc::unbounded_channel();
        let (store, work, saver) = (Store::new(state), Mutex::default(), Mutex::default());
        let controller = Arc::new(Self { store, host, messenger, runtime, closed, calls, events, work, saver });
        let saver = controller.runtime.spawn(controller.clone().watch(controller.store.changes(), persistence::Saver::new(&controller)));
        *controller.saver.lock().unwrap_or_else(PoisonError::into_inner) = Some(saver);
        controller.listen_to_storage();
        controller.run(|this| this.draw_events(turn_events));
        controller.run(|this| async move { this.setup().await });
        controller
    }

    /// Ends the view: its running operations stop, and what the user would lose is stored. Requests that began already
    /// come to their end.
    pub async fn close(&self) {
        self.closed.cancel();
        let saver = self.saver.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(Err(error)) = futures::future::OptionFuture::from(saver).await {
            LOG.error(format!("The view could not store its state: {error}"));
        }
    }

    /// Starts an operation on Knox's runtime. It ends with the view.
    pub fn run<F: Future<Output = ()> + Send + 'static>(self: &Arc<Self>, task: impl FnOnce(Arc<Self>) -> F) -> AbortHandle {
        let (task, closed) = (task(self.clone()), self.closed.clone());
        let task = async move {
            tokio::select! {
                biased;
                () = closed.cancelled() => {}
                () = task => {}
            }
        };
        self.runtime.spawn(task).abort_handle()
    }

    fn work(&self) -> MutexGuard<'_, Work> {
        self.work.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `task` after `delay`, and in place of what `timer` waits for.
    fn after<F: Future<Output = ()> + Send + 'static>(self: &Arc<Self>, timer: Timer, delay: Duration, task: impl FnOnce(Arc<Self>) -> F + Send + 'static) {
        let handle = self.run(|this| async move {
            tokio::time::sleep(delay).await;
            task(this).await;
        });
        if let Some(previous) = self.work().timers.insert(timer, handle) {
            previous.abort();
        }
    }

    fn stop_timer(&self, timer: Timer) {
        if let Some(previous) = self.work().timers.remove(&timer) {
            previous.abort();
        }
    }

    /// Asks the core or the host. Requests start in the order of these calls, those of [`Self::post`] included, and one
    /// that began goes on when nobody waits for it any more.
    fn ask<R: Request>(&self, request: R) -> impl Future<Output = Result<R::Response>> + Send + use<R> {
        let (answer, answered) = oneshot::channel();
        let messenger = self.messenger.clone();
        let call = async move {
            if answer.send(messenger.request(request).await).is_err() {
                LOG.debug(format!("Nobody waited for {}", R::NAME));
            }
        };
        // Without a receiver the call is dropped, and `answer` with it.
        _ = self.calls.send(call.boxed());
        async move { answered.await.context("The view is closed")? }
    }

    async fn ask_within<R: Request>(&self, limit: Duration, request: R) -> Result<R::Response> {
        tokio::time::timeout(limit, self.ask(request)).await.with_context(|| format!("{} took more than {} s", R::NAME, limit.as_secs_f32()))?
    }

    /// Sends a request that needs no answer.
    fn post<R: Request>(&self, request: R) {
        let messenger = self.messenger.clone();
        let call = async move {
            if let Err(error) = messenger.request(request).await {
                LOG.warn(format!("{}: {error:#}", R::NAME));
            }
        };
        if self.calls.send(call.boxed()).is_err() {
            LOG.debug(format!("{} came after the view closed", R::NAME));
        }
    }

    fn command(self: &Arc<Self>, id: &'static str) {
        self.run(|this| async move {
            if let Err(error) = this.host.execute_command(id, Vec::new()).await {
                LOG.warn(format!("{id}: {error:#}"));
            }
        });
    }

    fn text(&self, key: &str) -> String {
        self.text_with(key, &[])
    }

    fn text_with(&self, key: &str, args: Args) -> String {
        TEXTS.translate(self.store.read(|state| state.language), key, args)
    }

    /// Says something in a corner of the window.
    pub fn toast(self: &Arc<Self>, kind: ToastType, message: String) {
        self.run(|this| async move {
            if let Err(error) = this.host.ide().show_toast(kind, &message, &[]).await {
                LOG.warn(format!("showToast: {error:#}"));
            }
        });
    }
}

/// Starts the requests in order. Each then runs as a task of its own, so that a slow one holds up no other.
async fn start_calls(mut calls: mpsc::UnboundedReceiver<BoxFuture<'static, ()>>, closed: CancellationToken) {
    loop {
        let call = tokio::select! {
            call = calls.recv() => call,
            // What was asked before the end still starts: the last save, for example.
            () = closed.cancelled() => {
                calls.close();
                calls.recv().await
            }
        };
        let Some(mut call) = call else { return };
        if futures::poll!(&mut call).is_pending() {
            tokio::spawn(call);
        }
    }
}

/// The error for the user, without the chain below it.
fn message(error: &anyhow::Error) -> String {
    error.to_string()
}
