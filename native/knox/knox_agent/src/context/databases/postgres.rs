// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Reads a PostgreSQL database for the model: in one read-only transaction, with limits, and with names and values that cannot leave their
//! place in a statement. Values come as text and get the shape that the JSON of 2.x's driver had.

use super::postgres_settings::Settings;
use super::{CONNECT_LIMIT, MAX_TABLES, MAX_VALUE_CHARS, STATEMENT_LIMIT, milliseconds, shortened, socket, tcp, variable, within};
use crate::context::params::Params;
use anyhow::{Result, bail};
use indexmap::IndexMap;
use knox_util::i18n::t_with;
use knox_util::js;
use serde_json::{Map, Number, Value, json};
use std::collections::HashMap;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_postgres::config::SslMode;
use tokio_postgres::{Client, Config, NoTls, SimpleQueryMessage, SimpleQueryRow};

pub(in crate::context) struct Database(Client);

/// A column, with the name of its type in the catalog, such as `int4` and `_int4` for a list of them.
pub(in crate::context) struct Column {
    pub name: String,
    pub data_type: String,
    pub max_length: Option<u32>,
    udt: String,
}

/// A text as a literal of SQL; [`name`] makes the name of a table.
fn literal(text: &str) -> String {
    let quoted = text.replace('\'', "''");
    // Without the `E`, a backslash means itself or not, as the server is set up.
    if quoted.contains('\\') { format!("E'{}'", quoted.replace('\\', "\\\\")) } else { format!("'{quoted}'") }
}

fn name(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

/// `pg` begins with this question, and the server answers with one letter.
const TLS_REQUEST: [u8; 8] = [0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f];

async fn open(settings: Settings, config: &Config) -> Result<Database> {
    let Settings { host, port, tls, direct, hints, .. } = settings;
    let mut stream = if host.starts_with('/') { socket(&format!("{host}/.s.PGSQL.{port}")).await? } else { Box::new(tcp(&host, port).await?) };
    if let Some(mut tls) = tls {
        if direct {
            tls.protocol = Some(b"postgresql");
        } else {
            stream.write_all(&TLS_REQUEST).await?;
            if stream.read_u8().await? != b'S' {
                bail!(t_with("databaseServerWithoutTls", &[("option", &hints.off)]));
            }
        }
        // A socket has no name to check.
        let name = if host.starts_with('/') { "localhost" } else { &host };
        stream = Box::new(tls.connect(stream, name, hints).await?);
    }
    let (client, connection) = config.connect_raw(stream, NoTls).await?;
    // It ends with the client, which also gets its errors.
    drop(tokio::spawn(connection));
    Ok(Database(client))
}

impl Database {
    /// Dropping it closes the connection, also in the middle of a statement.
    pub async fn connect(params: &Params) -> Result<Self> {
        let settings = Settings::read(params, &variable)?;
        let mut config = Config::new();
        // `open` has done that.
        config.ssl_mode(SslMode::Disable);
        config.application_name(&settings.application);
        settings.user.as_ref().map(|user| config.user(user));
        settings.password.as_ref().map(|password| config.password(password));
        settings.database.as_ref().map(|database| config.dbname(database));
        settings.options.as_ref().map(|options| config.options(options));
        let limit = milliseconds(params, "connectionTimeoutMillis").unwrap_or(CONNECT_LIMIT);
        let database = within(limit, open(settings, &config)).await?;
        // One transaction and not settings of the session, which a connection pooler would give to others.
        let seconds = STATEMENT_LIMIT.as_secs();
        database.0.batch_execute(&format!("BEGIN READ ONLY; SET LOCAL statement_timeout = '{seconds}s'")).await?;
        Ok(database)
    }

    async fn rows(&self, sql: &str) -> Result<Vec<SimpleQueryRow>> {
        let messages = self.0.simple_query(sql).await?;
        Ok(messages.into_iter().filter_map(|message| if let SimpleQueryMessage::Row(row) = message { Some(row) } else { None }).collect())
    }

    /// The names of the tables and views in a schema.
    pub async fn tables(&self, schema: &str) -> Result<Vec<String>> {
        let sql = format!("SELECT table_name FROM information_schema.tables WHERE table_schema = {} LIMIT {MAX_TABLES}", literal(schema));
        Ok(self.rows(&sql).await?.iter().filter_map(|row| row.get(0).map(str::to_string)).collect())
    }

    /// The columns by table.
    pub async fn columns(&self, schema: &str, table: Option<&str>) -> Result<IndexMap<String, Vec<Column>>> {
        let table = table.map(|table| format!(" AND table_name = {}", literal(table))).unwrap_or_default();
        let sql = format!(
            "SELECT table_name, column_name, data_type, character_maximum_length, udt_name FROM information_schema.columns \
             WHERE table_schema = {}{table} ORDER BY table_name, ordinal_position",
            literal(schema)
        );
        let mut tables: IndexMap<String, Vec<Column>> = IndexMap::new();
        for row in self.rows(&sql).await? {
            let text = |index| row.get(index).unwrap_or_default().to_string();
            let max_length = row.get(3).and_then(|length| length.parse().ok());
            tables.entry(text(0)).or_default().push(Column { name: text(1), data_type: text(2), max_length, udt: text(4) });
        }
        Ok(tables)
    }

    /// The first rows of a table as objects.
    pub async fn sample(&self, schema: &str, table: &str, columns: &[Column], count: usize) -> Result<Vec<Value>> {
        let types: HashMap<&str, &str> = columns.iter().map(|column| (column.name.as_str(), column.udt.as_str())).collect();
        let rows = self.rows(&format!("SELECT * FROM {}.{} LIMIT {count}", name(schema), name(table))).await?;
        let object = |row: &SimpleQueryRow| {
            let cells = row.columns().iter().enumerate();
            let cell = |(index, column): (usize, &tokio_postgres::SimpleColumn)| {
                let kind = types.get(column.name()).copied().unwrap_or("text");
                (column.name().to_string(), row.get(index).map_or(Value::Null, |text| value(kind, text)))
            };
            Value::Object(cells.map(cell).collect::<Map<_, _>>())
        };
        Ok(rows.iter().map(object).collect())
    }
}

/// What a value of type `kind` is in JSON. A date is taken as UTC; 2.x took one without a zone as local time.
fn value(kind: &str, text: &str) -> Value {
    if js::len(text) > MAX_VALUE_CHARS {
        return shortened(text).into();
    }
    if let Some(kind) = kind.strip_prefix('_') {
        return list(kind, text).unwrap_or_else(|| text.into());
    }
    match kind {
        "bool" => (text == "t").into(),
        "int2" | "int4" | "oid" => text.parse::<i64>().map_or_else(|_| text.into(), Value::from),
        "float4" | "float8" => text.parse().ok().and_then(Number::from_f64).map_or(Value::Null, Value::Number),
        "json" | "jsonb" => serde_json::from_str(text).unwrap_or_else(|_| text.into()),
        "date" | "timestamp" | "timestamptz" => {
            let with_minutes = re!(r"(:\d\d(?:\.\d+)?[+-]\d\d)$").replace(text, "$1:00");
            js::parse_date(&with_minutes).map_or_else(|| text.into(), |time| js::iso_string(time).into())
        }
        "interval" => interval(text).unwrap_or_else(|| text.into()),
        _ => text.into(),
    }
}

/// `1 year 2 mons -3 days 04:05:06.789`, only with the parts that are not zero.
fn interval(text: &str) -> Option<Value> {
    let mut parts = Map::new();
    let mut add = |name: &str, number: f64| {
        if number != 0.0 {
            parts.insert(name.into(), json!(number));
        }
    };
    let words = re!(r"([+-]?\d+) (year|mon|day)s?").captures_iter(text);
    for found in words {
        let name = match &found[2] {
            "year" => "years",
            "mon" => "months",
            _ => "days",
        };
        add(name, found[1].parse().ok()?);
    }
    if let Some(clock) = re!(r"([+-]?)(\d+):(\d\d):(\d\d)(?:\.(\d+))?$").captures(text) {
        let sign = if &clock[1] == "-" { -1.0 } else { 1.0 };
        for (index, name) in [(2, "hours"), (3, "minutes"), (4, "seconds")] {
            add(name, sign * clock[index].parse::<f64>().ok()?);
        }
        if let Some(fraction) = clock.get(5) {
            add("milliseconds", sign * format!("0.{}", fraction.as_str()).parse::<f64>().ok()? * 1000.0);
        }
    } else if text.is_empty() {
        return None;
    }
    Some(Value::Object(parts))
}

/// `{1,"a b",NULL,{2}}`; `None` when it is written in another way.
fn list(kind: &str, text: &str) -> Option<Value> {
    // Of lists, 2.x gave exact numbers as rounded ones.
    let element = |text: String| if kind == "numeric" { value("float8", &text) } else { value(kind, &text) };
    // Bounds, such as `[0:1]={…}`, say nothing about the values.
    let text = if text.starts_with('[') { text.split_once('=')?.1 } else { text };
    let mut open: Vec<Vec<Value>> = Vec::new();
    let mut letters = text.chars().peekable();
    loop {
        match letters.next()? {
            '{' => open.push(Vec::new()),
            '}' => {
                let done = Value::Array(open.pop()?);
                match open.last_mut() {
                    Some(outer) => outer.push(done),
                    None => return letters.next().is_none().then_some(done),
                }
            }
            ',' => {}
            '"' => {
                let mut item = String::new();
                loop {
                    match letters.next()? {
                        '"' => break,
                        '\\' => item.push(letters.next()?),
                        letter => item.push(letter),
                    }
                }
                open.last_mut()?.push(element(item));
            }
            first => {
                let mut item = String::from(first);
                while let Some(letter) = letters.next_if(|letter| !matches!(letter, ',' | '}')) {
                    item.push(letter);
                }
                open.last_mut()?.push(if item == "NULL" { Value::Null } else { element(item) });
            }
        }
    }
}

/// The text of an error as 2.x had it. The server's message says what is wrong; its details may hold values of rows.
pub(in crate::context) fn describe(error: &anyhow::Error) -> String {
    match error.downcast_ref::<tokio_postgres::Error>().and_then(tokio_postgres::Error::as_db_error) {
        Some(error) => format!("error: {}", error.message()),
        None => format!("Error: {error:#}"),
    }
}

#[cfg(test)]
pub(in crate::context) mod stand_in {
    //! A server for one connection that speaks as much of the protocol as `simple_query` needs.

    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    /// Names of columns, and rows.
    pub type Answer = (Vec<&'static str>, Vec<Vec<Option<String>>>);

    pub struct Server {
        pub port: u16,
        /// The password, then the statements.
        pub got: Arc<Mutex<Vec<String>>>,
    }

    fn message(kind: u8, body: &[u8]) -> Vec<u8> {
        [&[kind][..], &(body.len() as i32 + 4).to_be_bytes(), body].concat()
    }

    async fn serve(
        mut stream: impl AsyncRead + AsyncWrite + Unpin,
        got: &Mutex<Vec<String>>,
        answer: impl Fn(&str) -> Result<Answer, String>,
    ) -> std::io::Result<()> {
        let length = stream.read_i32().await?;
        stream.read_exact(&mut vec![0; length as usize - 4]).await?;
        stream.write_all(&message(b'R', &3_i32.to_be_bytes())).await?;
        loop {
            let kind = stream.read_u8().await?;
            let length = stream.read_i32().await?;
            let mut body = vec![0; length as usize - 4];
            stream.read_exact(&mut body).await?;
            let text = String::from_utf8_lossy(&body).trim_end_matches('\0').to_string();
            got.lock().unwrap().push(text.clone());
            let mut reply = Vec::new();
            match kind {
                b'p' => reply.extend(message(b'R', &0_i32.to_be_bytes())),
                b'Q' => match answer(&text) {
                    Ok((columns, rows)) => {
                        let mut description = (columns.len() as i16).to_be_bytes().to_vec();
                        for column in columns {
                            description.extend(column.as_bytes());
                            // Table, number, type, size, modifier and format, which nobody reads.
                            description.extend([0; 19]);
                        }
                        reply.extend(message(b'T', &description));
                        for row in rows {
                            let mut body = (row.len() as i16).to_be_bytes().to_vec();
                            for cell in row {
                                body.extend(cell.as_ref().map_or(-1, |cell| cell.len() as i32).to_be_bytes());
                                body.extend(cell.unwrap_or_default().as_bytes());
                            }
                            reply.extend(message(b'D', &body));
                        }
                        reply.extend(message(b'C', b"SELECT 1\0"));
                    }
                    Err(error) => reply.extend(message(b'E', format!("SERROR\0C42P01\0M{error}\0DKey (id)=(7)\0\0").as_bytes())),
                },
                _ => return Ok(()),
            }
            reply.extend(message(b'Z', b"T"));
            stream.write_all(&reply).await?;
        }
    }

    pub async fn start(answer: impl Fn(&str) -> Result<Answer, String> + Send + Sync + 'static) -> Server {
        start_tls(None, answer).await
    }

    /// With TLS from the first byte on, or after the question of the client.
    pub async fn start_tls(tls: Option<TlsAcceptor>, answer: impl Fn(&str) -> Result<Answer, String> + Send + Sync + 'static) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (port, got) = (listener.local_addr().unwrap().port(), Arc::<Mutex<Vec<String>>>::default());
        let seen = Arc::clone(&got);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                // The end of a connection is an error of reading.
                let Some(tls) = &tls else {
                    serve(stream, &seen, &answer).await.ok();
                    continue;
                };
                let mut first = [0];
                stream.peek(&mut first).await.unwrap();
                if first == [0] {
                    stream.read_exact(&mut [0; 8]).await.unwrap();
                    stream.write_all(b"S").await.unwrap();
                }
                if let Ok(stream) = tls.accept(stream).await {
                    serve(stream, &seen, &answer).await.ok();
                }
            }
        });
        Server { port, got }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::databases::testing::Authority;
    use crate::testing::fixture;
    use knox_util::testing::TempDir;

    /// The names of the catalog for those in the fixture.
    fn udt(data_type: &str, text: &str) -> &'static str {
        match data_type {
            "smallint" => "int2",
            "integer" => "int4",
            "bigint" => "int8",
            "real" => "float4",
            "double precision" => "float8",
            "boolean" => "bool",
            "timestamp without time zone" => "timestamp",
            "timestamp with time zone" => "timestamptz",
            "ARRAY" if text.contains('1') => "_int4",
            "ARRAY" => "_text",
            "oid" => "oid",
            "json" => "json",
            "jsonb" => "jsonb",
            "date" => "date",
            "interval" => "interval",
            _ => "text",
        }
    }

    #[test]
    fn values_are_those_of_2_x() {
        for case in fixture::<Value>("context_providers.json")["pg_values"].as_array().unwrap() {
            let [kind, text, json] = ["type", "text", "json"].map(|key| case[key].as_str().unwrap());
            assert_eq!(js::stringify(&value(udt(kind, text), text)).unwrap(), json, "{kind} {text}");
        }
    }

    #[test]
    fn values_with_parts() {
        for (kind, text, json) in [
            ("interval", "1 year 2 mons -3 days +04:05:06.789", r#"{"years":1,"months":2,"days":-3,"hours":4,"minutes":5,"seconds":6,"milliseconds":789}"#),
            ("interval", "-00:00:01.5", r#"{"seconds":-1,"milliseconds":-500}"#),
            ("interval", "00:00:00", "{}"),
            ("_int4", "{{1,2},{3,NULL}}", "[[1,2],[3,null]]"),
            ("_text", r#"{"a\"b","NULL",NULL,"x,y"}"#, r#"["a\"b","NULL",null,"x,y"]"#),
            ("_numeric", "{1.10}", "[1.1]"),
            ("_int8", "[0:1]={7,8}", r#"["7","8"]"#),
            ("_text", "{a", r#""{a""#),
            ("int4", "x", r#""x""#),
            ("timestamptz", "infinity", r#""infinity""#),
        ] {
            assert_eq!(js::stringify(&value(kind, text)).unwrap(), json, "{kind} {text}");
        }
        assert!(value("jsonb", &"x".repeat(20_000)).as_str().unwrap().ends_with("x… (20000 characters)"));
    }

    fn params(connection: &str) -> Params {
        Params::from(Some(&json!({ "connectionString": connection })))
    }

    /// `KNOX_TEST_PG_TLS_URL`, such as `postgres://me:password@db.example.com/test?sslrootcert=/path/of/ca.crt`.
    #[tokio::test]
    async fn a_real_server_is_read_through_tls() {
        let Ok(url) = std::env::var("KNOX_TEST_PG_TLS_URL") else { return eprintln!("skipped: KNOX_TEST_PG_TLS_URL is not set") };
        for more in ["", "&sslnegotiation=direct"] {
            let database = match Database::connect(&params(&format!("{url}{more}"))).await {
                Ok(database) => database,
                // Before PostgreSQL 17 a server waits for the question.
                Err(error) if !more.is_empty() => return eprintln!("no direct TLS: {error:#}"),
                Err(error) => panic!("{error:#}"),
            };
            let rows = database.rows("SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()").await.unwrap();
            assert_eq!(rows[0].get(0), Some("t"));
            assert!(database.tables("pg_catalog").await.unwrap().contains(&"pg_class".into()));
            assert_eq!(database.columns("pg_catalog", Some("pg_class")).await.unwrap()["pg_class"][1].name, "relname");
            let refused = database.rows("CREATE TABLE knox_other (id int)").await.err().unwrap();
            assert!(describe(&refused).contains("read-only transaction"), "{refused:#}");
        }
    }

    #[tokio::test]
    async fn tls_comes_before_the_login() {
        let authority = Authority::new();
        let dir = TempDir::new("postgres-tls");
        let ca = dir.path().join("ca.crt");
        std::fs::write(&ca, authority.pem()).unwrap();
        let acceptor = authority.acceptor(&authority.issue(&["localhost"], "db"), false);
        let server = stand_in::start_tls(Some(acceptor), |_| Ok((vec!["table_name"], vec![vec![Some("users".into())]]))).await;
        let url = |host: &str, more: &str| params(&format!("postgres://me:SECRET@{host}:{}/shop?{more}", server.port));
        let trusted = format!("sslrootcert={}", ca.display());
        for more in [trusted.clone(), format!("{trusted}&sslnegotiation=direct"), "sslmode=no-verify".into()] {
            assert_eq!(Database::connect(&url("localhost", &more)).await.unwrap().tables("public").await.unwrap(), ["users"], "{more}");
        }
        for (host, more, words) in [("localhost", "sslmode=require", "`sslrootcert`"), ("127.0.0.1", trusted.as_str(), "another name")] {
            let error = format!("{:?}", Database::connect(&url(host, more)).await.err().unwrap());
            assert!(error.contains(words) && error.contains("`sslmode=no-verify`") && !error.contains("SECRET"), "{error}");
        }
        let logins = server.got.lock().unwrap().iter().filter(|text| *text == "SECRET").count();
        assert_eq!(logins, 3, "nobody who was refused got the password");
    }

    #[tokio::test]
    async fn a_server_without_tls_gets_no_login() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut question = [0; 8];
            stream.read_exact(&mut question).await.unwrap();
            stream.write_all(b"N").await.unwrap();
            let mut rest = Vec::new();
            stream.read_to_end(&mut rest).await.unwrap();
            (question, rest)
        });
        let connection = json!({ "host": "127.0.0.1", "port": port, "user": "me", "password": "SECRET", "ssl": { "rejectUnauthorized": false } });
        let error = Database::connect(&Params::from(Some(&connection))).await.err().unwrap().to_string();
        assert!(error.contains("`ssl: false`"), "{error}");
        assert_eq!(server.await.unwrap(), (TLS_REQUEST, vec![]));
    }

    #[test]
    fn names_and_texts_stay_in_their_place() {
        assert_eq!(literal(r"a' OR '1'='1\"), r"E'a'' OR ''1''=''1\\'");
        assert_eq!(name(r#"users"; DROP TABLE x; --"#), r#""users""; DROP TABLE x; --""#);
    }
}
