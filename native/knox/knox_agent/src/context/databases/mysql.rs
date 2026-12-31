// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The tables of a MySQL or MariaDB database: the login of the client protocol with the options of `mysql2`, and `SHOW` and `DESCRIBE`
//! with answers in text. The client never offers to send a file or to take several statements in one.

use super::tls::{Hints, Tls};
use super::{
    Bytes, CONNECT_LIMIT, Incoming, MAX_TABLES, STATEMENT_LIMIT, Stream, Tables, Wanted, milliseconds, object, percent_decoded, port, shortened, socket, tcp,
    utf8, within,
};
use crate::context::params::Params;
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use aws_lc_rs::rsa::{OAEP_SHA1_MGF1SHA1, OaepPublicEncryptingKey, PublicEncryptingKey};
use knox_util::i18n::t_with;
use knox_util::log::Logger;
use rustls::pki_types::SubjectPublicKeyInfoDer;
use rustls::pki_types::pem::PemObject;
use serde_json::{Map, Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use url::Url;

const LOG: Logger = Logger("databases");
const HINTS: Hints = Hints { ca: "ssl.ca", trust: "ssl.rejectUnauthorized: false", any_name: "ssl.verifyIdentity: false", off: "ssl: false" };

// What client and server can do (`CLIENT_…`).
const LONG_PASSWORD: u32 = 1;
const LONG_FLAG: u32 = 1 << 2;
const CONNECT_WITH_DB: u32 = 1 << 3;
const PROTOCOL_41: u32 = 1 << 9;
const SSL: u32 = 1 << 11;
const TRANSACTIONS: u32 = 1 << 13;
const SECURE_CONNECTION: u32 = 1 << 15;
const PLUGIN_AUTH: u32 = 1 << 19;
const PLUGIN_AUTH_LENENC: u32 = 1 << 21;
const MULTI_FACTOR: u32 = 1 << 28;
/// `utf8mb4_unicode_ci`
const CHARSET: u8 = 224;
/// A packet of this length goes on in the next one.
const LONGEST_PACKET: usize = 0xff_ffff;
const SCRAMBLE: usize = 20;
/// Of a table, which is as many as MySQL takes.
const MAX_COLUMNS: usize = 4096;

struct Settings {
    host: String,
    port: u16,
    socket: Option<String>,
    user: String,
    /// One for each factor.
    passwords: [String; 3],
    database: String,
    may_send_password: bool,
}

/// The options of a connection, and what its `uri` says for those that are missing. No error holds the URI.
fn with_uri(connection: &Params) -> Result<Params> {
    let Some(uri) = connection.text("uri") else { return Ok(connection.clone()) };
    let uri = Url::parse(&uri).map_err(|_| anyhow!("`uri` is not valid"))?;
    let mut options = Map::new();
    for (key, value) in uri.query_pairs() {
        options.insert(key.into_owned(), serde_json::from_str(&value).unwrap_or_else(|_| value.into()));
    }
    options.insert("host".into(), uri.host_str().map(|host| percent_decoded(host.trim_matches(['[', ']']))).into());
    options.insert("port".into(), uri.port().into());
    options.insert("user".into(), percent_decoded(uri.username()).into());
    options.insert("password".into(), percent_decoded(uri.password().unwrap_or_default()).into());
    options.insert("database".into(), percent_decoded(uri.path().trim_start_matches('/')).into());
    Ok(connection.with_defaults(options))
}

impl Settings {
    fn read(params: &Params) -> Result<Self> {
        let text = |key| params.text(key).unwrap_or_default();
        Ok(Self {
            host: params.text("host").unwrap_or_else(|| "localhost".into()),
            port: port(params, 3306)?,
            socket: params.text("socketPath"),
            user: text("user"),
            passwords: [params.text("password").unwrap_or_else(|| text("password1")), text("password2"), text("password3")],
            database: params.text("database").context("`database` of the connection is missing")?,
            may_send_password: params.flag("enableCleartextPlugin").unwrap_or(false),
        })
    }
}

/// The tables and views of the database, with the columns of the wanted ones.
pub(in crate::context) async fn tables(connection: &Params, wanted: Wanted<'_>) -> Result<Tables> {
    let params = with_uri(connection)?;
    let limit = milliseconds(&params, "connectTimeout").unwrap_or(CONNECT_LIMIT);
    let mut database = within(limit, Database::connect(&params)).await?;
    database.start_reading().await?;
    let mut tables = Tables::new();
    for mut row in database.rows("SHOW TABLES", MAX_TABLES).await? {
        let name = row.first_mut().and_then(Option::take).context("A table has no name")?;
        let columns = if wanted(&name) { database.columns(&name).await? } else { Map::new() };
        tables.insert(name, Value::Object(columns));
    }
    database.close().await;
    Ok(object(tables))
}

struct Database {
    stream: Stream,
    incoming: Incoming,
    /// Of the next packet of an exchange.
    number: u8,
    privacy: Privacy,
}

/// Who can read what goes to the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Privacy {
    Open,
    /// A socket of this computer.
    Local,
    Tls,
}

/// What the server says of itself.
struct Greeting {
    abilities: u32,
    scramble: Vec<u8>,
    method: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Method {
    Native,
    CachingSha2,
    Sha256,
    Clear,
}

/// The server's own words.
#[derive(Debug)]
struct Refusal(String);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refusal {}

/// `packet` begins behind its `0xff`.
fn refusal(mut packet: Bytes) -> anyhow::Error {
    let code = packet.number(2).unwrap_or_default();
    let message = packet.0.strip_prefix(b"#").and_then(|rest| rest.get(5..)).unwrap_or(packet.0);
    Refusal(if message.is_empty() { format!("The server reports error {code}") } else { utf8(message) }).into()
}

/// A length in one to nine bytes; `None` is NULL.
fn length(packet: &mut Bytes) -> Result<Option<usize>> {
    Ok(match packet.number(1)? {
        0xfb => None,
        0xfc => Some(packet.number(2)?),
        0xfd => Some(packet.number(3)?),
        0xfe => Some(packet.number(8)?),
        0xff => bail!("The answer of the server is damaged"),
        short => Some(short),
    })
}

fn with_length(bytes: &[u8]) -> Vec<u8> {
    let length = bytes.len();
    let mut out = match length {
        0..=0xfa => vec![length as u8],
        0xfb..=0xffff => [&[0xfc][..], &(length as u16).to_le_bytes()].concat(),
        _ => [&[0xfd][..], &(length as u32).to_le_bytes()[..3]].concat(),
    };
    out.extend(bytes);
    out
}

fn name(text: &str) -> String {
    format!("`{}`", text.replace('`', "``"))
}

impl Greeting {
    fn parse(packet: &[u8]) -> Result<Self> {
        let mut packet = Bytes(packet);
        match packet.number(1)? {
            10 => {}
            // It refuses this computer, or has too many connections.
            0xff => return Err(refusal(packet)),
            _ => bail!("The server is no MySQL server, or a very old one"),
        }
        packet.until_zero()?;
        packet.take(4)?;
        let mut scramble = packet.take(8)?.to_vec();
        packet.take(1)?;
        let low = packet.number(2)?;
        packet.take(3)?;
        let high = packet.number(2)?;
        let abilities = u32::try_from(low | high << 16)?;
        ensure!(abilities & (PROTOCOL_41 | SECURE_CONNECTION) == PROTOCOL_41 | SECURE_CONNECTION, "The server is too old");
        let all = packet.number(1)?;
        packet.take(10)?;
        let rest = packet.take(all.saturating_sub(8).max(13).min(packet.0.len()))?;
        scramble.extend(rest.iter().take(SCRAMBLE - 8));
        ensure!(scramble.len() == SCRAMBLE, "The answer of the server is cut off");
        let method = if abilities & PLUGIN_AUTH != 0 { packet.0.split(|byte| *byte == 0).next().map(utf8).unwrap_or_default() } else { String::new() };
        Ok(Self { abilities, scramble, method })
    }
}

impl Method {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "mysql_native_password" => Self::Native,
            "caching_sha2_password" => Self::CachingSha2,
            "sha256_password" => Self::Sha256,
            "mysql_clear_password" => Self::Clear,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Native => "mysql_native_password",
            Self::CachingSha2 => "caching_sha2_password",
            Self::Sha256 => "sha256_password",
            Self::Clear => "mysql_clear_password",
        }
    }

    /// Whether the server takes the password as it is.
    fn trusts(self, privacy: Privacy) -> bool {
        privacy == Privacy::Tls || (privacy == Privacy::Local && self == Self::CachingSha2)
    }

    /// The first answer to a scramble.
    fn answer(self, password: &str, scramble: &[u8], privacy: Privacy) -> Vec<u8> {
        let xor = |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(a, b)| a ^ b).collect();
        match self {
            Self::Native | Self::CachingSha2 if password.is_empty() => Vec::new(),
            Self::Native => {
                let once = Sha1::digest(password);
                xor(&once, &Sha1::digest([scramble, &Sha1::digest(once)].concat()))
            }
            Self::CachingSha2 => {
                let once = Sha256::digest(password);
                xor(&once, &Sha256::digest([&Sha256::digest(once)[..], scramble].concat()))
            }
            Self::Sha256 if !self.trusts(privacy) => vec![1],
            Self::Sha256 | Self::Clear => clear(password),
        }
    }
}

fn clear(password: &str) -> Vec<u8> {
    [password.as_bytes(), &[0]].concat()
}

/// The password for a server that sent its public key, because the connection is not private.
fn encrypted(password: &str, scramble: &[u8], key: &[u8]) -> Result<Vec<u8>> {
    ensure!(!scramble.is_empty(), "The answer of the server is cut off");
    let mixed: Vec<u8> = clear(password).iter().zip(scramble.iter().cycle()).map(|(a, b)| a ^ b).collect();
    let key = SubjectPublicKeyInfoDer::from_pem_slice(key).map_err(|_| anyhow!("The public key of the server is damaged"))?;
    let key = PublicEncryptingKey::from_der(&key).map_err(|_| anyhow!("The public key of the server cannot be used"))?;
    let key = OaepPublicEncryptingKey::new(key).map_err(|_| anyhow!("The public key of the server cannot be used"))?;
    let mut out = vec![0; key.ciphertext_size()];
    let written = key.encrypt(&OAEP_SHA1_MGF1SHA1, &mixed, &mut out, None).map_err(|_| anyhow!("The password is too long for the key of the server"))?.len();
    out.truncate(written);
    Ok(out)
}

impl Database {
    async fn connect(params: &Params) -> Result<Self> {
        let settings = Settings::read(params)?;
        let tls = Tls::from_setting(params.get("ssl"))?;
        let (stream, privacy): (Stream, _) = match &settings.socket {
            Some(path) => (socket(path).await?, Privacy::Local),
            None => (Box::new(tcp(&settings.host, settings.port).await?), Privacy::Open),
        };
        let mut database = Self { stream, incoming: Incoming::default(), number: 0, privacy };
        let greeting = Greeting::parse(&database.packet().await?)?;
        if let Some(tls) = tls {
            if greeting.abilities & SSL == 0 {
                bail!(t_with("databaseServerWithoutTls", &[("option", &HINTS.off)]));
            }
            database.send(&greeting.introduction(Privacy::Tls)).await?;
            let stream = Box::new(tls.connect(database.stream, &settings.host, &HINTS).await?);
            database = Self { stream, privacy: Privacy::Tls, ..database };
        }
        database.log_in(&settings, &greeting).await?;
        Ok(database)
    }

    async fn packet(&mut self) -> Result<Vec<u8>> {
        let header = self.incoming.read(&mut self.stream, 4).await?;
        let length = Bytes(&header).number(3)?;
        ensure!(length < LONGEST_PACKET, "The answer of the server is too long");
        self.number = header[3].wrapping_add(1);
        self.incoming.read(&mut self.stream, length).await
    }

    async fn send(&mut self, body: &[u8]) -> Result<()> {
        ensure!(body.len() < LONGEST_PACKET, "The statement is too long");
        let mut packet = (body.len() as u32).to_le_bytes();
        packet[3] = self.number;
        self.number = self.number.wrapping_add(1);
        self.stream.write_all(&[&packet, body].concat()).await?;
        Ok(self.stream.flush().await?)
    }

    async fn log_in(&mut self, settings: &Settings, greeting: &Greeting) -> Result<()> {
        // Another method than the one of the server costs a round trip, but no password leaves readable before the server asks for it.
        let mut method = Method::named(&greeting.method).filter(|method| matches!(method, Method::Native | Method::CachingSha2)).unwrap_or(Method::Native);
        let mut scramble = greeting.scramble.clone();
        let mut password = &settings.passwords[0];
        let mut factors = settings.passwords[1..].iter();
        let mut packet = greeting.introduction(self.privacy);
        packet.extend([settings.user.as_bytes(), &[0]].concat());
        packet.extend(with_length(&method.answer(password, &scramble, self.privacy)));
        packet.extend([settings.database.as_bytes(), &[0]].concat());
        if greeting.abilities & PLUGIN_AUTH != 0 {
            packet.extend([method.name().as_bytes(), &[0]].concat());
        }
        self.send(&packet).await?;
        loop {
            let packet = self.packet().await?;
            let mut packet = Bytes(&packet);
            let answer = match packet.number(1)? {
                0x00 => return Ok(()),
                0xff => return Err(refusal(packet)),
                0xfe if packet.is_empty() => bail!("The account has a password in the format of MySQL 4.0, which is not safe; set the password again"),
                kind @ (0x02 | 0xfe) => {
                    if kind == 0x02 {
                        password = factors.next().context("The server asks for more passwords than there are")?;
                    }
                    let name = utf8(packet.until_zero()?);
                    method = Method::named(&name).with_context(|| format!("The server wants a login with `{name}`, which KnoxCoder does not know"))?;
                    ensure!(
                        method != Method::Clear || settings.may_send_password,
                        "The server wants the password itself (`mysql_clear_password`); allow it with `enableCleartextPlugin: true`, best together with `ssl`"
                    );
                    scramble = packet.0.iter().copied().take(SCRAMBLE).collect();
                    method.answer(password, &scramble, self.privacy)
                }
                0x01 => match (method, packet.0) {
                    (Method::CachingSha2, [3]) => continue,
                    (Method::CachingSha2, [4]) if method.trusts(self.privacy) => clear(password),
                    (Method::CachingSha2, [4]) => vec![2],
                    (Method::CachingSha2 | Method::Sha256, key) if !method.trusts(self.privacy) => encrypted(password, &scramble, key)?,
                    _ => bail!("The answer of the server to the login is damaged"),
                },
                _ => bail!("The answer of the server to the login is damaged"),
            };
            self.send(&answer).await?;
        }
    }

    async fn start_reading(&mut self) -> Result<()> {
        match self.rows("START TRANSACTION READ ONLY", 0).await {
            // Before MySQL 5.6 and MariaDB 10.0 there is no such transaction. The statements here only read anyway.
            Err(error) if error.is::<Refusal>() => LOG.debug(format!("the server has no transaction that only reads: {error}")),
            result => drop(result?),
        }
        Ok(())
    }

    /// The first `most` rows of an answer.
    async fn rows(&mut self, sql: &str, most: usize) -> Result<Vec<Vec<Option<String>>>> {
        within(STATEMENT_LIMIT, async {
            self.number = 0;
            self.send(&[&[3], sql.as_bytes()].concat()).await?;
            let first = self.packet().await?;
            let mut packet = Bytes(&first);
            let columns = match packet.number(1)? {
                0x00 => return Ok(Vec::new()),
                0xff => return Err(refusal(packet)),
                0xfb => bail!("The server asks for a file, which it does not get"),
                _ => length(&mut Bytes(&first))?.unwrap_or_default(),
            };
            // `DESCRIBE` has six.
            ensure!(columns < 100, "The answer of the server is damaged");
            for _ in 0..columns {
                self.packet().await?;
            }
            ensure!(is_end(&self.packet().await?), "The answer of the server is damaged");
            let mut rows = Vec::new();
            loop {
                let packet = self.packet().await?;
                if is_end(&packet) {
                    return Ok(rows);
                }
                let mut packet = Bytes(&packet);
                if packet.0.first() == Some(&0xff) {
                    packet.take(1)?;
                    return Err(refusal(packet));
                }
                if rows.len() < most {
                    let mut row = Vec::new();
                    while !packet.is_empty() && row.len() < columns {
                        row.push(length(&mut packet)?.map(|length| packet.take(length)).transpose()?.map(utf8));
                    }
                    ensure!(row.len() == columns && packet.is_empty(), "The answer of the server is damaged");
                    rows.push(row);
                }
            }
        })
        .await
    }

    async fn columns(&mut self, table: &str) -> Result<Map<String, Value>> {
        let rows = self.rows(&format!("DESCRIBE {}", name(table)), MAX_COLUMNS).await?;
        let column = |row: Vec<Option<String>>| {
            let [Some(field), kind, optional, key, default, ..] = row.as_slice() else { bail!("The server describes a column in an unknown way") };
            let described = json!({
                "type": kind.as_deref().map(shortened),
                "nullable": optional.as_deref() == Some("YES"),
                "key": key,
                "default": default.as_deref().map(shortened),
            });
            Ok((field.clone(), described))
        };
        Ok(object(rows.into_iter().map(column).collect::<Result<Vec<_>>>()?))
    }

    /// Without the goodbye the server counts the connection as a broken one.
    async fn close(mut self) {
        self.number = 0;
        if let Err(error) = self.send(&[1]).await {
            LOG.debug(format!("the connection was closed already: {error}"));
        }
    }
}

impl Greeting {
    /// The begin of the login, which stands alone before TLS. The server then goes by the abilities of the first one.
    fn introduction(&self, privacy: Privacy) -> Vec<u8> {
        let optional = self.abilities & (LONG_PASSWORD | TRANSACTIONS | PLUGIN_AUTH | PLUGIN_AUTH_LENENC | MULTI_FACTOR);
        let tls = if privacy == Privacy::Tls { SSL } else { 0 };
        let abilities = LONG_FLAG | CONNECT_WITH_DB | PROTOCOL_41 | SECURE_CONNECTION | optional | tls;
        let mut packet = abilities.to_le_bytes().to_vec();
        packet.extend((LONGEST_PACKET as u32).to_le_bytes());
        packet.push(CHARSET);
        packet.extend([0; 23]);
        packet
    }
}

fn is_end(packet: &[u8]) -> bool {
    packet.first() == Some(&0xfe) && packet.len() < 9
}

#[cfg(test)]
mod tests;
