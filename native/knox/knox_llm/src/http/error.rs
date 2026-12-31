// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What went wrong with a request to a model, kept apart so that the agent can decide whether to try again.

use reqwest::header::HeaderMap;
use serde_json::Value;
use std::error::Error;
use std::{fmt, io};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LlmErrorKind {
    /// The caller cancelled. Never retried, never shown.
    Cancelled,
    /// No connection, or it broke before the answer was complete.
    Connection,
    Timeout,
    /// The server answered with an error status.
    Status,
    /// The server reported an error inside the stream, or sent something that cannot be read.
    Response,
}

/// Every failed request of this crate is one of these behind `anyhow::Error`; get it back with `downcast_ref`.
#[derive(Clone, Debug, PartialEq)]
pub struct LlmError {
    pub kind: LlmErrorKind,
    pub message: String,
    pub status: Option<u16>,
    /// The provider's own error code.
    pub code: Option<String>,
    /// The raw `Retry-After` header: seconds or an HTTP date.
    pub retry_after: Option<String>,
    /// The technical reason behind `message`, for the log.
    pub cause: Option<String>,
}

impl fmt::Display for LlmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error for LlmError {}

impl LlmError {
    pub fn new(kind: LlmErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into(), status: None, code: None, retry_after: None, cause: None }
    }

    pub fn cancelled() -> Self {
        Self::new(LlmErrorKind::Cancelled, "Request was aborted.")
    }

    pub fn status(status: u16, message: impl Into<String>, headers: &HeaderMap) -> Self {
        let retry_after = headers.get("retry-after").and_then(|value| value.to_str().ok()).map(str::to_string);
        Self { status: Some(status), retry_after, ..Self::new(LlmErrorKind::Status, message) }
    }

    pub fn is_cancelled(&self) -> bool {
        self.kind == LlmErrorKind::Cancelled
    }
}

/// Whether the caller cancelled, wherever the error came from.
pub fn is_cancelled(error: &anyhow::Error) -> bool {
    error.downcast_ref::<LlmError>().is_some_and(LlmError::is_cancelled)
}

/// The innermost reason of an error, which is the one that says something ("Connection refused (os error 111)").
pub(crate) fn root_cause(error: &(dyn Error + 'static)) -> String {
    let mut current = error;
    while let Some(source) = current.source() {
        current = source;
    }
    current.downcast_ref().and_then(plain_reason).unwrap_or_else(|| current.to_string())
}

/// What the system says of a broken connection, in the words of Unix. Windows has others, in the language of the user, and the retries and
/// the hints of the chat look for these.
fn plain_reason(error: &io::Error) -> Option<String> {
    let text = match error.kind() {
        io::ErrorKind::ConnectionRefused => "Connection refused",
        io::ErrorKind::ConnectionReset => "Connection reset by peer",
        io::ErrorKind::ConnectionAborted => "Connection reset: aborted by this computer",
        io::ErrorKind::BrokenPipe => "Broken pipe",
        io::ErrorKind::TimedOut => "Connection timed out",
        io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable | io::ErrorKind::NetworkDown => "The network is unreachable",
        _ => return None,
    };
    Some(format!("{text} (os error {})", error.raw_os_error()?))
}

/// JavaScript's `Boolean(value)`.
pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_connection_has_the_same_words_on_every_system() {
        #[cfg(windows)]
        const REFUSED: i32 = 10061;
        #[cfg(target_os = "macos")]
        const REFUSED: i32 = 61;
        #[cfg(not(any(windows, target_os = "macos")))]
        const REFUSED: i32 = 111;
        let error = anyhow::Error::new(io::Error::from_raw_os_error(REFUSED)).context("request to http://127.0.0.1:1 failed");
        assert_eq!(root_cause(error.as_ref()), format!("Connection refused (os error {REFUSED})"));
        assert_eq!(root_cause(&io::Error::other("it is odd")), "it is odd");
    }
}
