// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Requests between the UI, the core and the editor host, in one process (`core/protocol/messenger`). The owner of a
//! request registers its handler; the caller does not know who that is. Answers are typed and nothing is serialized.

use std::any::Any;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, PoisonError, RwLock};

use anyhow::{Result, anyhow, bail};
use knox_types::protocol::Request;
use knox_types::protocol::events::{UiEvent, UiSink};

type Answer<R> = Pin<Box<dyn Future<Output = Result<<R as Request>::Response>> + Send>>;
struct Handler<R: Request>(Box<dyn Fn(R) -> Answer<R> + Send + Sync>);

pub struct Messenger {
    /// By `Request::NAME`; each value is an `Arc<Handler<R>>` of the request with that name.
    handlers: RwLock<HashMap<&'static str, Arc<dyn Any + Send + Sync>>>,
    ui: Arc<dyn UiSink>,
}

impl Messenger {
    pub fn new(ui: Arc<dyn UiSink>) -> Self {
        Self { handlers: RwLock::default(), ui }
    }

    /// Answers `R` from now on. Every request has one owner, so a second handler is a mistake in the wiring.
    pub fn on<R: Request, F: Future<Output = Result<R::Response>> + Send + 'static>(&self, handler: impl Fn(R) -> F + Send + Sync + 'static) {
        let handler: Handler<R> = Handler(Box::new(move |request| Box::pin(handler(request))));
        let previous = self.handlers.write().unwrap_or_else(PoisonError::into_inner).insert(R::NAME, Arc::new(handler));
        debug_assert!(previous.is_none(), "two handlers for {}", R::NAME);
    }

    pub fn handles(&self, name: &str) -> bool {
        self.handlers.read().unwrap_or_else(PoisonError::into_inner).contains_key(name)
    }

    pub async fn request<R: Request>(&self, request: R) -> Result<R::Response> {
        let handler = self.handlers.read().unwrap_or_else(PoisonError::into_inner).get(R::NAME).cloned();
        let Some(handler) = handler else { bail!("Nothing answers \"{}\"", R::NAME) };
        let handler = handler.downcast::<Handler<R>>().map_err(|_| anyhow!("Two requests are named \"{}\"", R::NAME))?;
        (handler.0)(request).await
    }

    /// Tells the UI.
    pub fn send(&self, event: UiEvent) {
        self.ui.send(event);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use knox_types::protocol::turn::{CancelChatTurn, OkReason, RecipeSetStatus};

    use super::*;

    #[tokio::test]
    async fn a_request_reaches_its_handler_and_events_reach_the_ui() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let seen = events.clone();
        let messenger = Messenger::new(Arc::new(move |event| seen.lock().unwrap().push(event)));
        messenger.on(|request: CancelChatTurn| async move { Ok(request.session_id == "s1") });
        assert!(messenger.request(CancelChatTurn { session_id: "s1".into() }).await.unwrap());
        assert!(messenger.handles("knox/cancelChatTurn") && !messenger.handles("knox/recipeSetStatus"));
        messenger.send(UiEvent::MemoryChanged);
        assert_eq!(*events.lock().unwrap(), [UiEvent::MemoryChanged]);
    }

    #[tokio::test]
    async fn a_failure_and_a_missing_handler_are_errors() {
        let messenger = Messenger::new(Arc::new(|_| {}));
        assert_eq!(messenger.request(RecipeSetStatus::default()).await.unwrap_err().to_string(), "Nothing answers \"knox/recipeSetStatus\"");
        messenger.on(|_: RecipeSetStatus| async { Err::<OkReason, _>(anyhow!("locked")) });
        assert_eq!(messenger.request(RecipeSetStatus::default()).await.unwrap_err().to_string(), "locked");
    }
}
