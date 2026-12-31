// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::context::databases::testing::{Authority, hex};
use crate::testing::fixture;
use knox_llm::testing::{Reply, Server as HttpServer};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

const OFF: u8 = NOT_SUPPORTED;
const ON: u8 = 1;
const REQUIRED: u8 = 3;

fn params(value: Value) -> Params {
    Params::from(Some(&value))
}

fn recorded(name: &str) -> Vec<u8> {
    hex(fixture::<Value>("databases.json")["mssql"][name].as_str().unwrap_or_else(|| panic!("{name}")))
}

/// A server that speaks as much of the protocol as a login and a question need, and answers as `script` says.
struct Server {
    port: u16,
    /// The kinds and bodies of the messages, without the first one of each connection.
    got: Arc<Mutex<Vec<(u8, Vec<u8>)>>>,
}

/// The number of the connection, the kind of a message, and its body. An empty answer closes the connection.
type Script = dyn Fn(usize, u8, &[u8]) -> Vec<u8> + Send + Sync;

async fn serve(
    stream: tokio::net::TcpStream,
    encryption: u8,
    tls: Option<&TlsAcceptor>,
    number: usize,
    got: &Mutex<Vec<(u8, Vec<u8>)>>,
    script: &Script,
) -> Result<()> {
    let mut database = Database { stream: Box::new(stream), incoming: Incoming::default() };
    let first = Offer::parse(&database.message().await?)?;
    let offer = [1, 0, 11, 0, 1, 6, 0, 12, 0, 1, 0xff, encryption, 1];
    database.send(0x04, &offer).await?;
    if let (Some(tls), true) = (tls, first.encryption == ON) {
        let mut stream = tls.accept(Wrapped::new(database.stream)).await?;
        stream.get_mut().0.is_agreed = true;
        database.stream = Box::new(stream);
    }
    loop {
        let header = database.incoming.read(&mut database.stream, HEADER).await?;
        let mut body = database.incoming.read(&mut database.stream, body_length(&header)?).await?;
        if header[1] & LAST == 0 {
            body.extend(database.message().await?);
        }
        got.lock().unwrap().push((header[0], body.clone()));
        let answer = script(number, header[0], &body);
        if answer.is_empty() {
            return Ok(());
        }
        database.send(0x04, &answer).await?;
    }
}

async fn start(encryption: u8, tls: Option<TlsAcceptor>, script: impl Fn(usize, u8, &[u8]) -> Vec<u8> + Send + Sync + 'static) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (port, got) = (listener.local_addr().unwrap().port(), Arc::<Mutex<Vec<_>>>::default());
    let seen = Arc::clone(&got);
    tokio::spawn(async move {
        let count = AtomicUsize::new(0);
        while let Ok((stream, _)) = listener.accept().await {
            // The end of a connection is an error of reading.
            serve(stream, encryption, tls.as_ref(), count.fetch_add(1, Ordering::Relaxed), &seen, &script).await.ok();
        }
    });
    Server { port, got }
}

impl Server {
    fn connection(&self, more: Value) -> Params {
        let mut all = json!({ "server": "127.0.0.1", "port": self.port, "user": "sa", "password": "SECRET", "database": "shop", "encrypt": false });
        all.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        params(all)
    }

    fn kinds(&self) -> Vec<u8> {
        self.got.lock().unwrap().iter().map(|message| message.0).collect()
    }
}

fn token(kind: u8, body: &[u8]) -> Vec<u8> {
    [&[kind][..], &(body.len() as u16).to_le_bytes(), body].concat()
}

fn done() -> Vec<u8> {
    [&[0xfd][..], &[0; 12]].concat()
}

fn error(number: i32, text: &str) -> Vec<u8> {
    let text = to_utf16(text);
    token(0xaa, &[&number.to_le_bytes()[..], &[1, 14], &(text.len() as u16 / 2).to_le_bytes(), &text, &[0; 6]].concat())
}

fn moved(host: &str, port: u16) -> Vec<u8> {
    let host = to_utf16(host);
    let value = [&[0][..], &port.to_le_bytes(), &(host.len() as u16 / 2).to_le_bytes(), &host].concat();
    token(0xe3, &[&[20][..], &(value.len() as u16).to_le_bytes(), &value, &[0, 0]].concat())
}

/// Columns of the type `nvarchar(128)`, as the server has them in `INFORMATION_SCHEMA`.
fn table(columns: &[&str], rows: &[&[&str]]) -> Vec<u8> {
    let mut out = [&[0x81][..], &(columns.len() as u16).to_le_bytes()].concat();
    for column in columns {
        out.extend([0, 0, 0, 0, 9, 0, 0xe7, 0, 1, 9, 4, 0xd0, 0, 0x34, column.len() as u8]);
        out.extend(to_utf16(column));
    }
    for row in rows {
        out.push(0xd1);
        for text in *row {
            let text = to_utf16(text);
            out.extend((text.len() as u16).to_le_bytes());
            out.extend(text);
        }
    }
    [out, done()].concat()
}

/// The tables of a shop, for the statements of this client and for those of `dbinfoz`.
fn shop(_: usize, kind: u8, body: &[u8]) -> Vec<u8> {
    const COLUMNS: &[[&str; 4]] = &[
        ["dbo", "odd name ]'", "a b", "int"],
        ["dbo", "odd name ]'", "10", "decimal"],
        ["dbo", "odd name ]'", "2", "bit"],
        ["dbo", "users", "id", "bigint"],
        ["dbo", "users", "größe", "nvarchar"],
        ["dbo", "users", "made", "datetime2"],
    ];
    let text = utf16(&body[body.len() % 2..]).unwrap();
    match kind {
        SQL | 0x03 if text.contains("INFORMATION_SCHEMA.TABLES") && text.contains("TABLE_CATALOG") => {
            table(&["TABLE_NAME"], &[&["users"], &["odd name ]'"], &["empty"]])
        }
        SQL if text.contains("INFORMATION_SCHEMA.TABLES") => {
            table(&["TABLE_SCHEMA", "TABLE_NAME"], &[&["dbo", "users"], &["dbo", "odd name ]'"], &["dbo", "empty"]])
        }
        0x03 => {
            let rows = COLUMNS.iter().filter(|row| text.contains(&format!("{}\0", row[1])) || text.ends_with(row[1]));
            table(&["COLUMN_NAME", "DATA_TYPE"], &rows.map(|row| &row[2..]).collect::<Vec<_>>())
        }
        SQL if text.contains("INFORMATION_SCHEMA.COLUMNS") => {
            let rows = COLUMNS.iter().filter(|row| text.contains(&format!("N'{}'", row[1].replace('\'', "''"))));
            table(&["TABLE_SCHEMA", "TABLE_NAME", "COLUMN_NAME", "DATA_TYPE"], &rows.map(|row| &row[..]).collect::<Vec<_>>())
        }
        SQL => done(),
        _ => recorded("login_answer"),
    }
}

/// `KNOX_TEST_MSSQL_URL`, such as `mssql://sa:password@127.0.0.1:1433/test`: a server where the test may make tables.
#[tokio::test]
async fn a_real_server_is_read() {
    let Ok(url) = std::env::var("KNOX_TEST_MSSQL_URL") else { return eprintln!("skipped: KNOX_TEST_MSSQL_URL is not set") };
    let url = url::Url::parse(&url).unwrap();
    let connection = params(json!({
        "server": url.host_str(),
        "port": url.port(),
        "user": crate::context::databases::percent_decoded(url.username()),
        "password": crate::context::databases::percent_decoded(url.password().unwrap()),
        "database": url.path().trim_start_matches('/'),
        "options": { "trustServerCertificate": true },
    }));
    let mut database = connect(&Settings::read(&connection).unwrap(), &Places::from_environment()).await.unwrap();
    let mut run = async |sql: &str| {
        database.send(SQL, &[&hex("16000000120000000200000000000000000001000000")[..], &to_utf16(sql)].concat()).await.and(database.answer(0).await)
    };
    const DROP: &str =
        "DROP TABLE IF EXISTS [knox users]; DROP TABLE IF EXISTS knox_other.[knox same]; DROP TABLE IF EXISTS [knox same]; DROP SCHEMA IF EXISTS knox_other";
    for sql in [
        DROP,
        "CREATE TABLE [knox users] (id BIGINT NOT NULL PRIMARY KEY, [größe ]]'] NVARCHAR(40) NULL, [2] BIT, made DATETIME2)",
        "CREATE SCHEMA knox_other",
        "CREATE TABLE [knox same] (a INT); CREATE TABLE knox_other.[knox same] (b INT)",
    ] {
        run(sql).await.unwrap_or_else(|error| panic!("{sql}: {error:#}"));
    }
    let found = tables(&connection, &|name| name.contains("knox")).await;
    run(DROP).await.unwrap();
    let found = found.unwrap();
    assert_eq!(found["knox users"].to_string(), r#"{"2":"bit","id":"bigint","größe ]'":"nvarchar","made":"datetime2"}"#);
    assert_eq!((&found["dbo.knox same"], &found["knox_other.knox same"]), (&json!({ "a": "int" }), &json!({ "b": "int" })));
}

#[tokio::test]
async fn the_tables_are_those_of_2_x() {
    let server = start(OFF, None, shop).await;
    let found = tables(&server.connection(json!({})), &|_| true).await.unwrap();
    assert_eq!(Value::Object(found).to_string(), fixture::<Value>("databases.json")["mssql"]["tables"].as_str().unwrap());
    let got = server.got.lock().unwrap().last().cloned().unwrap().1;
    assert!(utf16(&got[22..]).unwrap().contains("IN (N'users', N'odd name ]\'\'', N'empty')"));
    let one = tables(&server.connection(json!({})), &|name| name == "users").await.unwrap();
    assert_eq!(Value::Object(one).to_string(), r#"{"users":{"id":"bigint","größe":"nvarchar","made":"datetime2"},"odd name ]'":{},"empty":{}}"#);
    // Names alone need no columns.
    let before = server.got.lock().unwrap().len();
    assert_eq!(tables(&server.connection(json!({})), &|_| false).await.unwrap().len(), 3);
    assert_eq!(server.kinds()[before..], [LOGIN, SQL]);
}

#[tokio::test]
async fn tables_with_the_same_name_keep_their_columns_apart() {
    let server = start(OFF, None, |_, kind, body| match kind {
        LOGIN => recorded("login_answer"),
        _ if utf16(&body[22..]).unwrap().contains("INFORMATION_SCHEMA.TABLES") => table(&["", ""], &[&["dbo", "a"], &["old", "a"], &["dbo", "b"]]),
        _ => table(&["", "", "", ""], &[&["dbo", "a", "x", "int"], &["dbo", "b", "z", "bit"], &["old", "a", "y", "date"]]),
    });
    let server = server.await;
    let found = tables(&server.connection(json!({})), &|_| true).await.unwrap();
    assert_eq!(Value::Object(found).to_string(), r#"{"dbo.a":{"x":"int"},"old.a":{"y":"date"},"b":{"z":"bit"}}"#);
}

/// The texts and the extensions of a login.
fn parts(login: &[u8]) -> Vec<(&'static str, Vec<u8>)> {
    let number = |place: usize, bytes| Bytes(&login[place..]).number(bytes).unwrap();
    assert_eq!(number(0, 4), login.len());
    let names = [("user", 40, 2), ("password", 44, 2), ("server", 52, 2), ("database", 68, 2), ("ntlm", 78, 1)];
    let mut parts: Vec<_> = names.iter().map(|(name, place, unit)| (*name, login[number(*place, 2)..][..number(place + 2, 2) * unit].to_vec())).collect();
    assert!(login[27] & 0x10 != 0 && number(58, 2) == 4, "it has extensions");
    let mut rest = Bytes(&login[number(number(56, 2), 4)..]);
    let all = rest.0;
    while rest.number(1).unwrap() != 0xff {
        let length = rest.number(4).unwrap();
        rest.take(length).unwrap();
    }
    parts.push(("extensions", all[..all.len() - rest.0.len()].to_vec()));
    // The version of the protocol, and the kinds of the login.
    parts.push(("version", login[4..8].to_vec()));
    parts.push(("flags", vec![login[25] & 0x80]));
    parts
}

#[test]
fn logins_are_those_of_tedious() {
    let login = |more: Value| {
        let mut all = json!({ "server": "127.0.0.1", "user": "sa", "password": "pä$$ wörd", "database": "shop" });
        all.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        super::login(&Settings::read(&params(all)).unwrap(), "127.0.0.1", true).unwrap()
    };
    assert_eq!(parts(&login(json!({}))), parts(&recorded("tedious_login")));
    assert_eq!(parts(&login(json!({ "domain": "corp" }))), parts(&recorded("tedious_domain_login")));
    let entra = |kind: &str, more: Value| {
        let mut all = json!({ "authentication_type": format!("azure-active-directory-{kind}"), "clientId": "id", "clientSecret": "s", "tenantId": "t", "token": "TOKEN" });
        all.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        parts(&login(all))
    };
    for kind in ["access-token", "password", "service-principal-secret", "msi-vm"] {
        assert_eq!(entra(kind, json!({})), parts(&recorded(&format!("tedious_{}", kind.replace('-', "_")))), "{kind}");
    }
    // The first message says the same about encryption.
    for (encrypt, name) in [(true, "tedious_prelogin"), (false, "tedious_prelogin_plain")] {
        assert_eq!(Offer::parse(&prelogin(encrypt)).unwrap().encryption, Offer::parse(&recorded(name)).unwrap().encryption);
    }
}

#[test]
fn answers_of_the_specification() {
    let answer = Answer::parse(&recorded("login_answer"), 0).unwrap();
    assert!(answer.is_logged_in && answer.moved_to.is_none() && answer.rows.is_empty());
    let answer = Answer::parse(&recorded("login_answer_with_token"), 0).unwrap();
    assert!(answer.is_logged_in);
    let mut length = 0;
    for packet in packets(SQL, &[7; 10_000]).chunks(PACKET) {
        assert_eq!((packet[0], packet[1], body_length(packet).unwrap()), (SQL, u8::from(length > 8_000), packet.len() - HEADER));
        length += packet.len() - HEADER;
    }
    assert_eq!(length, 10_000);
}

#[test]
fn settings_are_those_of_mssql() {
    let read = |value| Settings::read(&params(value)).unwrap();
    let plain = read(json!({ "server": "db.example.com", "database": "shop" }));
    assert_eq!((plain.port, plain.encrypt, plain.trust, plain.instance.as_deref(), plain.limit), (1433, true, false, None, CONNECT_LIMIT));
    assert_eq!(plain.tls().unwrap().check, Check::Full);
    let instance = read(json!({ "server": r"db.example.com\SQLEXPRESS", "database": "shop", "connectionTimeout": 3000 }));
    assert_eq!((instance.server.as_str(), instance.instance.as_deref(), instance.limit.as_secs()), ("db.example.com", Some("SQLEXPRESS"), 3));
    // What stands under `options` wins.
    let nested = read(json!({
        "server": "db", "port": 1, "database": "a", "encrypt": true,
        "options": { "port": 2, "database": "b", "encrypt": false, "trustServerCertificate": true, "instanceName": "X", "serverName": "other", "connectTimeout": 5 },
    }));
    assert_eq!((nested.port, nested.database.as_str(), nested.encrypt, nested.trust), (2, "b", false, true));
    assert_eq!((nested.instance.as_deref(), nested.limit.as_millis()), (Some("X"), 5));
    let tls = nested.tls().unwrap();
    assert_eq!((tls.check, tls.server_name.as_deref()), (Check::Nothing, Some("other")));
    let error = |value| Settings::read(&params(value)).err().unwrap().to_string();
    assert_eq!(error(json!({ "database": "x" })), "`server` of the connection is missing");
    assert!(error(json!({ "server": "x", "authentication_type": "azure-active-directory-access-token" })).contains("`token`"));
    assert!(error(json!({ "server": "x", "authentication_type": "azure-active-directory-other" })).contains("is not known"));
    assert!(error(json!({ "server": "x", "authentication": { "type": "token-credential" } })).contains("is not known"));
    let login = |value| match read(value).login {
        Login::Password { user, password } => format!("{user}:{password}"),
        Login::Domain { domain, user, password } => format!("{domain}/{user}:{password}"),
        Login::Entra(Credential::Default { client }) => format!("{client:?}"),
        Login::Entra(_) => "other".into(),
    };
    let tedious = |kind: &str| json!({ "server": "x", "user": "no", "authentication": { "type": kind, "options": { "userName": "me", "password": "p", "domain": "corp", "clientId": "id" } } });
    assert_eq!(login(tedious("default")), "me:p");
    assert_eq!(login(tedious("ntlm")), "CORP/me:p");
    assert_eq!(login(tedious("azure-active-directory-default")), r#"Some("id")"#);
    assert_eq!(login(json!({ "server": "x", "user": "me", "password": "p", "domain": "corp", "authentication_type": "default" })), "CORP/me:p");
}

#[tokio::test]
async fn tls_is_checked() {
    let authority = Authority::new();
    let identity = authority.issue(&["127.0.0.1"], "sql");
    let other = authority.issue(&["db.example.com"], "sql");
    let server = start(ON, Some(authority.acceptor(&identity, false)), shop).await;
    let other = start(REQUIRED, Some(authority.acceptor(&other, false)), shop).await;
    let ca = json!({ "cryptoCredentialsDetails": { "ca": authority.pem() } });

    let found = tables(&server.connection(json!({ "encrypt": true, "options": ca })), &|_| true).await.unwrap();
    assert_eq!(found.len(), 3);
    let refused = tables(&server.connection(json!({ "encrypt": true })), &|_| true).await.unwrap_err().to_string();
    assert!(refused.contains("options.cryptoCredentialsDetails.ca") && refused.contains("trustServerCertificate: true"), "{refused}");
    let wrong_name =
        tables(&other.connection(json!({ "options": { "encrypt": true, "cryptoCredentialsDetails": { "ca": authority.pem() } } })), &|_| true).await;
    let wrong_name = wrong_name.unwrap_err().to_string();
    assert!(wrong_name.contains("another name") && wrong_name.contains("db.example.com"), "{wrong_name}");
    // Nobody who was refused got the login.
    assert!(other.kinds().is_empty());
    for more in [json!({ "encrypt": true, "trustServerCertificate": true }), json!({ "options": { "encrypt": true, "trustServerCertificate": true } })] {
        assert_eq!(tables(&other.connection(more), &|_| false).await.unwrap().len(), 3);
    }
    let named = json!({ "encrypt": true, "options": { "serverName": "db.example.com", "cryptoCredentialsDetails": { "ca": authority.pem() } } });
    assert_eq!(tables(&other.connection(named), &|_| false).await.unwrap().len(), 3);
}

#[tokio::test]
async fn a_password_never_leaves_without_the_encryption_that_was_asked_for() {
    let without = start(OFF, None, shop).await;
    let error = tables(&without.connection(json!({ "encrypt": true, "trustServerCertificate": true })), &|_| true).await.unwrap_err().to_string();
    assert!(error.contains("encrypt: false"), "{error}");
    let needs = start(REQUIRED, None, shop).await;
    let error = tables(&needs.connection(json!({})), &|_| true).await.unwrap_err().to_string();
    assert!(error.contains("only takes encrypted connections"), "{error}");
    let token = json!({ "authentication_type": "azure-active-directory-access-token", "token": "SECRET" });
    let error = tables(&without.connection(token), &|_| true).await.unwrap_err().to_string();
    assert!(error.contains("Microsoft Entra ID") && error.contains("`encrypt`"), "{error}");
    assert_eq!((without.kinds(), needs.kinds()), (vec![], vec![]));
}

#[tokio::test]
async fn errors_are_those_of_the_server() {
    let server = start(OFF, None, |_, _, _| [error(18456, "Login failed for user 'sa'."), done()].concat()).await;
    let failed = tables(&server.connection(json!({})), &|_| true).await.unwrap_err();
    assert_eq!(failed.to_string(), "Login failed for user 'sa'.");
    assert!(!format!("{failed:?}").contains("SECRET"));
    assert_eq!(server.kinds(), [LOGIN]);
    // An answer without a login is none.
    let silent = start(OFF, None, |_, _, _| done()).await;
    assert_eq!(tables(&silent.connection(json!({})), &|_| true).await.unwrap_err().to_string(), "Login failed.");
    let closes = start(OFF, None, |_, _, _| Vec::new()).await;
    assert_eq!(tables(&closes.connection(json!({})), &|_| true).await.unwrap_err().to_string(), "The server closed the connection");
    let refuses = start(OFF, None, |_, kind, _| if kind == LOGIN { recorded("login_answer") } else { error(208, "Invalid object name.") }).await;
    assert_eq!(tables(&refuses.connection(json!({})), &|_| true).await.unwrap_err().to_string(), "Invalid object name.");
}

#[tokio::test]
async fn a_database_that_wakes_up_gets_time_and_a_moved_one_is_followed() {
    let waking =
        start(OFF, None, |number, kind, body| if number < 2 { error(40613, "Database 'shop' is not currently available.") } else { shop(0, kind, body) }).await;
    assert_eq!(tables(&waking.connection(json!({})), &|_| false).await.unwrap().len(), 3);
    assert_eq!(waking.kinds(), [LOGIN, LOGIN, LOGIN, SQL]);

    let target = start(OFF, None, shop).await;
    let port = target.port;
    let gateway = start(OFF, None, move |_, _, _| [recorded("login_answer"), moved("127.0.0.1", port), done()].concat()).await;
    assert_eq!(tables(&gateway.connection(json!({})), &|_| false).await.unwrap().len(), 3);
    assert_eq!((gateway.kinds(), target.kinds()), (vec![LOGIN], vec![LOGIN, SQL]));

    let own = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&own);
    let circle = start(OFF, None, move |_, _, _| [recorded("login_answer"), moved("127.0.0.1", seen.load(Ordering::Relaxed) as u16)].concat()).await;
    own.store(usize::from(circle.port), Ordering::Relaxed);
    assert!(tables(&circle.connection(json!({})), &|_| false).await.unwrap_err().to_string().contains("one place to the next"));
    assert_eq!(circle.kinds().len(), 4);
}

#[tokio::test]
async fn a_windows_domain_logs_in_with_an_answer_to_the_server() {
    let challenge = hex(fixture::<Value>("databases.json")["ntlm"]["challenge"].as_str().unwrap());
    let server = start(OFF, None, move |_, kind, body| if kind == LOGIN { token(0xed, &challenge) } else { shop(0, kind, body) }).await;
    assert_eq!(tables(&server.connection(json!({ "domain": "corp", "user": "ann" })), &|_| false).await.unwrap().len(), 3);
    assert_eq!(server.kinds(), [LOGIN, NTLM, SQL]);
    let got = server.got.lock().unwrap();
    assert!(got[1].1.starts_with(b"NTLMSSP\0\x03") && got[1].1[64..].starts_with(&to_utf16("CORPann")));
}

/// The server says who gives the token and what it is for.
fn wants_token(service: &str) -> Vec<u8> {
    let (giver, service) = (to_utf16("https://evil.example.com/tenant"), to_utf16(service));
    let places = [2_u32.to_le_bytes().to_vec(), [&[1][..], &(giver.len() as u32).to_le_bytes(), &22_u32.to_le_bytes()].concat()];
    let second = [&[2][..], &(service.len() as u32).to_le_bytes(), &(22 + giver.len() as u32).to_le_bytes()].concat();
    let info = [places.concat(), second, giver, service].concat();
    [&[0xee][..], &(info.len() as u32).to_le_bytes(), &info].concat()
}

#[tokio::test]
async fn tokens_come_from_entra_and_only_for_a_database() {
    let entra = HttpServer::start(|request| match request.path.as_str() {
        "/common/oauth2/v2.0/token" if request.body.contains("password=SECRET") => Reply::json(json!({ "access_token": "TOKEN-ü" })),
        "/t-1/oauth2/v2.0/token" if request.body.contains("client_secret=S%26") => Reply::json(json!({ "access_token": "TOKEN-ü" })),
        path if path.starts_with("/metadata") && request.header("metadata") == Some("true") => Reply::json(json!({ "access_token": "TOKEN-ü" })),
        _ => Reply::status(401, json!({ "error": "x", "error_description": "AADSTS50126: Error validating credentials." }).to_string()),
    })
    .await;
    let places = Places { authority: entra.url(""), metadata: entra.url("/metadata"), variable: |_| None };
    let server = start(OFF, None, |_, kind, body| match kind {
        LOGIN => wants_token("https://database.windows.net/"),
        _ => shop(0, kind, body),
    });
    let server = server.await;
    let log_in = async |server: &Server, kind: &str, more: Value| {
        let mut all = json!({ "authentication_type": format!("azure-active-directory-{kind}"), "clientId": "id" });
        all.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        connect(&Settings::read(&server.connection(all)).unwrap(), &places).await.err().map(|error| format!("{error:#}"))
    };
    let expected = to_utf16("TOKEN-ü");
    for (kind, more, request) in [
        ("password", json!({}), "grant_type=password&client_id=id&username=sa&password=SECRET&scope=https%3A%2F%2Fdatabase.windows.net%2F.default"),
        (
            "service-principal-secret",
            json!({ "tenantId": "t-1", "clientSecret": "S&" }),
            "client_secret=S%26&scope=https%3A%2F%2Fdatabase.windows.net%2F.default",
        ),
        ("msi-vm", json!({}), "api-version=2018-02-01&resource=https%3A%2F%2Fdatabase.windows.net&client_id=id"),
    ] {
        assert_eq!(log_in(&server, kind, more).await, None, "{kind}");
        let last = entra.last();
        assert!(last.body.ends_with(request) || last.path.ends_with(request), "{kind}: {last:?}");
        let got = server.got.lock().unwrap();
        let (kind, body) = got.last().unwrap();
        assert_eq!((*kind, &body[8..], body[4]), (FEDERATED_TOKEN, &expected[..], expected.len() as u8));
    }
    let refused = log_in(&server, "password", json!({ "password": "WRONG" })).await.unwrap();
    assert!(refused.contains("AADSTS50126") && !refused.contains("WRONG"), "{refused}");

    // Without a kind of login, the environment comes first and then this computer.
    let server_url = entra.url("/metadata/app");
    static ENDPOINT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ENDPOINT.get_or_init(|| server_url);
    let service: fn(&str) -> Option<String> = |name| match name {
        "AZURE_TENANT_ID" => Some("t-1".into()),
        "AZURE_CLIENT_ID" => Some("id".into()),
        "AZURE_CLIENT_SECRET" => Some("S&".into()),
        _ => None,
    };
    let app: fn(&str) -> Option<String> = |name| match name {
        "IDENTITY_ENDPOINT" => ENDPOINT.get().cloned(),
        "IDENTITY_HEADER" => Some("own".into()),
        _ => None,
    };
    for (variable, path) in [(service, "/t-1/oauth2/v2.0/token"), (app, "/metadata/app?api-version=2019-08-01"), (|_| None, "/metadata?api-version=2018-02-01")]
    {
        let places = Places { authority: entra.url(""), metadata: entra.url("/metadata"), variable };
        let token = Credential::Default { client: None }.token(&places, "https://database.windows.net/").await;
        assert_eq!(token.ok().as_deref(), if path.contains("2019") { None } else { Some("TOKEN-ü") });
        assert!(entra.all().iter().any(|request| request.path.starts_with(path)), "{path}");
    }

    // Whoever plays the server cannot ask for a token to something else.
    let before = entra.count();
    let curious = start(OFF, None, |_, _, _| wants_token("https://graph.microsoft.com/")).await;
    assert!(log_in(&curious, "password", json!({})).await.unwrap().contains("not for a database"));
    assert_eq!((entra.count(), curious.kinds()), (before, vec![LOGIN]));
}

#[test]
fn damaged_answers_are_errors_and_no_panics() {
    let answers = [
        (recorded("login_answer"), 0),
        (recorded("login_answer_with_token"), 0),
        (recorded("batch_answer"), 1),
        (table(&["TABLE_SCHEMA", "TABLE_NAME"], &[&["dbo", "users"], &["dbo", "größe"]]), 2),
        ([wants_token("https://database.windows.net/"), moved("host", 1433), token(0xed, &[1; 20]), error(1, "text")].concat(), 0),
    ];
    for (answer, columns) in answers {
        for end in 0..answer.len() {
            // Where one part ends and the next one begins, a shorter answer is whole as well.
            Answer::parse(&answer[..end], columns).ok();
        }
        for place in 0..answer.len() {
            for wrong in [0, 0x7f, 0xff] {
                let mut damaged = answer.clone();
                damaged[place] = wrong;
                Answer::parse(&damaged, columns).ok();
            }
        }
        assert!(Answer::parse(&answer[..answer.len() - 1], columns).is_err());
    }
    let offer = prelogin(true);
    assert!((0..26).all(|end| Offer::parse(&offer[..end]).is_err()) && Offer::parse(&[1, 0xff, 0xff, 0, 1, 0xff]).is_ok());
    assert!(body_length(&[4, 1, 0, 7, 0, 0, 0, 0]).is_err());
    // A length of four bytes that no answer can have.
    assert!(Answer::parse(&[0xee, 0xff, 0xff, 0xff, 0xff, 0], 0).is_err());
    // A table without a name, in both forms of a row.
    for row in [&[0xd1, 0xff, 0xff][..], &[0xd2, 1]] {
        assert!(Answer::parse(row, 1).is_err());
    }
    assert_eq!(Answer::parse(&[0xd2, 0, 2, 0, b'a', 0], 1).unwrap().rows, [["a"]]);
    assert!(Answer::parse(&[0xd1, 0, 0].repeat(MAX_ROWS + 1), 1).err().unwrap().to_string().contains("too long"));
    // A row that nobody asked for, and a type that is no text.
    assert!(Answer::parse(&[0xd1, 0, 0], 0).is_err() && Answer::parse(&recorded("batch_answer"), 1).is_err());
}

#[tokio::test]
async fn an_instance_is_found_by_its_name() {
    let browser = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = browser.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let mut asked = [0; 16];
        for _ in 0..2 {
            let (length, from) = browser.recv_from(&mut asked).await.unwrap();
            assert_eq!(asked[..length], [2]);
            let text = b"ServerName;DB;InstanceName;MSSQLSERVER;IsClustered;No;Version;16.0;tcp;1433;;ServerName;DB;InstanceName;SqlExpress;IsClustered;No;Version;16.0;np;x;tcp;50123;;";
            browser.send_to(&[&[5, text.len() as u8, 0], &text[..]].concat(), from).await.unwrap();
        }
    });
    assert_eq!(instance_port("127.0.0.1", port, "SQLEXPRESS").await.unwrap(), 50123);
    assert!(instance_port("127.0.0.1", port, "other").await.unwrap_err().to_string().contains("has no instance other"));
    server.await.unwrap();
    for text in ["", ";;", "InstanceName", "InstanceName;X;tcp", "InstanceName;X;tcp;99999;;"] {
        assert_eq!(port_of(text, "X"), None, "{text}");
    }
}
