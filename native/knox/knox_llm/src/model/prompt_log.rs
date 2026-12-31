// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the prompt log may hold: whole prompts, but no keys. 2.x wrote every header with its value.

use super::PromptLogger;
use crate::http::without_login;
use knox_types::RequestOptions;
use knox_util::redact::{REDACTED, redact_secrets};
use std::sync::Arc;

/// Headers whose values help to understand a request. Any other may hold a key, whatever its name.
const HARMLESS_HEADERS: &[&str] = &[
    "accept",
    "accept-encoding",
    "accept-language",
    "anthropic-beta",
    "anthropic-version",
    "cache-control",
    "content-encoding",
    "content-length",
    "content-type",
    "http-referer",
    "openai-beta",
    "user-agent",
    "x-title",
];

/// A log that blanks secrets in all it is given.
pub(super) fn without_secrets(log: PromptLogger) -> PromptLogger {
    Arc::new(move |text: &str| log(&redact_secrets(text)))
}

/// The options with the names of all headers, and without what may be a key or a password.
pub(super) fn safe_options(options: &RequestOptions) -> RequestOptions {
    let mut options = options.clone();
    for (name, value) in options.headers.iter_mut().flatten() {
        if !HARMLESS_HEADERS.contains(&name.to_ascii_lowercase().as_str()) {
            *value = REDACTED.into();
        }
    }
    options.proxy = options.proxy.map(|proxy| without_login(&proxy));
    if let Some(passphrase) = options.client_certificate.as_mut().and_then(|certificate| certificate.passphrase.as_mut()) {
        *passphrase = REDACTED.into();
    }
    options
}
