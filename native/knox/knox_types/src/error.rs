// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Structured tool failures (`core/tools/errors.ts`): codes, retryability, and the text the model sees.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{fmt, io};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ToolCallErrorCode {
    InvalidArguments,
    MissingRequiredParam,
    ToolNotFound,
    InvalidUri,
    InvalidFilePath,
    FileNotFound,
    FileAlreadyExists,
    PermissionDenied,
    ExecutionTimeout,
    IdeOperationFailed,
    NetworkError,
    FileSystemError,
    EncodingError,
    ContentTooLarge,
    InternalError,
    ConfigError,
    RateLimited,
    CircuitOpen,
    ConcurrencyConflict,
    /// The user or the system cancelled a running tool.
    Cancelled,
    ArgumentParseError,
    ResponseParseError,
}

impl ToolCallErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArguments => "INVALID_ARGUMENTS",
            Self::MissingRequiredParam => "MISSING_REQUIRED_PARAM",
            Self::ToolNotFound => "TOOL_NOT_FOUND",
            Self::InvalidUri => "INVALID_URI",
            Self::InvalidFilePath => "INVALID_FILE_PATH",
            Self::FileNotFound => "FILE_NOT_FOUND",
            Self::FileAlreadyExists => "FILE_ALREADY_EXISTS",
            Self::PermissionDenied => "PERMISSION_DENIED",
            Self::ExecutionTimeout => "EXECUTION_TIMEOUT",
            Self::IdeOperationFailed => "IDE_OPERATION_FAILED",
            Self::NetworkError => "NETWORK_ERROR",
            Self::FileSystemError => "FILE_SYSTEM_ERROR",
            Self::EncodingError => "ENCODING_ERROR",
            Self::ContentTooLarge => "CONTENT_TOO_LARGE",
            Self::InternalError => "INTERNAL_ERROR",
            Self::ConfigError => "CONFIG_ERROR",
            Self::RateLimited => "RATE_LIMITED",
            Self::CircuitOpen => "CIRCUIT_OPEN",
            Self::ConcurrencyConflict => "CONCURRENCY_CONFLICT",
            Self::Cancelled => "CANCELLED",
            Self::ArgumentParseError => "ARGUMENT_PARSE_ERROR",
            Self::ResponseParseError => "RESPONSE_PARSE_ERROR",
        }
    }

    /// `RETRYABLE_ERROR_CODES`.
    pub fn retryable(self) -> bool {
        matches!(self, Self::ExecutionTimeout | Self::IdeOperationFailed | Self::NetworkError | Self::FileSystemError | Self::RateLimited | Self::EncodingError)
    }

    /// `isToolInputError`: caused by what the model sent or by the user cancelling. A retry of the same call cannot
    /// succeed, and it never counts toward the circuit breaker.
    pub fn is_input_error(self) -> bool {
        matches!(
            self,
            Self::InvalidArguments
                | Self::MissingRequiredParam
                | Self::ToolNotFound
                | Self::InvalidUri
                | Self::InvalidFilePath
                | Self::FileNotFound
                | Self::FileAlreadyExists
                | Self::PermissionDenied
                | Self::ArgumentParseError
                | Self::ContentTooLarge
                | Self::Cancelled
        )
    }

    /// `toolErrorRecoveryHint`: one line of advice for errors the model must act on; empty for the others.
    pub fn recovery_hint(self) -> &'static str {
        match self {
            Self::ArgumentParseError => {
                "The arguments were not valid JSON (often a truncated call). Re-send one complete JSON object; for large files create a small skeleton and extend it with edits."
            }
            Self::ToolNotFound => "Call a tool by an exact name from the tool list.",
            Self::FileNotFound => "Check the path with builtin_glob or builtin_view_subdirectory, then retry with a workspace-relative path.",
            Self::InvalidArguments | Self::MissingRequiredParam => "Change the call before retrying; repeating the same arguments will fail the same way.",
            _ => "",
        }
    }
}

impl fmt::Display for ToolCallErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The buckets a tool-calling gateway scores, plus runtime failures (`ToolFailureCategory`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolFailureCategory {
    InvalidJson,
    UnknownName,
    SchemaMismatch,
    Execution,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallError {
    pub code: ToolCallErrorCode,
    pub message: String,
    pub tool_name: String,
    pub retryable: bool,
    #[serde(default)]
    pub context: Map<String, Value>,
}

impl fmt::Display for ToolCallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ToolCallError {}

impl ToolCallError {
    pub fn new(code: ToolCallErrorCode, tool_name: impl Into<String>, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), tool_name: tool_name.into(), retryable: code.retryable(), context: Map::new() }
    }

    pub fn retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }

    pub fn with(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.context.insert(key.to_string(), value.into());
        self
    }

    pub fn cancelled(tool_name: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(ToolCallErrorCode::Cancelled, tool_name, message)
    }

    /// `ToolCallError.from`: the error itself when it is one, else a classified wrapper of its message.
    pub fn from_error(error: &anyhow::Error, tool_name: &str) -> Self {
        if let Some(error) = error.downcast_ref::<Self>() {
            return error.clone();
        }
        let message = error.to_string();
        let (code, retryable) = classify_error(&message);
        Self { code, message, tool_name: tool_name.to_string(), retryable, context: Map::new() }
    }

    /// `toolFailureCategory`.
    pub fn category(&self) -> ToolFailureCategory {
        match self.context.get("category").and_then(Value::as_str) {
            Some("InvalidJson") => return ToolFailureCategory::InvalidJson,
            Some("UnknownName") => return ToolFailureCategory::UnknownName,
            Some("SchemaMismatch") => return ToolFailureCategory::SchemaMismatch,
            _ => {}
        }
        match self.code {
            ToolCallErrorCode::ArgumentParseError => ToolFailureCategory::InvalidJson,
            ToolCallErrorCode::ToolNotFound => ToolFailureCategory::UnknownName,
            ToolCallErrorCode::InvalidArguments | ToolCallErrorCode::MissingRequiredParam => ToolFailureCategory::SchemaMismatch,
            ToolCallErrorCode::Cancelled => ToolFailureCategory::Cancelled,
            _ => ToolFailureCategory::Execution,
        }
    }

    /// `formatToolErrorForModel`: `CODE: message`, plus the recovery hint when the message does not carry it already.
    pub fn for_model(&self) -> String {
        let prefix = format!("{}: ", self.code);
        let body = if self.message.starts_with(&prefix) { self.message.clone() } else { format!("{prefix}{}", self.message) };
        let hint = self.code.recovery_hint();
        if hint.is_empty() || body.contains(hint) { body } else { format!("{body}\n{hint}") }
    }
}

/// A word of `text` (JavaScript's `\b`: ASCII letters, digits and `_`).
fn has_word(text: &str, word: &str) -> bool {
    let is_word = |byte: Option<&u8>| byte.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
    text.match_indices(word).any(|(at, _)| {
        let bytes = text.as_bytes();
        !is_word(at.checked_sub(1).and_then(|before| bytes.get(before))) && !is_word(bytes.get(at + word.len()))
    })
}

/// What the error number at the end of `message` stands for. Rust writes it after the text of the system ("(os error 2)"), which Windows has
/// in the language of the user.
fn system_error(message: &str) -> Option<io::ErrorKind> {
    let (_, number) = message.rsplit_once("(os error ")?;
    let (number, _) = number.split_once(')')?;
    Some(io::Error::from_raw_os_error(number.parse().ok()?).kind())
}

/// `classifyError`: the code of an untyped error from its message. Deterministic input errors come before the transient
/// ones, or messages such as "use a workspace-relative path" are retried although they can never succeed.
pub fn classify_error(message: &str) -> (ToolCallErrorCode, bool) {
    let msg = message.to_lowercase();
    let any = |needles: &[&str]| needles.iter().any(|needle| msg.contains(needle));
    let system = system_error(&msg);
    let is_system = |kinds: &[io::ErrorKind]| system.is_some_and(|kind| kinds.contains(&kind));
    if any(&["cancelled", "canceled", "aborted"]) {
        return (ToolCallErrorCode::Cancelled, false);
    }
    if has_word(&msg, "not found") && has_word(&msg, "tool") {
        return (ToolCallErrorCode::ToolNotFound, false);
    }
    if any(&["failed to resolve file path", "could not find file", "does not exist", "enoent", "no such file"]) || is_system(&[io::ErrorKind::NotFound]) {
        return (ToolCallErrorCode::FileNotFound, false);
    }
    if any(&[
        "old_string",
        "new_string",
        "produced no changes",
        "nothing would change",
        "missing required",
        "cannot be empty",
        "invalid argument",
        "is not unique",
        "matches more than once",
    ]) {
        return (ToolCallErrorCode::InvalidArguments, false);
    }
    if any(&["eacces", "permission denied"]) || is_system(&[io::ErrorKind::PermissionDenied]) {
        return (ToolCallErrorCode::PermissionDenied, false);
    }
    if any(&["eexist", "already exists"]) || is_system(&[io::ErrorKind::AlreadyExists]) {
        return (ToolCallErrorCode::FileAlreadyExists, false);
    }
    let is_full = any(&["enospc", "disk full", "enomem", "no space left on device", "cannot allocate memory"]);
    if is_full || is_system(&[io::ErrorKind::StorageFull, io::ErrorKind::OutOfMemory]) {
        return (ToolCallErrorCode::FileSystemError, false);
    }
    let is_connection = is_system(&[io::ErrorKind::ConnectionRefused, io::ErrorKind::ConnectionReset, io::ErrorKind::TimedOut]);
    if any(&["econnrefused", "econnreset", "etimedout", "fetch failed", "connection refused", "connection reset"]) || is_connection || has_word(&msg, "network")
    {
        return (ToolCallErrorCode::NetworkError, true);
    }
    if any(&["timeout", "timed out"]) {
        return (ToolCallErrorCode::ExecutionTimeout, true);
    }
    if any(&["rate limit", "429", "too many requests"]) {
        return (ToolCallErrorCode::RateLimited, true);
    }
    let editor_gone = ["no active editor", "closed editor", "unavailable editor", "editor closed", "editor disposed", "editor unavailable"]
        .iter()
        .chain(&["editor is closed", "editor is disposed", "editor is unavailable"])
        .any(|phrase| has_word(&msg, phrase));
    if msg.contains("disposed") || editor_gone {
        return (ToolCallErrorCode::IdeOperationFailed, true);
    }
    if any(&["json", "unexpected token"]) {
        return (ToolCallErrorCode::ArgumentParseError, false);
    }
    (ToolCallErrorCode::InternalError, false)
}

fn type_of(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null | Value::Array(_) | Value::Object(_)) => "object",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
    }
}

/// `validateRequiredString`: the trimmed value of a required, non-empty string argument.
pub fn required_string(args: &Value, param: &str, tool_name: &str) -> Result<String, ToolCallError> {
    let value = args.get(param);
    let Some(text) = value.and_then(Value::as_str) else {
        let message = format!("Missing or invalid required parameter: \"{param}\" (expected non-empty string)");
        return Err(ToolCallError::new(ToolCallErrorCode::MissingRequiredParam, tool_name, message).with("param", param).with("receivedType", type_of(value)));
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(ToolCallError::new(ToolCallErrorCode::InvalidArguments, tool_name, format!("Parameter \"{param}\" cannot be empty")).with("param", param));
    }
    Ok(trimmed.to_string())
}

/// `validateOptionalNumber`: a number, or a string that starts with one (`parseInt`), within `min..=max`.
pub fn optional_number(args: &Value, param: &str, tool_name: &str, min: Option<f64>, max: Option<f64>) -> Result<Option<f64>, ToolCallError> {
    let invalid = |message: String| ToolCallError::new(ToolCallErrorCode::InvalidArguments, tool_name, message).with("param", param);
    let number = match args.get(param) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => {
            let text = text.trim();
            let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
            let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
            digits[..end].parse::<f64>().ok().map(|n| if text.starts_with('-') { -n } else { n })
        }
        Some(_) => None,
    };
    let Some(number) = number else {
        let got = args.get(param).map(|value| value.as_str().map_or_else(|| value.to_string(), str::to_string)).unwrap_or_default();
        return Err(invalid(format!("Parameter \"{param}\" must be a valid number, got: {got}")));
    };
    if let Some(min) = min.filter(|min| number < *min) {
        return Err(invalid(format!("Parameter \"{param}\" must be >= {min}, got: {number}")));
    }
    if let Some(max) = max.filter(|max| number > *max) {
        return Err(invalid(format!("Parameter \"{param}\" must be <= {max}, got: {number}")));
    }
    Ok(Some(number))
}
