// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Waits for the browser to come back with the code (`core/auth/knoxOAuth/loopback.ts`): an HTTP server on 127.0.0.1 that ends
//! with the first request of `/callback`.

use super::LOG;
use futures::StreamExt;
use futures::stream::FuturesUnordered;
use knox_types::CancellationToken;
use knox_types::protocol::oauth::OAuthErrorKind;
use knox_util::js;
use std::io;
use std::net::Ipv4Addr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub(super) const TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// More than a browser sends as the head of a request.
const LONGEST_HEAD: u64 = 64 * 1024;

/// Closes the window if the browser lets it, and takes the code out of the address.
const CLOSE_SCRIPT: &str = r#"<script>(function(){try{history.replaceState({},document.title,"/callback");}catch(e){}function closeWindow(){try{window.open("","_self");}catch(e){}try{window.close();}catch(e){}}closeWindow();window.addEventListener("load",closeWindow);setTimeout(closeWindow,50);})();</script>"#;

/// The texts of the page after the consent.
#[derive(Clone, Debug)]
pub struct CallbackPage {
    /// `en` or `zh-Hans`.
    pub lang: String,
    pub title: String,
    pub body: String,
}

impl CallbackPage {
    fn html(&self) -> String {
        let escape = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        let [lang, title, body] = [&self.lang, &self.title, &self.body].map(|text| escape(text));
        format!(
            "<!DOCTYPE html><html lang=\"{lang}\"><head><meta charset=\"utf-8\"><title>{title}</title>{CLOSE_SCRIPT}</head><body><p>{body}</p></body></html>"
        )
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

impl Callback {
    /// `None` for another path than `/callback`.
    fn parse(target: &str) -> Option<Self> {
        let target = target.split('#').next().unwrap_or_default();
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        if path != "/callback" {
            return None;
        }
        let decode = |text: &str| js::decode_uri_component(&text.replace('+', " ")).unwrap_or_else(|| text.to_string());
        let mut callback = Self::default();
        for pair in query.split('&') {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            match decode(name).as_str() {
                "code" => callback.code = Some(decode(value)),
                "state" => callback.state = Some(decode(value)),
                "error" => callback.error = Some(decode(value)),
                _ => {}
            }
        }
        Some(callback)
    }

    fn code(self, expected: ExpectedState<'_>) -> Result<String, OAuthErrorKind> {
        if self.state.map_or(expected.required, |state| state != expected.value) {
            return Err(OAuthErrorKind::StateMismatch);
        }
        if let Some(error) = self.error.filter(|error| !error.is_empty()) {
            if error == "access_denied" {
                return Err(OAuthErrorKind::Denied);
            }
            LOG.warn(format!("callback error={error}"));
            return Err(OAuthErrorKind::Exchange);
        }
        self.code.map(|code| js::trim(&code).to_string()).filter(|code| !code.is_empty()).ok_or(OAuthErrorKind::Exchange)
    }
}

#[derive(Clone, Copy)]
pub(super) struct ExpectedState<'a> {
    pub value: &'a str,
    /// Without this a callback may leave the state out, but not have another one.
    pub required: bool,
}

pub(super) async fn bind(port: u16) -> Result<TcpListener, OAuthErrorKind> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await.map_err(|error| {
        LOG.warn(format!("cannot listen on 127.0.0.1:{port}: {error}"));
        if error.kind() == io::ErrorKind::AddrInUse { OAuthErrorKind::PortInUse } else { OAuthErrorKind::BindFailed }
    })
}

pub(super) async fn wait_for_code(
    listener: TcpListener,
    expected: ExpectedState<'_>,
    page: &CallbackPage,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<String, OAuthErrorKind> {
    let html = page.html();
    let serve = async {
        // Browsers open connections ahead and send nothing on them, so none of them may hold up the others.
        let mut connections = FuturesUnordered::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok((socket, _)) => connections.push(answer(socket, &html)),
                    Err(error) => {
                        LOG.warn(format!("cannot accept the callback: {error}"));
                        return Err(OAuthErrorKind::BindFailed);
                    }
                },
                Some(callback) = connections.next() => match callback {
                    Ok(Some(callback)) => return Callback::code(callback, expected),
                    Ok(None) => {}
                    Err(error) => LOG.debug(format!("a connection broke off: {error}")),
                },
            }
        }
    };
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(OAuthErrorKind::Cancelled),
        code = tokio::time::timeout(timeout, serve) => code.unwrap_or(Err(OAuthErrorKind::Timeout)),
    }
}

/// Answers one request, and returns what it brought if it was the callback.
async fn answer(mut socket: TcpStream, html: &str) -> io::Result<Option<Callback>> {
    let mut head = Vec::new();
    let mut reader = (&mut socket).take(LONGEST_HEAD);
    while !head.windows(4).any(|end| end == b"\r\n\r\n") {
        if reader.read_buf(&mut head).await? == 0 {
            return Ok(None);
        }
    }
    let line = String::from_utf8_lossy(head.split(|byte| *byte == b'\r').next().unwrap_or_default()).into_owned();
    let callback = Callback::parse(line.split(' ').nth(1).unwrap_or_default());
    let (status, kind, body) = if callback.is_some() { ("200 OK", "text/html; charset=utf-8", html) } else { ("404 Not Found", "text/plain", "not found") };
    let response = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    let written = async {
        socket.write_all(response.as_bytes()).await?;
        socket.shutdown().await
    };
    // The code counts, also when the browser did not wait for the page.
    if let Err(error) = written.await {
        LOG.debug(format!("the callback page was not read: {error}"));
    }
    Ok(callback)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> CallbackPage {
        CallbackPage { lang: "en".into(), title: "A & B".into(), body: "<close>".into() }
    }

    async fn get(port: u16, target: &str) -> String {
        let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
        socket.write_all(format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: */*\r\n\r\n").as_bytes()).await.unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).await.unwrap();
        response
    }

    #[test]
    fn callbacks() {
        let some = |text: &str| Some(text.to_string());
        for (target, expected) in [
            ("/callback?code=a%20b&state=x+y#top", Some(Callback { code: some("a b"), state: some("x y"), error: None })),
            ("/callback?error=access_denied&error_description=no", Some(Callback { error: some("access_denied"), ..Callback::default() })),
            ("/callback?code=%zz&&x", Some(Callback { code: some("%zz"), ..Callback::default() })),
            ("/callback", Some(Callback::default())),
            ("/favicon.ico", None),
            ("/callback/more?code=a", None),
        ] {
            assert_eq!(Callback::parse(target), expected, "{target}");
        }
    }

    #[tokio::test]
    async fn the_code_of_a_callback() {
        use OAuthErrorKind::{Denied, Exchange, StateMismatch};
        for (target, required, expected) in [
            ("/callback?code=c&state=s", true, Ok("c")),
            ("/callback?code=c&state=other", true, Err(StateMismatch)),
            ("/callback?code=c", true, Err(StateMismatch)),
            ("/callback?code=c", false, Ok("c")),
            ("/callback?code=c&state=other", false, Err(StateMismatch)),
            ("/callback?error=access_denied&state=s", true, Err(Denied)),
            ("/callback?error=server_error&state=s", true, Err(Exchange)),
            ("/callback?code=%20&state=s", true, Err(Exchange)),
        ] {
            let listener = bind(0).await.unwrap();
            let address = listener.local_addr().unwrap();
            assert_eq!(address.ip(), Ipv4Addr::LOCALHOST);
            let cancel = CancellationToken::new();
            let (page, state) = (page(), ExpectedState { value: "s", required });
            let (code, shown) = tokio::join!(wait_for_code(listener, state, &page, TIMEOUT, &cancel), async {
                // A connection without a request, as browsers make them, and a request for something else.
                let _idle = TcpStream::connect(address).await.unwrap();
                assert!(get(address.port(), "/favicon.ico").await.ends_with("\r\n\r\nnot found"));
                get(address.port(), target).await
            });
            assert_eq!(code.as_deref().map_err(|kind| *kind), expected, "{target}");
            assert!(shown.starts_with("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n"), "{shown}");
            assert!(shown.contains("<title>A &amp; B</title><script>") && shown.ends_with("</script></head><body><p>&lt;close&gt;</p></body></html>"));
            assert!(TcpStream::connect(address).await.is_err(), "the port is free again");
        }
    }

    #[tokio::test]
    async fn waiting_ends_without_a_callback() {
        let state = ExpectedState { value: "s", required: true };
        let listener = bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_eq!(bind(port).await.unwrap_err(), OAuthErrorKind::PortInUse);
        let cancel = CancellationToken::new();
        assert_eq!(wait_for_code(listener, state, &page(), Duration::from_millis(20), &cancel).await, Err(OAuthErrorKind::Timeout));
        let listener = bind(port).await.unwrap();
        let page = page();
        let (code, ()) = tokio::join!(wait_for_code(listener, state, &page, TIMEOUT, &cancel), async { cancel.cancel() });
        assert_eq!(code, Err(OAuthErrorKind::Cancelled));
    }
}
