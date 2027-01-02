// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox's requests use the proxy of the editor and its login (proxyResolver.ts `connectProxyResolver`, which did this for the
//! extension of 2.x).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use futures::channel::{mpsc, oneshot};
use knox_host::{PasswordQuestion, ProxyLogin};
use serde_json::json;

use super::super::proxy_auth::Credentials;
use super::editor::{Job, answer};
use super::*;

/// `http.proxySupport` is `off`. Requests are made on other threads, where no workbench is at hand.
static IS_OFF: AtomicBool = AtomicBool::new(false);
/// The open windows, the newest last. One of them has the login or asks for it.
static WINDOWS: Mutex<Vec<mpsc::UnboundedSender<Job>>> = Mutex::new(Vec::new());

pub(super) fn connect(window: mpsc::UnboundedSender<Job>) {
    WINDOWS.lock().unwrap().push(window);
    knox_host::set_proxy(resolve, Arc::new(EditorLogin));
}

pub(in crate::workbench) fn set_support(support: &str) {
    IS_OFF.store(support == "off", Ordering::Relaxed);
}

fn resolve(url: &str) -> Option<String> {
    if IS_OFF.load(Ordering::Relaxed) { None } else { exthost::request::resolve_proxy(url) }
}

struct EditorLogin;

impl EditorLogin {
    /// What `ask` finds in the newest window that is open.
    async fn ask(ask: impl FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>) -> Outcome + Send + 'static) -> Option<Value> {
        let (sender, receiver) = oneshot::channel();
        let job: Job = Box::new(move |workbench, window, cx| drop(sender.send(ask(workbench, window, cx))));
        {
            let mut windows = WINDOWS.lock().unwrap();
            windows.retain(|window| !window.is_closed());
            windows.last()?.unbounded_send(job).ok()?;
        }
        answer(receiver.await.ok()?).await.ok()
    }
}

#[async_trait::async_trait]
impl ProxyLogin for EditorLogin {
    async fn ticket(&self, proxy: &str) -> Option<String> {
        let proxy = json!(proxy);
        Self::ask(move |workbench, _, cx| workbench.lookup_kerberos_authorization(&proxy, cx)).await?.as_str().map(str::to_owned)
    }

    async fn password(&self, question: PasswordQuestion) -> Option<(String, String)> {
        let PasswordQuestion { host, port, realm, attempt } = question;
        let asked = json!({ "isProxy": true, "scheme": "basic", "host": host, "port": port, "realm": realm, "attempt": attempt });
        let found = Self::ask(move |workbench, window, cx| workbench.lookup_authorization(&asked, window, cx)).await?;
        let Credentials { username, password } = serde_json::from_value(found).ok()?;
        Some((username, password))
    }
}
