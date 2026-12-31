// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The databases that `@database` and `@postgres` read for the model.
//!
//! PostgreSQL has a driver. Of the protocols of [`mysql`] and [`mssql`] only the small part is here that a list of tables and columns
//! needs. All of them only read, with limits of time and size, and with names that cannot leave their place in a statement. What a server
//! sends is untrusted: every length is checked against what is there, and the whole answer against [`MAX_ANSWER`].

mod entra;
pub(super) mod mssql;
pub(super) mod mysql;
mod ntlm;
pub(super) mod postgres;
mod postgres_settings;
#[cfg(test)]
pub(super) mod testing;
mod tls;
mod x509;

use super::params::Params;
use anyhow::{Context as _, Result, ensure};
use knox_util::js;
use serde_json::{Map, Value};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;

/// Unless the connection has a limit of its own.
const CONNECT_LIMIT: Duration = Duration::from_secs(10);
/// Of one statement.
const STATEMENT_LIMIT: Duration = Duration::from_secs(10);
/// Tables of a list.
const MAX_TABLES: usize = 1_000;
/// Of one value. A longer one is cut.
const MAX_VALUE_CHARS: usize = 10_000;
/// Bytes that a server may send in one connection.
const MAX_ANSWER: usize = 64 * 1024 * 1024;

trait Socket: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Socket for T {}
type Stream = Box<dyn Socket>;

/// Which tables a caller wants the columns of. The names always come all.
pub(super) type Wanted<'a> = &'a (dyn Fn(&str) -> bool + Sync);

/// The tables with what is known of their columns, in the order of the server.
pub(super) type Tables = Map<String, Value>;

async fn tcp(host: &str, port: u16) -> Result<TcpStream> {
    let stream = TcpStream::connect((host, port)).await.with_context(|| format!("Cannot connect to {host}:{port}"))?;
    stream.set_nodelay(true)?;
    Ok(stream)
}

/// A socket of this computer, which on Windows is a named pipe.
async fn socket(path: &str) -> Result<Stream> {
    #[cfg(unix)]
    let stream = tokio::net::UnixStream::connect(path).await;
    #[cfg(windows)]
    let stream = tokio::net::windows::named_pipe::ClientOptions::new().open(path);
    Ok(Box::new(stream.with_context(|| format!("Cannot connect to {path}"))?))
}

/// A variable of the environment; an empty one counts as missing.
fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn port(params: &Params, default: u16) -> Result<u16> {
    params.text("port").map_or(Ok(default), |port| port.parse().context("`port` is not a number"))
}

fn milliseconds(params: &Params, key: &str) -> Option<Duration> {
    params.number(key).filter(|limit| *limit > 0).map(|limit| Duration::from_millis(limit as u64))
}

async fn within<T>(limit: Duration, work: impl Future<Output = Result<T>>) -> Result<T> {
    timeout(limit, work).await.context("The server did not answer")?
}

/// Reads from a server that may send anything.
struct Incoming {
    left: usize,
}

impl Default for Incoming {
    fn default() -> Self {
        Self { left: MAX_ANSWER }
    }
}

impl Incoming {
    async fn read(&mut self, stream: &mut Stream, length: usize) -> Result<Vec<u8>> {
        self.left = self.left.checked_sub(length).context("The answer of the server is too long")?;
        let mut bytes = vec![0; length];
        stream.read_exact(&mut bytes).await.context("The server closed the connection")?;
        Ok(bytes)
    }
}

/// A message of a server, taken apart from the front.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(length).context("The answer of the server is cut off")?;
        self.0 = rest;
        Ok(taken)
    }

    /// A number of up to 8 bytes, the lowest first.
    fn number(&mut self, bytes: usize) -> Result<usize> {
        let number = self.take(bytes)?.iter().rev().fold(0_u64, |number, byte| number << 8 | u64::from(*byte));
        usize::try_from(number).context("A number of the server is too large")
    }

    /// Up to a zero, which is left out.
    fn until_zero(&mut self) -> Result<&'a [u8]> {
        let end = self.0.iter().position(|byte| *byte == 0).context("The answer of the server is cut off")?;
        let text = self.take(end)?;
        self.take(1)?;
        Ok(text)
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Escapes that are not valid stay as they are.
fn percent_decoded(text: &str) -> String {
    percent_encoding::percent_decode_str(text).decode_utf8_lossy().into_owned()
}

fn utf8(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// UTF-16, the low byte first.
fn utf16(bytes: &[u8]) -> Result<String> {
    ensure!(bytes.len().is_multiple_of(2), "A text of the server has half a character");
    Ok(String::from_utf16_lossy(&bytes.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect::<Vec<_>>()))
}

fn to_utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// A long value with its length instead of its end.
fn shortened(text: &str) -> String {
    let length = js::len(text);
    if length > MAX_VALUE_CHARS { format!("{}… ({length} characters)", js::truncate(text, MAX_VALUE_CHARS)) } else { text.to_string() }
}

/// An object as JavaScript orders it: names that are whole numbers come first, by their size.
fn object(entries: impl IntoIterator<Item = (String, Value)>) -> Map<String, Value> {
    let mut entries: Vec<_> = entries.into_iter().collect();
    let index = |name: &str| name.parse::<u32>().ok().filter(|number| *number != u32::MAX && number.to_string() == name);
    entries.sort_by_key(|(name, _)| index(name).map_or((true, 0), |number| (false, number)));
    entries.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_have_the_order_of_javascript() {
        let names = ["b", "10", "01", "-1", "4294967295", "a", "4294967294", "2", "1.5", ""];
        let sorted = object(names.map(|name| (name.to_string(), Value::Null)));
        assert_eq!(sorted.keys().collect::<Vec<_>>(), ["2", "10", "4294967294", "b", "01", "-1", "4294967295", "a", "1.5", ""]);
    }

    #[test]
    fn texts_and_numbers_of_a_server() {
        let mut bytes = Bytes(&[1, 2, 3, b'a', 0, 9]);
        assert_eq!((bytes.number(3).unwrap(), bytes.until_zero().unwrap()), (0x03_02_01, &b"a"[..]));
        assert!(bytes.until_zero().is_err() && bytes.take(2).is_err() && !bytes.is_empty());
        assert_eq!(bytes.number(1).unwrap(), 9);
        assert!(bytes.is_empty() && bytes.number(1).is_err());
        assert_eq!(utf16(&to_utf16("größe 😀")).unwrap(), "größe 😀");
        assert!(utf16(&[1]).is_err());
        assert_eq!((percent_decoded("a%20b%zz%C3%BC"), shortened("short").as_str()), ("a b%zzü".into(), "short"));
        assert!(shortened(&"x".repeat(10_001)).ends_with("x… (10001 characters)"));
    }
}
