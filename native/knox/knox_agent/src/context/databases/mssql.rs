// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The tables of a SQL Server database: as much of the TDS protocol (version 7.4) as a login and two questions need, with the options of
//! `mssql`. An option under `options` wins over the same one beside it, as in `mssql`.

use super::entra::{Credential, Places};
use super::tls::{Check, Hints, Tls};
use super::{
    Bytes, CONNECT_LIMIT, Incoming, MAX_TABLES, STATEMENT_LIMIT, Stream, Tables, Wanted, milliseconds, ntlm, object, port, tcp, to_utf16, utf16, within,
};
use crate::context::params::Params;
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use indexmap::IndexMap;
use knox_util::clock;
use knox_util::i18n::{t, t_with};
use rustls::version::TLS12;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::UdpSocket;
use tokio::time::{sleep, timeout};

const HINTS: Hints =
    Hints { ca: "options.cryptoCredentialsDetails.ca", trust: "trustServerCertificate: true", any_name: "trustServerCertificate: true", off: "encrypt: false" };

const HEADER: usize = 8;
const PACKET: usize = 4096;
// Kinds of packets.
const SQL: u8 = 0x01;
const FEDERATED_TOKEN: u8 = 0x08;
const LOGIN: u8 = 0x10;
const NTLM: u8 = 0x11;
const PRELOGIN: u8 = 0x12;
/// The bit of the last packet of a message.
const LAST: u8 = 1;
const VERSION_7_4: u32 = 0x7400_0004;
/// How often a database of Azure gets another chance that is being moved or woken up, and after how long.
const RETRIES: usize = 3;
const RETRY_AFTER: Duration = Duration::from_millis(500);
/// Of an answer. A short row takes much more memory here than in the answer.
const MAX_ROWS: usize = 1_000_000;
/// Errors that go away by themselves, as Microsoft's own client has them.
const PASSING_ERRORS: [i32; 6] = [4060, 10928, 10929, 40197, 40501, 40613];
/// SQL Server Browser, which knows the ports of the instances.
const BROWSER_PORT: u16 = 1434;
const BROWSER_LIMIT: Duration = Duration::from_secs(2);

enum Login {
    Password { user: String, password: String },
    Domain { domain: String, user: String, password: String },
    Entra(Credential),
}

struct Settings {
    server: String,
    port: u16,
    instance: Option<String>,
    database: String,
    login: Login,
    encrypt: bool,
    trust: bool,
    server_name: Option<String>,
    certificates: Params,
    limit: Duration,
}

impl Settings {
    fn read(params: &Params) -> Result<Self> {
        let options = params.table("options");
        let text = |key| options.text(key).or_else(|| params.text(key));
        let flag = |key| options.get(key).or_else(|| params.get(key)).and_then(Value::as_bool);
        let server = params.text("server").or_else(|| params.text("host")).context("`server` of the connection is missing")?;
        let (server, instance) = server.rsplit_once('\\').map_or((server.as_str(), None), |(server, instance)| (server, Some(instance.to_string())));
        // `authentication` is the form of `tedious`, where the user has another name.
        let given = params.table("authentication");
        let account = match given.get("options") {
            Some(_) => {
                let options = given.table("options");
                let user = options.get("userName").cloned().unwrap_or_default();
                options.replaced_by(Map::from_iter([("user".into(), user)]))
            }
            None => params.clone(),
        };
        let domain = params.text("domain").map(|_| "ntlm".into());
        let kind = given.text("type").or(domain).or_else(|| params.text("authentication_type")).unwrap_or_else(|| "default".into());
        let own = |key| account.text(key).unwrap_or_default();
        let login = match kind.as_str() {
            "default" => Login::Password { user: own("user"), password: own("password") },
            "ntlm" => Login::Domain { domain: own("domain").to_uppercase(), user: own("user"), password: own("password") },
            _ => Login::Entra(Credential::read(&kind, &account)?),
        };
        let limit = milliseconds(&options, "connectTimeout").or_else(|| milliseconds(params, "connectionTimeout")).or_else(|| milliseconds(params, "timeout"));
        Ok(Self {
            server: server.into(),
            port: port(if options.get("port").is_some() { &options } else { params }, 1433)?,
            instance: instance.or_else(|| options.text("instanceName")),
            database: text("database").unwrap_or_default(),
            login,
            encrypt: flag("encrypt").unwrap_or(true),
            trust: flag("trustServerCertificate").unwrap_or(false),
            server_name: options.text("serverName"),
            certificates: options.table("cryptoCredentialsDetails"),
            limit: limit.unwrap_or(CONNECT_LIMIT),
        })
    }

    fn tls(&self) -> Result<Tls> {
        let mut tls = Tls::from_options(&self.certificates)?;
        if self.trust {
            tls.check = Check::Nothing;
        }
        tls.server_name = self.server_name.clone().or(tls.server_name);
        // Before version 8 the protocol does not know TLS 1.3.
        tls.versions = vec![&TLS12];
        Ok(tls)
    }
}

/// The tables of the database, with the columns of the wanted ones. A name that several schemas have comes with its schema.
pub(in crate::context) async fn tables(params: &Params, wanted: Wanted<'_>) -> Result<Tables> {
    let settings = Settings::read(params)?;
    // Whoever reads a token on its way can use it as it is.
    ensure!(settings.encrypt || !matches!(settings.login, Login::Entra(_)), t("databaseTokenNeedsTls"));
    let mut database = within(settings.limit, connect(&settings, &Places::from_environment())).await?;
    let sql = format!("SELECT TOP ({MAX_TABLES}) TABLE_SCHEMA, TABLE_NAME FROM INFORMATION_SCHEMA.TABLES WHERE TABLE_TYPE = 'BASE TABLE'");
    let tables = database.rows(&sql, 2).await?;
    let mut uses: HashMap<&str, usize> = HashMap::new();
    for table in &tables {
        *uses.entry(&table[1]).or_default() += 1;
    }
    let names: Vec<(&[String], String)> =
        tables.iter().map(|table| (table.as_slice(), if uses[table[1].as_str()] > 1 { table.join(".") } else { table[1].clone() })).collect();
    let mut columns: IndexMap<(String, String), Vec<(String, Value)>> = IndexMap::new();
    let literals: Vec<_> = names.iter().filter(|(_, name)| wanted(name)).map(|(table, _)| literal(&table[1])).collect();
    if !literals.is_empty() {
        let sql = format!(
            "SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, DATA_TYPE FROM INFORMATION_SCHEMA.COLUMNS WHERE TABLE_NAME IN ({}) \
             ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION",
            literals.join(", ")
        );
        for row in database.rows(&sql, 4).await? {
            let Ok([schema, table, column, kind]) = <[String; 4]>::try_from(row) else { continue };
            columns.entry((schema, table)).or_default().push((column, kind.into()));
        }
    }
    let mut of_table = |table: &[String]| columns.swap_remove(&(table[0].clone(), table[1].clone())).unwrap_or_default();
    Ok(object(names.into_iter().map(|(table, name)| {
        let columns = if wanted(&name) { object(of_table(table)) } else { Map::new() };
        (name, Value::Object(columns))
    })))
}

fn literal(text: &str) -> String {
    format!("N'{}'", text.replace('\'', "''"))
}

struct Database {
    stream: Stream,
    incoming: Incoming,
}

/// An error in the server's own words.
#[derive(Debug)]
struct Refusal {
    number: i32,
    message: String,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

async fn connect(settings: &Settings, places: &Places) -> Result<Database> {
    let mut place = (settings.server.clone(), settings.port);
    if let Some(instance) = &settings.instance {
        place.1 = instance_port(&settings.server, BROWSER_PORT, instance).await?;
    }
    let mut retries = 0;
    let mut moves = 0;
    loop {
        match Database::log_in(settings, places, &place).await {
            Ok((database, None)) => return Ok(database),
            Ok((_, Some(other))) => {
                moves += 1;
                ensure!(moves <= 3, "The server sends the login from one place to the next");
                place = other;
            }
            Err(error) => {
                let passes = error.downcast_ref::<Refusal>().is_some_and(|refusal| PASSING_ERRORS.contains(&refusal.number));
                if !passes || retries == RETRIES {
                    return Err(error);
                }
                retries += 1;
                sleep(RETRY_AFTER).await;
            }
        }
    }
}

/// Asks the server where its instance listens.
async fn instance_port(server: &str, browser: u16, instance: &str) -> Result<u16> {
    let socket = UdpSocket::bind("0.0.0.0:0").await?;
    let address = tokio::net::lookup_host((server, browser)).await?.find(std::net::SocketAddr::is_ipv4);
    socket.connect(address.with_context(|| format!("{server} has no IPv4 address"))?).await?;
    let mut answer = vec![0; usize::from(u16::MAX)];
    for _ in 0..=RETRIES {
        socket.send(&[2]).await?;
        if let Ok(length) = timeout(BROWSER_LIMIT, socket.recv(&mut answer)).await {
            let text = String::from_utf8_lossy(answer.get(3..length?).unwrap_or_default()).into_owned();
            return port_of(&text, instance).with_context(|| format!("The server {server} has no instance {instance} with a port"));
        }
    }
    bail!("The SQL Server Browser on {server} does not answer; give the `port` instead of the instance")
}

/// `ServerName;A;InstanceName;B;…;tcp;1433;;` for each instance.
fn port_of(answer: &str, instance: &str) -> Option<u16> {
    let field = |parts: &[&str], name: &str| parts.chunks_exact(2).find(|pair| pair[0] == name).map(|pair| pair[1].to_string());
    let described = answer.split(";;").map(|entry| entry.split(';').collect::<Vec<_>>());
    described
        .filter(|parts| field(parts, "InstanceName").is_some_and(|name| name.eq_ignore_ascii_case(instance)))
        .find_map(|parts| field(&parts, "tcp")?.parse().ok())
}

/// What the server says about encryption, and whether it wants to hear that a token follows.
struct Offer {
    encryption: u8,
    wants_token: bool,
}

const NOT_SUPPORTED: u8 = 2;

/// The first message: options with their place and length, and then what is in them.
fn prelogin(encrypt: bool) -> Vec<u8> {
    let options: [(u8, &[u8]); 6] = [(0, &[0; 6]), (1, if encrypt { &[1] } else { &[NOT_SUPPORTED] }), (2, &[0]), (3, &[0; 4]), (4, &[0]), (6, &[1])];
    let mut start = options.len() as u16 * 5 + 1;
    let mut packet = Vec::new();
    for (option, data) in options {
        packet.push(option);
        packet.extend(start.to_be_bytes());
        packet.extend((data.len() as u16).to_be_bytes());
        start += data.len() as u16;
    }
    packet.push(0xff);
    packet.extend(options.iter().flat_map(|option| option.1));
    packet
}

impl Offer {
    fn parse(message: &[u8]) -> Result<Self> {
        let mut offer = Self { encryption: NOT_SUPPORTED, wants_token: false };
        let mut rest = Bytes(message);
        loop {
            let option = rest.number(1)?;
            if option == 0xff {
                return Ok(offer);
            }
            let [high, low, _, _] = rest.take(4)?.try_into()?;
            let value = message.get(usize::from(u16::from_be_bytes([high, low]))).copied();
            match (option, value) {
                (1, Some(value)) => offer.encryption = value,
                (6, value) => offer.wants_token = value == Some(1),
                _ => {}
            }
        }
    }
}

/// What came in a message of the server.
#[derive(Default)]
struct Answer {
    is_logged_in: bool,
    moved_to: Option<(String, u16)>,
    ntlm: Option<Vec<u8>>,
    /// What a token is for.
    service: Option<String>,
    /// Of a question about texts that are never NULL.
    rows: Vec<Vec<String>>,
}

impl Database {
    async fn log_in(settings: &Settings, places: &Places, place: &(String, u16)) -> Result<(Self, Option<(String, u16)>)> {
        let mut database = Self { stream: Box::new(tcp(&place.0, place.1).await?), incoming: Incoming::default() };
        database.send(PRELOGIN, &prelogin(settings.encrypt)).await?;
        let offer = Offer::parse(&database.message().await?)?;
        match (settings.encrypt, offer.encryption) {
            (true, 1 | 3) => {
                let Self { stream, incoming } = database;
                let mut stream = settings.tls()?.connect(Wrapped::new(stream), &place.0, &HINTS).await?;
                stream.get_mut().0.is_agreed = true;
                database = Self { stream: Box::new(stream), incoming };
            }
            (true, _) => bail!(t_with("databaseServerWithoutTls", &[("option", &HINTS.off)])),
            (false, 1 | 3) => bail!(t("databaseServerNeedsTls")),
            (false, _) => {}
        }
        database.send(LOGIN, &login(settings, &place.0, offer.wants_token)?).await?;
        let mut answer = database.answer(0).await?;
        if let (Some(challenge), Login::Domain { domain, user, password }) = (&answer.ntlm, &settings.login) {
            let account = ntlm::Account { domain, user, password };
            let mut nonce = [0; 8];
            aws_lc_rs::rand::fill(&mut nonce).map_err(|_| anyhow!("The system gives no random numbers"))?;
            database.send(NTLM, &account.answer(challenge, nonce, ntlm::windows_time(clock::now_ms().try_into()?))?).await?;
            answer = database.answer(0).await?;
        } else if let (Some(service), Login::Entra(credential)) = (&answer.service, &settings.login) {
            let token = to_utf16(&credential.token(places, service).await?);
            let length = u32::try_from(token.len())?;
            database.send(FEDERATED_TOKEN, &[&(length + 4).to_le_bytes(), &length.to_le_bytes(), &token[..]].concat()).await?;
            answer = database.answer(0).await?;
        }
        ensure!(answer.is_logged_in, "Login failed.");
        Ok((database, answer.moved_to))
    }

    async fn send(&mut self, kind: u8, body: &[u8]) -> Result<()> {
        self.stream.write_all(&packets(kind, body)).await?;
        Ok(self.stream.flush().await?)
    }

    async fn message(&mut self) -> Result<Vec<u8>> {
        let mut message = Vec::new();
        loop {
            let header = self.incoming.read(&mut self.stream, HEADER).await?;
            message.extend(self.incoming.read(&mut self.stream, body_length(&header)?).await?);
            if header[1] & LAST != 0 {
                return Ok(message);
            }
        }
    }

    async fn answer(&mut self, columns: usize) -> Result<Answer> {
        Answer::parse(&self.message().await?, columns)
    }

    async fn rows(&mut self, sql: &str, columns: usize) -> Result<Vec<Vec<String>>> {
        // The header says that there is no transaction, and one question at a time.
        let header = [&22_u32.to_le_bytes()[..], &18_u32.to_le_bytes(), &2_u16.to_le_bytes(), &[0; 8], &1_u32.to_le_bytes()].concat();
        let answer = within(STATEMENT_LIMIT, async {
            self.send(SQL, &[header, to_utf16(sql)].concat()).await?;
            self.answer(columns).await
        });
        Ok(answer.await?.rows)
    }
}

/// `body` in as many packets as it takes.
fn packets(kind: u8, body: &[u8]) -> Vec<u8> {
    let parts: Vec<_> = body.chunks(PACKET - HEADER).collect();
    let mut out = Vec::with_capacity(body.len() + parts.len() * HEADER);
    for (index, part) in parts.iter().enumerate() {
        let status = if index + 1 == parts.len() { LAST } else { 0 };
        out.extend([kind, status]);
        out.extend(((part.len() + HEADER) as u16).to_be_bytes());
        out.extend([0, 0, (index as u8).wrapping_add(1), 0]);
        out.extend(*part);
    }
    out
}

fn body_length(header: &[u8]) -> Result<usize> {
    let [_, _, high, low, ..] = header else { bail!("The answer of the server is cut off") };
    usize::from(u16::from_be_bytes([*high, *low])).checked_sub(HEADER).context("The answer of the server is damaged")
}

fn login(settings: &Settings, server: &str, echo: bool) -> Result<Vec<u8>> {
    const FIXED: usize = 94;
    let hidden = |password: &str| to_utf16(password).iter().map(|byte| byte.rotate_left(4) ^ 0xa5).collect();
    let (mut user, mut password, mut ntlm, mut token) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    match &settings.login {
        Login::Password { user: name, password: secret } => (user, password) = (to_utf16(name), hidden(secret)),
        Login::Domain { domain, .. } => ntlm = ntlm::request(domain),
        Login::Entra(Credential::Token(text)) => {
            let text = to_utf16(text);
            token = [&[2][..], &u32::try_from(text.len() + 5)?.to_le_bytes(), &[2 | u8::from(echo)], &u32::try_from(text.len())?.to_le_bytes(), &text].concat();
        }
        Login::Entra(credential) => {
            let is_password = matches!(credential, Credential::Password { .. });
            token = [&[2][..], &2_u32.to_le_bytes(), &[4 | u8::from(echo), if is_password { 1 } else { 2 }]].concat();
        }
    }
    // It reads UTF-8, and that is all.
    let extensions = [&token[..], &[0x0a, 1, 0, 0, 0, 1, 0xff]].concat();

    // Texts count in letters of two bytes, the others in bytes.
    let (app, server, database) = (to_utf16("KnoxCoder"), to_utf16(server), to_utf16(&settings.database));
    let fields: [(&[u8], usize); 12] = [
        (&[], 2),
        (&user, 2),
        (&password, 2),
        (&app, 2),
        (&server, 2),
        // The place of the extensions, which stand at the end because a token can be long.
        (&[0; 4], 1),
        (&app, 2),
        (&[], 2),
        (&database, 2),
        (&ntlm, 1),
        (&[], 2),
        (&[], 2),
    ];
    let mut table = Vec::new();
    let mut data = Vec::new();
    for (index, (bytes, unit)) in fields.iter().enumerate() {
        if index == 5 {
            let end = FIXED + fields.iter().map(|field| field.0.len()).sum::<usize>();
            table.extend(u16::try_from(FIXED + data.len()).context("The login is too long")?.to_le_bytes());
            table.extend(4_u16.to_le_bytes());
            data.extend(u32::try_from(end)?.to_le_bytes());
            continue;
        }
        if index == 9 {
            // The address of a network card, which nobody needs.
            table.extend([0; 6]);
        }
        table.extend(u16::try_from(FIXED + data.len()).context("The login is too long")?.to_le_bytes());
        table.extend(u16::try_from(bytes.len() / unit).context("The login is too long")?.to_le_bytes());
        data.extend(*bytes);
    }
    table.extend([0; 4]);
    data.extend(extensions);

    let uses_ntlm = !ntlm.is_empty();
    let mut packet = Vec::with_capacity(FIXED + data.len());
    packet.extend(u32::try_from(FIXED + data.len())?.to_le_bytes());
    packet.extend(VERSION_7_4.to_le_bytes());
    packet.extend((PACKET as u32).to_le_bytes());
    // Version, process and connection of the client.
    packet.extend([0; 12]);
    // Little-endian, a wrong database is an error, and the language is reported. Then: Windows login or not, SQL, and extensions with
    // collations that the client may not know.
    packet.extend([0xf0, if uses_ntlm { 0x80 } else { 0 }, 0, 0x18]);
    packet.extend([0; 4]);
    packet.extend(0x0409_u32.to_le_bytes());
    packet.extend(table);
    ensure!(packet.len() == FIXED, "The login has a wrong length");
    packet.extend(data);
    Ok(packet)
}

impl Answer {
    /// `columns`: how many texts are in a row, 0 for a login.
    fn parse(message: &[u8], columns: usize) -> Result<Self> {
        let mut answer = Self::default();
        let mut rest = Bytes(message);
        while !rest.is_empty() {
            let token = rest.number(1)?;
            match token {
                0x81 => read_columns(&mut rest, columns)?,
                0xd1 | 0xd2 => {
                    ensure!(columns > 0, "The answer of the server is damaged");
                    ensure!(answer.rows.len() < MAX_ROWS, "The answer of the server is too long");
                    let nulls = if token == 0xd2 { rest.take(columns.div_ceil(8))? } else { &[] };
                    ensure!(nulls.iter().all(|bits| *bits == 0), "The answer of the server is damaged");
                    let cell = |_| {
                        let length = rest.number(2)?;
                        ensure!(length != usize::from(u16::MAX), "The answer of the server is damaged");
                        utf16(rest.take(length)?)
                    };
                    answer.rows.push((0..columns).map(cell).collect::<Result<_>>()?);
                }
                // The end of a statement.
                0xfd..=0xff => drop(rest.take(12)?),
                // The value that a procedure returns.
                0x79 => drop(rest.take(4)?),
                0xae => {
                    while rest.number(1)? != 0xff {
                        let length = rest.number(4)?;
                        rest.take(length)?;
                    }
                }
                0xe4 => {
                    let length = rest.number(4)?;
                    rest.take(length)?;
                }
                0xee => {
                    let length = rest.number(4)?;
                    answer.service = Some(service(rest.take(length)?)?);
                }
                // Tokens that have their length in front: an error, a login, a change, a domain login, and others that nobody needs here.
                0xa4 | 0xa5 | 0xa9..=0xab | 0xad | 0xe3 | 0xed => {
                    let length = rest.number(2)?;
                    let body = rest.take(length)?;
                    match token {
                        0xaa => return Err(refusal(body)?.into()),
                        0xad => answer.is_logged_in = true,
                        0xe3 => answer.moved_to = moved_to(body)?.or(answer.moved_to),
                        0xed => answer.ntlm = Some(body.to_vec()),
                        _ => {}
                    }
                }
                _ => bail!("The answer of the server has an unknown part ({token:#04x})"),
            }
        }
        Ok(answer)
    }
}

/// The columns of an answer, which are all texts in UTF-16 (`nvarchar`).
fn read_columns(rest: &mut Bytes, expected: usize) -> Result<()> {
    const NVARCHAR: usize = 0xe7;
    ensure!(expected > 0 && rest.number(2)? == expected, "The answer of the server is damaged");
    for _ in 0..expected {
        rest.take(6)?;
        ensure!(rest.number(1)? == NVARCHAR && rest.number(2)? != usize::from(u16::MAX), "The server answers with a type that was not asked for");
        rest.take(5)?;
        let name = rest.number(1)?;
        rest.take(name * 2)?;
    }
    Ok(())
}

fn refusal(body: &[u8]) -> Result<Refusal> {
    let mut rest = Bytes(body);
    let number = i32::from_le_bytes(rest.take(4)?.try_into()?);
    rest.take(2)?;
    let length = rest.number(2)?;
    Ok(Refusal { number, message: utf16(rest.take(length * 2)?)? })
}

/// Another server to go to, which is how Azure spreads its databases.
fn moved_to(change: &[u8]) -> Result<Option<(String, u16)>> {
    const ROUTING: usize = 20;
    let mut rest = Bytes(change);
    if rest.number(1)? != ROUTING {
        return Ok(None);
    }
    // The length of the whole value, and TCP, which is the only protocol.
    rest.take(3)?;
    let port = u16::try_from(rest.number(2)?)?;
    let length = rest.number(2)?;
    Ok(Some((utf16(rest.take(length * 2)?)?, port)))
}

/// The name of the service that wants a token.
fn service(info: &[u8]) -> Result<String> {
    const NAME: usize = 2;
    let mut rest = Bytes(info);
    for _ in 0..rest.number(4)? {
        let (kind, length, start) = (rest.number(1)?, rest.number(4)?, rest.number(4)?);
        if kind == NAME {
            return utf16(info.get(start..).and_then(|rest| rest.get(..length)).context("The answer of the server is cut off")?);
        }
    }
    bail!("The server does not say what the token is for")
}

/// TLS is agreed on inside of packets of the protocol, and after that the packets are inside of TLS.
struct Wrapped {
    stream: Stream,
    is_agreed: bool,
    /// What TLS wrote since the last flush.
    written: Vec<u8>,
    /// What of it is in packets, and how much of that is sent.
    packed: (Vec<u8>, usize),
    header: Vec<u8>,
    /// Of the packet that is being read.
    left: usize,
}

impl Wrapped {
    fn new(stream: Stream) -> Self {
        Self { stream, is_agreed: false, written: Vec::new(), packed: (Vec::new(), 0), header: Vec::new(), left: 0 }
    }

    /// Up to `most` bytes; none at the end of the stream.
    fn poll_part(&mut self, cx: &mut Context<'_>, most: usize) -> Poll<io::Result<Vec<u8>>> {
        let mut part = vec![0; most];
        let mut buffer = ReadBuf::new(&mut part);
        ready!(Pin::new(&mut self.stream).poll_read(cx, &mut buffer))?;
        let length = buffer.filled().len();
        part.truncate(length);
        Poll::Ready(Ok(part))
    }
}

impl AsyncRead for Wrapped {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        if self.is_agreed {
            return Pin::new(&mut self.stream).poll_read(cx, buffer);
        }
        while self.left == 0 {
            let missing = HEADER - self.header.len();
            let part = ready!(self.poll_part(cx, missing))?;
            if part.is_empty() {
                return Poll::Ready(Ok(()));
            }
            self.header.extend(part);
            if self.header.len() == HEADER {
                self.left = body_length(&self.header).map_err(io::Error::other)?;
                self.header.clear();
            }
        }
        let most = self.left.min(buffer.remaining());
        let part = ready!(self.poll_part(cx, most))?;
        self.left -= part.len();
        buffer.put_slice(&part);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Wrapped {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        if self.is_agreed {
            return Pin::new(&mut self.stream).poll_write(cx, bytes);
        }
        self.written.extend(bytes);
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if !this.written.is_empty() {
            this.packed.0.extend(packets(PRELOGIN, &this.written));
            this.written.clear();
        }
        while this.packed.1 < this.packed.0.len() {
            let sent = ready!(Pin::new(&mut this.stream).poll_write(cx, &this.packed.0[this.packed.1..]))?;
            if sent == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
            this.packed.1 += sent;
        }
        this.packed = (Vec::new(), 0);
        Pin::new(&mut this.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests;
