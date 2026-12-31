// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A small HTTP server on 127.0.0.1 for tests, also of other crates (feature `testing`). It keeps what it received.
#![expect(clippy::unwrap_used, clippy::expect_used, reason = "only tests use this")]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

#[derive(Clone, Debug, Default)]
pub struct Received {
    pub method: String,
    pub path: String,
    pub all_headers: Vec<(String, String)>,
    pub body: String,
}

impl Received {
    pub fn headers(&self, name: &str) -> Vec<&str> {
        self.all_headers.iter().filter(|(header, _)| header.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str()).collect()
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers(name).first().copied()
    }
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

#[derive(Clone, Debug)]
pub enum Reply {
    Full {
        status: u16,
        headers: Vec<(String, String)>,
        body: String,
    },
    /// Sends `body` of an event stream; then the connection stays open, or breaks.
    Open {
        body: String,
        drop: bool,
    },
    /// Never answers.
    Hang,
}

impl Reply {
    pub fn status(status: u16, body: impl Into<String>) -> Self {
        Self::Full { status, headers: Vec::new(), body: body.into() }
    }
    pub fn json(body: impl ToString) -> Self {
        Self::status(200, body.to_string()).with_header("content-type", "application/json")
    }
    pub fn sse(body: impl Into<String>) -> Self {
        Self::status(200, body).with_header("content-type", "text/event-stream")
    }
    /// One `data:` event per value, then `[DONE]`.
    pub fn events(values: &[serde_json::Value]) -> Self {
        Self::sse(values.iter().map(|value| format!("data: {value}\n\n")).collect::<String>() + "data: [DONE]\n\n")
    }
    pub fn sse_open(body: impl Into<String>) -> Self {
        Self::Open { body: body.into(), drop: false }
    }
    pub fn sse_dropped(body: impl Into<String>) -> Self {
        Self::Open { body: body.into(), drop: true }
    }
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        if let Self::Full { headers, .. } = &mut self {
            headers.push((name.into(), value.into()));
        }
        self
    }
}

type Handler = dyn Fn(&Received) -> Reply + Send + Sync;

#[derive(Default)]
struct State {
    received: Mutex<Vec<Received>>,
    closed: AtomicUsize,
}

pub struct Server {
    scheme: &'static str,
    port: u16,
    state: Arc<State>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Server {
    pub async fn start(handler: impl Fn(&Received) -> Reply + Send + Sync + 'static) -> Self {
        Self::listen(None, handler).await
    }

    pub async fn start_tls(tls: TlsAcceptor, handler: impl Fn(&Received) -> Reply + Send + Sync + 'static) -> Self {
        Self::listen(Some(tls), handler).await
    }

    async fn listen(tls: Option<TlsAcceptor>, handler: impl Fn(&Received) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(State::default());
        let scheme = if tls.is_some() { "https" } else { "http" };
        let (shared, handler): (_, Arc<Handler>) = (state.clone(), Arc::new(handler));
        let task = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let (state, handler, tls) = (shared.clone(), handler.clone(), tls.clone());
                tokio::spawn(async move {
                    match tls {
                        Some(tls) => {
                            if let Ok(socket) = tls.accept(socket).await {
                                serve(socket, &state, &*handler).await;
                            }
                        }
                        None => serve(socket, &state, &*handler).await,
                    }
                });
            }
        });
        Self { scheme, port, state, task }
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}://127.0.0.1:{}{path}", self.scheme, self.port)
    }
    pub fn all(&self) -> Vec<Received> {
        self.state.received.lock().unwrap().clone()
    }
    pub fn last(&self) -> Received {
        self.all().pop().expect("no request came in")
    }
    pub fn count(&self) -> usize {
        self.all().len()
    }
    /// Forgets the requests so far, for a test with very many.
    pub fn forget(&self) {
        self.state.received.lock().unwrap().clear();
    }

    /// Waits until the client closed `count` connections that were answered with [`Reply::Hang`] or an open stream.
    pub async fn wait_for_closed(&self, count: usize) {
        for _ in 0..200 {
            if self.state.closed.load(Ordering::SeqCst) >= count {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{} of {count} connections were closed", self.state.closed.load(Ordering::SeqCst));
    }
}

async fn serve(socket: impl AsyncRead + AsyncWrite + Unpin, state: &State, handler: &Handler) {
    let mut socket = BufReader::new(socket);
    while let Some(request) = read_request(&mut socket).await {
        let reply = handler(&request);
        state.received.lock().unwrap().push(request);
        match reply {
            Reply::Full { status, headers, body } => {
                let headers: String = headers.iter().map(|(name, value)| format!("{name}: {value}\r\n")).collect();
                let head = format!("HTTP/1.1 {status} Test\r\n{headers}content-length: {}\r\n\r\n", body.len());
                if socket.write_all(format!("{head}{body}").as_bytes()).await.is_err() {
                    return;
                }
            }
            Reply::Open { body, drop } => {
                let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";
                let _ = socket.write_all(format!("{head}{:x}\r\n{body}\r\n", body.len()).as_bytes()).await;
                let _ = socket.flush().await;
                if !drop {
                    wait_until_closed(&mut socket, state).await;
                }
                return;
            }
            Reply::Hang => return wait_until_closed(&mut socket, state).await,
        }
    }
}

async fn wait_until_closed(socket: &mut (impl AsyncRead + Unpin), state: &State) {
    let mut byte = [0];
    while matches!(socket.read(&mut byte).await, Ok(read) if read > 0) {}
    state.closed.fetch_add(1, Ordering::SeqCst);
}

async fn read_request(socket: &mut (impl AsyncBufReadExt + Unpin)) -> Option<Received> {
    let mut line = String::new();
    socket.read_line(&mut line).await.ok()?;
    let mut words = line.split_whitespace();
    let mut request = Received { method: words.next()?.into(), path: words.next()?.into(), ..Received::default() };
    loop {
        let mut line = String::new();
        socket.read_line(&mut line).await.ok()?;
        let Some((name, value)) = line.trim_end().split_once(':') else { break };
        request.all_headers.push((name.into(), value.trim().into()));
    }
    let length = request.header("content-length").and_then(|length| length.parse().ok()).unwrap_or(0);
    let mut body = vec![0; length];
    socket.read_exact(&mut body).await.ok()?;
    request.body = String::from_utf8(body).ok()?;
    Some(request)
}
