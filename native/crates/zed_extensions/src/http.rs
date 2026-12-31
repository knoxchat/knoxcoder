//! The extensions' HTTP requests through the port's client (`exthost::request`, proxy aware). It follows every
//! redirect and gives no response headers, and a stream serves a body that has arrived whole
//! (port/notes.md "Zed wasm host").

use std::time::Duration;

use exthost::request::{Request, Response, request};

/// How much of a buffered body one `next-chunk` hands out.
const CHUNK_SIZE: usize = 64 * 1024;

pub(crate) struct HttpRequest {
    pub body: Option<Vec<u8>>,
    pub headers: Vec<(String, String)>,
    pub method: &'static str,
    pub url: String,
}

/// The response of a successful request (2xx), else an error naming the status.
pub(crate) fn fetch(http_request: &HttpRequest) -> Result<Vec<u8>, String> {
    let headers: Vec<(&str, &str)> = http_request.headers.iter().map(|(name, value)| (name.as_str(), value.as_str())).collect();
    let response = request(&Request { body: http_request.body.as_deref(), headers: &headers, method: http_request.method, timeout: Duration::from_secs(60), url: &http_request.url })
        .map_err(|error| format!("{}: {error:#}", http_request.url))?;
    success(&http_request.url, response)
}

pub(crate) fn get(url: &str, headers: &[(&str, &str)]) -> Result<Vec<u8>, String> {
    let response = request(&Request { headers, ..Request::get(url) }).map_err(|error| format!("{url}: {error:#}"))?;
    success(url, response)
}

fn success(url: &str, response: Response) -> Result<Vec<u8>, String> {
    if response.is_success() {
        Ok(response.body)
    } else {
        Err(format!("{url}: the server answered {}", response.status))
    }
}

/// The resource behind `http-response-stream`.
pub struct ResponseStream {
    body: Vec<u8>,
    offset: usize,
}

impl ResponseStream {
    pub(crate) fn new(body: Vec<u8>) -> Self {
        ResponseStream { body, offset: 0 }
    }

    pub(crate) fn next_chunk(&mut self) -> Option<Vec<u8>> {
        if self.offset >= self.body.len() {
            return None;
        }
        let end = (self.offset + CHUNK_SIZE).min(self.body.len());
        let chunk = self.body[self.offset..end].to_vec();
        self.offset = end;
        Some(chunk)
    }
}
