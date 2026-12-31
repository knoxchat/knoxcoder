// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Language providers written in Rust. The registry (`language_features.rs`) and the features that ask it see them as an
//! extension's: their handles are numbers no extension host gives, and a request for one is answered here instead of in
//! the host. A cancelled progress notification of Knox comes the same way.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, RwLock};

use futures::future::{BoxFuture, Either, select};
use knox_host::editor::{Answer, TextProvider};
use serde_json::{Value, json};

use crate::host_sync::HostMessage;

/// Extension hosts count their handles from 0.
const FIRST_HANDLE: u64 = 1 << 40;

static LAST_HANDLE: AtomicU64 = AtomicU64::new(FIRST_HANDLE);
static PROVIDERS: LazyLock<RwLock<HashMap<u64, Answer>>> = LazyLock::new(RwLock::default);

/// The handle to register a provider with.
pub fn add(answer: Answer) -> u64 {
    let handle = LAST_HANDLE.fetch_add(1, Ordering::Relaxed) + 1;
    PROVIDERS.write().unwrap().insert(handle, answer);
    handle
}

pub fn remove(handle: u64) {
    PROVIDERS.write().unwrap().remove(&handle);
}

pub fn is_native(handle: u64) -> bool {
    handle > FIRST_HANDLE
}

/// The texts that a window has for the read-only documents of a URI scheme, as `registerTextDocumentContentProvider` gives them.
#[derive(Clone, Default)]
pub struct TextProviders(Arc<RwLock<HashMap<&'static str, TextProvider>>>);

impl TextProviders {
    pub fn add(&self, scheme: &'static str, text: TextProvider) {
        self.0.write().unwrap().insert(scheme, text);
    }

    pub fn has(&self, scheme: &str) -> bool {
        self.0.read().unwrap().contains_key(scheme)
    }

    /// The text of a document by its `UriComponents`, on Knox's threads; `None` for a scheme of somebody else.
    pub fn text(&self, uri: &Value) -> Option<BoxFuture<'static, anyhow::Result<String>>> {
        let text = self.0.read().unwrap().get(uri["scheme"].as_str()?).cloned()?;
        Some(text(crate::uri::Uri::from_json(uri).ok()?.to_string(false)))
    }
}

/// An error as the extension host gives it.
fn host_error(error: &anyhow::Error) -> Value {
    json!({ "$isError": true, "name": "Error", "message": error.to_string(), "stack": "" })
}

/// Answers `message` when it is for a provider here, else gives it back.
pub fn answer(message: HostMessage) -> Option<HostMessage> {
    let handle = message.args.first().and_then(Value::as_u64).filter(|handle| is_native(*handle) && ["ExtHostLanguageFeatures", "ExtHostProgress"].contains(&message.proxy));
    let Some(handle) = handle else { return Some(message) };
    // `$release…` and the like: a provider here keeps nothing for the workbench.
    let Some(mut reply) = message.reply else { return None };
    let Some(answer) = PROVIDERS.read().unwrap().get(&handle).cloned() else {
        // Its registration went while the request was on its way.
        let _ = reply.send(Ok(Value::Null));
        return None;
    };
    let answered = answer(message.method, message.args);
    knox_host::runtime().spawn(async move {
        // A request nobody waits for any more is dropped.
        let result = match select(answered, reply.cancellation()).await {
            Either::Left((result, _)) => result,
            Either::Right(_) => return,
        };
        let _ = reply.send(result.map_err(|error| host_error(&error)));
    });
    None
}

/// Sends the text of a document to `reply` when it comes.
pub fn send_text(text: BoxFuture<'static, anyhow::Result<String>>, reply: futures::channel::oneshot::Sender<Result<Value, Value>>) {
    knox_host::runtime().spawn(async move {
        let _ = reply.send(text.await.map(Value::String).map_err(|error| host_error(&error)));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::channel::oneshot;

    fn message(handle: u64, reply: Option<oneshot::Sender<Result<Value, Value>>>) -> HostMessage {
        HostMessage { proxy: "ExtHostLanguageFeatures", method: "$provideCodeLenses", args: vec![json!(handle), json!("uri")], reply, cancellable: true, files: None, extensions: None }
    }

    fn ask(handle: u64) -> Result<Value, Value> {
        let (reply, receiver) = oneshot::channel();
        assert!(answer(message(handle, Some(reply))).is_none());
        futures::executor::block_on(receiver).unwrap()
    }

    #[test]
    fn a_provider_here_answers_and_the_others_stay_with_the_host() {
        let handle = add(Arc::new(|method, args| Box::pin(async move { if args[1] == "uri" { Ok(json!([method])) } else { anyhow::bail!("no") } })));
        assert_eq!(ask(handle), Ok(json!(["$provideCodeLenses"])));
        assert!(answer(message(handle, None)).is_none(), "a release has no answer");
        remove(handle);
        assert_eq!(ask(handle), Ok(Value::Null));
        assert!(answer(message(3, None)).is_some());
    }

    #[test]
    fn a_text_provider_gives_the_documents_of_its_scheme() {
        let texts = TextProviders::default();
        texts.add("knox-test", Arc::new(|uri| Box::pin(async move { if uri.ends_with("?gone") { anyhow::bail!("gone") } else { Ok(uri) } })));
        let uri = |query: &str| json!({ "scheme": "knox-test", "path": "/a b.rs", "query": query });
        let ask = |query: &str| {
            let (reply, receiver) = oneshot::channel();
            send_text(texts.text(&uri(query)).unwrap(), reply);
            futures::executor::block_on(receiver).unwrap()
        };
        assert_eq!(ask("left"), Ok(json!("knox-test:/a%20b.rs?left")));
        assert_eq!(ask("gone").unwrap_err()["message"], "gone");
        assert!(texts.has("knox-test") && texts.text(&json!({ "scheme": "git", "path": "/a" })).is_none());
    }

    #[test]
    fn a_failure_is_an_error_of_the_provider() {
        let handle = add(Arc::new(|_, _| Box::pin(async { anyhow::bail!("broken") })));
        assert_eq!(ask(handle).unwrap_err()["message"], "broken");
        remove(handle);
    }
}
