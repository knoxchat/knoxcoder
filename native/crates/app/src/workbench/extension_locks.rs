//! mainThreadExtensionLocks.ts and platform/extensions/common/extensionLock.ts. The workbench owns the
//! requests of its current host. The queue of each extension is shared by all windows of this app.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use futures::channel::oneshot;
use futures::future::{Shared, select};
use futures::FutureExt;
use gpui::{App, AppContext, Context, Global, Task};
use serde_json::{Value, json};

use super::Workbench;
use crate::commands::Outcome;

/// extensionHostProtocol.ts `extensionHostTerminationBudgetMs`.
const TERMINATION_BUDGET: Duration = Duration::from_secs(5);

/// A ticket is unique across hosts, even if they reuse the same call id. Only the first ticket
/// has no sender: it has already been granted. A waiter can leave without disturbing the order.
type Queue = BTreeMap<u64, Option<oneshot::Sender<Result<Value, Value>>>>;

#[derive(Default)]
struct ExtensionLockQueue {
    next: u64,
    queues: HashMap<String, Queue>,
}

impl Global for ExtensionLockQueue {}

struct Place {
    extension: String,
    ticket: u64,
}

#[derive(Default)]
pub(super) struct ExtensionLocks {
    requests: HashMap<String, Place>,
    drained: Option<Shared<Task<()>>>,
}

fn canceled() -> Value {
    // errors.ts `isCancellationError` checks both the name and the message after RPC.
    json!({ "$isError": true, "name": "Canceled", "message": "Canceled", "stack": "Canceled: Canceled" })
}

impl ExtensionLocks {
    fn acquire(&mut self, call: &str, extension: &str, cx: &mut App) -> Outcome {
        if self.drained.is_some() {
            return Outcome::Ready(Err(canceled()));
        }
        self.release(call, cx);
        let locks = cx.default_global::<ExtensionLockQueue>();
        locks.next += 1;
        let ticket = locks.next;
        let extension = extension.to_lowercase();
        let queue = locks.queues.entry(extension.clone()).or_default();
        self.requests.insert(call.to_owned(), Place { extension, ticket });
        if queue.is_empty() {
            queue.insert(ticket, None);
            Outcome::done()
        } else {
            let (grant, granted) = oneshot::channel();
            queue.insert(ticket, Some(grant));
            Outcome::Pending(granted)
        }
    }

    /// No extension holds a lock or waits for one.
    pub(super) fn is_idle(&self) -> bool {
        self.requests.is_empty()
    }

    fn release(&mut self, call: &str, cx: &mut App) {
        if let Some(place) = self.requests.remove(call) {
            Self::remove(place, cx);
        }
    }

    fn remove(place: Place, cx: &mut App) {
        let queues = &mut cx.global_mut::<ExtensionLockQueue>().queues;
        let queue = queues.get_mut(&place.extension).expect("a queued request");
        if let Some(waiter) = queue.remove(&place.ticket).expect("the request's place") {
            let _ = waiter.send(Err(canceled()));
        } else if let Some(mut next) = queue.first_entry() {
            let grant = next.get_mut().take().expect("only the holder has been granted");
            let _ = grant.send(Ok(Value::Null));
        } else {
            queues.remove(&place.extension);
        }
    }

    fn cancel_waiters(&mut self, cx: &mut App) {
        if self.requests.is_empty() {
            return;
        }
        let queues = &mut cx.global_mut::<ExtensionLockQueue>().queues;
        self.requests.retain(|_, place| {
            let queue = queues.get_mut(&place.extension).expect("a queued request");
            if queue[&place.ticket].is_none() {
                return true;
            }
            if let Some(Some(waiter)) = queue.remove(&place.ticket) {
                let _ = waiter.send(Err(canceled()));
            }
            false
        });
    }

    /// The local host cannot reconnect. On exit, release its waiters before its holders so none of
    /// its own tasks can be granted a lock on the way out.
    pub(super) fn dispose(&mut self, cx: &mut App) {
        self.cancel_waiters(cx);
        for (_, place) in self.requests.drain() {
            Self::remove(place, cx);
        }
        self.drained = None;
    }
}

impl Workbench {
    pub(crate) fn handle_extension_lock(&mut self, method: &str, args: &[Value], cx: &mut Context<Self>) -> Outcome {
        let Some(call) = args.first().and_then(Value::as_str) else { return Outcome::error("Missing extension lock call id") };
        if method == "$acquireExtensionLock" {
            let Some(extension) = args.get(1).and_then(Value::as_str) else { return Outcome::error("Missing extension id") };
            return self.extension_locks.acquire(call, extension, cx);
        }
        self.extension_locks.release(call, cx);
        Outcome::done()
    }

    /// `MainThreadExtensionLocks._drain`: stop granting immediately. Only a host holding a lock
    /// needs time to cancel its tasks. All shutdown callers share one deadline and one host call.
    pub(super) fn drain_extension_locks(&mut self, cx: &mut Context<Self>) -> Shared<Task<()>> {
        let locks = &mut self.extension_locks;
        if let Some(drained) = &locks.drained {
            return drained.clone();
        }
        locks.cancel_waiters(cx);
        let task = if locks.requests.is_empty() {
            Task::ready(())
        } else {
            let reply = self.host.call("ExtHostExtensionService", "$drainExtensionLocks", Vec::new());
            let timeout = cx.background_executor().timer(TERMINATION_BUDGET);
            cx.background_spawn(async move {
                let _ = select(reply, timeout).await;
            })
        };
        let drained = task.shared();
        locks.drained = Some(drained.clone());
        drained
    }
}

#[cfg(test)]
mod tests;
