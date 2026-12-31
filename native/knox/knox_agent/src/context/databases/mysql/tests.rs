// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::context::databases::testing::{Authority, MySql, hex, pem};
use crate::testing::fixture;
use serde_json::Value;
use tokio::io::AsyncReadExt;

const SCHEMA: &[&str] = &[
    "CREATE TABLE `knox``users` (id INT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY, email VARCHAR(190) NOT NULL, name VARCHAR(40) DEFAULT 'it''s \"new\"', UNIQUE KEY email (email)) DEFAULT CHARSET=utf8mb4",
    "CREATE TABLE `knox.dotted` (`a b` INT, `10` INT, `2` TINYINT(1) DEFAULT 0, `größe` SET('klein','groß'))",
    "CREATE VIEW knox_view AS SELECT id, email FROM `knox``users`",
];
const DROP: &[&str] = &["DROP VIEW IF EXISTS knox_view", "DROP TABLE IF EXISTS `knox``users`, `knox.dotted`"];

fn params(value: Value) -> Params {
    Params::from(Some(&value))
}

/// `KNOX_TEST_MYSQL_URL`, such as `mysql://root:password@127.0.0.1:3306/test`: a server where the test may make tables.
fn live() -> Option<String> {
    let url = std::env::var("KNOX_TEST_MYSQL_URL").ok();
    if url.is_none() {
        eprintln!("skipped: KNOX_TEST_MYSQL_URL is not set");
    }
    url
}

#[tokio::test]
async fn a_real_server_is_read() {
    let Some(url) = live() else { return };
    let connection = params(json!({ "uri": url }));
    let mut database = Database::connect(&with_uri(&connection).unwrap()).await.unwrap();
    for sql in DROP.iter().chain(SCHEMA) {
        database.rows(sql, 0).await.unwrap_or_else(|error| panic!("{sql}: {error}"));
    }
    let tables = tables(&connection, &|name| name.starts_with("knox")).await;
    let names = super::tables(&connection, &|_| false).await;
    database.start_reading().await.unwrap();
    let refused = database.rows("INSERT INTO `knox.dotted` (`10`) VALUES (1)", 0).await;
    drop(database);
    let mut database = Database::connect(&with_uri(&connection).unwrap()).await.unwrap();
    for sql in DROP {
        database.rows(sql, 0).await.unwrap();
    }
    let tables = tables.unwrap();
    // The words for a number differ: `int(11)` and `int`.
    assert!(tables["knox`users"]["id"]["type"].as_str().unwrap().ends_with("unsigned"));
    assert_eq!(tables["knox`users"]["id"]["key"], "PRI");
    assert_eq!(tables["knox`users"]["name"], json!({ "type": "varchar(40)", "nullable": true, "key": "", "default": "it's \"new\"" }));
    assert_eq!(tables["knox_view"]["email"], json!({ "type": "varchar(190)", "nullable": false, "key": "", "default": null }));
    assert_eq!(tables["knox.dotted"].as_object().unwrap().keys().collect::<Vec<_>>(), ["2", "10", "a b", "größe"]);
    assert_eq!(tables["knox.dotted"]["größe"]["type"], "set('klein','groß')");
    assert!(names.unwrap()["knox.dotted"].as_object().unwrap().is_empty());
    let refused = refused.unwrap_err().to_string();
    assert!(refused.contains("READ ONLY"), "{refused}");
}

fn me(server: &MySql, more: Value) -> Params {
    let mut all = json!({ "host": "127.0.0.1", "port": server.port, "user": "me", "password": "SECRET", "database": "shop" });
    all.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    params(all)
}

fn recorded(server: &str, part: &str) -> Vec<u8> {
    hex(fixture::<Value>("databases.json")["mysql"][server][part].as_str().unwrap())
}

#[tokio::test]
async fn the_tables_are_those_of_2_x() {
    for (name, expected) in fixture::<Value>("databases.json")["mysql"].as_object().unwrap() {
        let server = MySql::recorded(name).await;
        let found = tables(&me(&server, json!({})), &|_| true).await.unwrap();
        assert_eq!(Value::Object(found).to_string(), expected["tables"].as_str().unwrap(), "{name}");
        let got = server.ended().await;
        assert_eq!(got[1], (0, b"\x03START TRANSACTION READ ONLY".to_vec()));
        assert!(got.iter().all(|(_, body)| !String::from_utf8_lossy(body).contains("SECRET")));
        let one = tables(&me(&server, json!({})), &|table| table == "users").await.unwrap();
        assert_eq!(one["users"].to_string(), serde_json::from_str::<Value>(expected["tables"].as_str().unwrap()).unwrap()["users"].to_string());
        assert_eq!(one["orders"], json!({}));
        // Every table the first time, and one the second time.
        let described = server.ended().await.iter().filter(|(_, body)| body.starts_with(b"\x03DESCRIBE")).count();
        assert_eq!(described, one.len() + 1);
    }
}

#[test]
fn logins_are_those_of_mysql2() {
    let logins = &fixture::<Value>("databases.json")["mysql_logins"];
    let scramble = hex(logins["scramble"].as_str().unwrap());
    for login in logins["answers"].as_array().unwrap() {
        let [method, password, answer] = ["method", "password", "answer"].map(|key| login[key].as_str().unwrap());
        let method = Method::named(method).unwrap();
        assert_eq!(method.answer(password, &scramble, Privacy::Open), hex(answer), "{method:?} {password}");
        assert_eq!(Method::named(method.name()), Some(method));
    }
    // This one waits for the key, unless nobody else reads.
    assert_eq!(Method::Sha256.answer("p", &scramble, Privacy::Open), [1]);
    assert_eq!(Method::Sha256.answer("p", &scramble, Privacy::Local), [1]);
    assert_eq!(Method::Sha256.answer("p", &scramble, Privacy::Tls), b"p\0");
}

#[test]
fn a_password_is_encrypted_with_the_key_of_the_server() {
    use aws_lc_rs::encoding::AsDer;
    use aws_lc_rs::rsa::{KeySize, OaepPrivateDecryptingKey, PrivateDecryptingKey};
    let private = PrivateDecryptingKey::generate(KeySize::Rsa2048).unwrap();
    let public = private.public_key().as_der().unwrap();
    let pem = pem("PUBLIC KEY", public.as_ref());
    let sent = encrypted("pä$$ wörd that is longer than the scramble", &[7; 20], pem.as_bytes()).unwrap();
    let mut out = vec![0; 256];
    let read = OaepPrivateDecryptingKey::new(private).unwrap().decrypt(&OAEP_SHA1_MGF1SHA1, &sent, &mut out, None).unwrap();
    assert_eq!(read.iter().map(|byte| byte ^ 7).collect::<Vec<_>>(), "pä$$ wörd that is longer than the scramble\0".as_bytes());
    for (scramble, key) in [(&[7; 20][..], &b"no key"[..]), (&[], pem.as_bytes()), (&[7; 20], b"-----BEGIN PUBLIC KEY-----\nMAA=\n-----END PUBLIC KEY-----")] {
        assert!(!format!("{:?}", encrypted("SECRET", scramble, key).unwrap_err()).contains("SECRET"));
    }
    assert!(encrypted(&"x".repeat(300), &[7; 20], pem.as_bytes()).unwrap_err().to_string().contains("too long"));
}

fn packet(number: u8, body: &[u8]) -> Vec<u8> {
    [&(body.len() as u32 | u32::from(number) << 24).to_le_bytes(), body].concat()
}

const OK: &[u8] = &[0, 0, 0, 2, 0, 0, 0];
const SCRAMBLE_2: &[u8; 21] = b"abcdefghijklmnopqrst\0";

/// What the server says after the first packet of a login, and what the client sent then.
async fn exchange(more: Value, tls: bool, replies: &'static [&'static [u8]]) -> (Option<String>, Vec<Vec<u8>>) {
    let authority = Authority::new();
    let acceptor = tls.then(|| authority.acceptor(&authority.issue(&["127.0.0.1"], "db"), false));
    let first = if tls { 2 } else { 1 };
    let server = MySql::start(recorded("MySQL 8.4", "greeting"), acceptor, move |number, _| {
        let reply = *replies.get(usize::from(number - first) / 2)?;
        // After this one the server goes on by itself.
        let more = if reply == [1, 3] { packet(number + 2, OK) } else { Vec::new() };
        Some([packet(number + 1, reply), more].concat())
    });
    let server = server.await;
    let mut connection = me(&server, more);
    if tls {
        connection = connection.with_defaults(serde_json::from_value(json!({ "ssl": { "ca": authority.pem() } })).unwrap());
    }
    let error = Database::connect(&connection).await.err().map(|error| format!("{error:#}"));
    let got = server.got.lock().unwrap().iter().skip(1).map(|(_, body)| body.clone()).collect();
    (error, got)
}

#[tokio::test]
async fn the_server_chooses_the_login() {
    let native: Vec<u8> = [b"\xfemysql_native_password\0", &SCRAMBLE_2[..]].concat();
    let native: &'static [u8] = native.leak();
    let clear: &'static [u8] = b"\xfemysql_clear_password\0";
    let sha256: &'static [u8] = [b"\xfesha256_password\0", &SCRAMBLE_2[..]].concat().leak();
    let answer = |password: &str| Method::Native.answer(password, &SCRAMBLE_2[..20], Privacy::Open);

    assert_eq!(exchange(json!({}), false, &[OK]).await, (None, vec![]));
    let replies: &'static [&'static [u8]] = vec![native, OK].leak();
    assert_eq!(exchange(json!({}), false, replies).await, (None, vec![answer("SECRET")]));
    // One password for each factor.
    let second: &'static [u8] = [b"\x02mysql_native_password\0", &SCRAMBLE_2[..]].concat().leak();
    let replies: &'static [&'static [u8]] = vec![second, second, OK].leak();
    let passwords = json!({ "password2": "two", "password3": "three" });
    assert_eq!(exchange(passwords, false, replies).await, (None, vec![answer("two"), answer("three")]));
    let replies: &'static [&'static [u8]] = vec![second, second, second, OK].leak();
    assert!(exchange(json!({ "password2": "two" }), false, replies).await.0.unwrap().contains("more passwords"));

    // The password itself goes out only when the connection allows it, or when nobody else reads.
    let replies: &'static [&'static [u8]] = vec![clear, OK].leak();
    let (error, got) = exchange(json!({}), true, replies).await;
    assert!(error.unwrap().contains("enableCleartextPlugin") && got.is_empty());
    assert_eq!(exchange(json!({ "enableCleartextPlugin": true }), true, replies).await, (None, vec![b"SECRET\0".to_vec()]));
    let replies: &'static [&'static [u8]] = vec![sha256, OK].leak();
    assert_eq!(exchange(json!({}), true, replies).await, (None, vec![b"SECRET\0".to_vec()]));
    assert_eq!(exchange(json!({}), true, &[&[1, 4], OK]).await, (None, vec![b"SECRET\0".to_vec()]));
    assert_eq!(exchange(json!({}), true, &[&[1, 3]]).await, (None, vec![]));

    const REFUSED: [(&[&[u8]], &str); 7] = [
        (&[b"\xfe"], "MySQL 4.0"),
        (&[b"\xfedialog\0"], "`dialog`"),
        (&[b"\xff\x15\x04#28000Access denied for user 'me'"], "Access denied for user 'me'"),
        (&[b"\xff\x15\x04"], "error 1045"),
        (&[b"\x01\x04", b"\x01no key"], "public key"),
        (&[b"\x09"], "damaged"),
        (&[], "closed the connection"),
    ];
    for (replies, words) in REFUSED {
        let error = exchange(json!({}), false, replies).await.0.unwrap();
        assert!(error.contains(words) && !error.contains("SECRET"), "{error}");
    }
}

#[tokio::test]
async fn a_login_waits_for_the_encryption_that_was_asked_for() {
    let mut greeting = recorded("MySQL 8.4", "greeting");
    let place = 4 + 1 + greeting[5..].iter().position(|byte| *byte == 0).unwrap() + 1 + 4 + 8 + 1;
    greeting[place + 1] &= !((SSL >> 8) as u8);
    let server = MySql::start(greeting, None, |_, _| None).await;
    let error = Database::connect(&me(&server, json!({ "ssl": {} }))).await.err().unwrap().to_string();
    assert!(error.contains("ssl: false") && server.got.lock().unwrap().is_empty(), "{error}");
}

#[test]
fn an_uri_fills_what_is_missing() {
    let read = |value| Settings::read(&with_uri(&params(value)).unwrap()).unwrap();
    let all = read(json!({ "uri": "mysql://me:p%40ss@db.example.com:3307/my%20shop?enableCleartextPlugin=true" }));
    assert_eq!((all.host.as_str(), all.port, all.user.as_str(), all.passwords[0].as_str()), ("db.example.com", 3307, "me", "p@ss"));
    assert!(all.database == "my shop" && all.may_send_password);
    let mixed = read(json!({ "uri": "mysql://me:one@[::1]/shop", "password": "two", "port": 0 }));
    assert_eq!((mixed.host.as_str(), mixed.port, mixed.passwords[0].as_str()), ("::1", 3306, "two"));
    let error = format!("{:?}", with_uri(&params(json!({ "uri": "SECRET" }))).err().unwrap());
    assert!(error.contains("`uri`") && !error.contains("SECRET"));
    assert!(Settings::read(&params(json!({ "host": "x" }))).err().unwrap().to_string().contains("`database`"));
    assert!(Settings::read(&params(json!({ "database": "x", "port": "SECRET" }))).err().unwrap().to_string().contains("`port`"));
}

/// The rows in an answer that ends there.
async fn rows_of(answer: &[u8]) -> Result<Vec<Vec<Option<String>>>> {
    let (mut server, client) = tokio::io::duplex(answer.len().max(1024));
    server.write_all(answer).await.unwrap();
    server.shutdown().await.unwrap();
    let mut database = Database { stream: Box::new(client), incoming: Incoming { left: 1 << 16 }, number: 0, privacy: Privacy::Open };
    let rows = database.rows("SELECT", 100).await;
    server.read_u8().await.unwrap();
    rows
}

#[tokio::test]
async fn damaged_answers_are_errors_and_no_panics() {
    let answers = fixture::<Value>("databases.json")["mysql"]["MariaDB 11.8"]["answers"].clone();
    let whole = hex(answers["SHOW TABLES"].as_str().unwrap());
    assert_eq!(rows_of(&whole).await.unwrap().len(), 4);
    for end in 0..whole.len() {
        assert!(rows_of(&whole[..end]).await.is_err(), "{end}");
    }
    for place in 0..whole.len() {
        for wrong in [0, 1, 0xfb, 0xfc, 0xfe, 0xff] {
            let mut damaged = whole.clone();
            damaged[place] = wrong;
            rows_of(&damaged).await.ok();
        }
    }
    let error = async |answer: &[u8]| rows_of(answer).await.unwrap_err().to_string();
    // It would read a file of this computer.
    assert_eq!(error(&packet(1, b"\xfb/etc/passwd")).await, "The server asks for a file, which it does not get");
    assert_eq!(error(&packet(1, b"\xff\x7a\x04#42S02Table 'x' doesn't exist")).await, "Table 'x' doesn't exist");
    assert_eq!(error(&[0xff, 0xff, 0xff, 1]).await, "The answer of the server is too long");
    assert_eq!(error(&packet(1, &vec![1; 1 << 16])).await, "The answer of the server is too long");

    let greeting = &recorded("MySQL 8.4", "greeting")[4..];
    let end = greeting.len() - "caching_sha2_password\0".len();
    assert!((0..end - 1).all(|end| Greeting::parse(&greeting[..end]).is_err()));
    assert_eq!(Greeting::parse(greeting).unwrap().method, "caching_sha2_password");
    for place in 0..greeting.len() {
        for wrong in [0, 0x7f, 0xff] {
            let mut damaged = greeting.to_vec();
            damaged[place] = wrong;
            Greeting::parse(&damaged).ok();
        }
    }
    let message = |packet: &[u8]| Greeting::parse(packet).err().unwrap().to_string();
    assert_eq!(message(b"\xff\x6a\x04Host '10.0.0.1' is not allowed to connect"), "Host '10.0.0.1' is not allowed to connect");
    assert!(message(b"SSH-2.0-x").contains("no MySQL server"));
}

#[test]
fn names_stay_in_their_place() {
    assert_eq!(name("a`; DROP TABLE x; --"), "`a``; DROP TABLE x; --`");
    for length in [0, 250, 251, 65_535, 65_536] {
        let whole = with_length(&vec![7; length]);
        let mut rest = Bytes(&whole);
        assert_eq!(super::length(&mut rest).unwrap(), Some(length));
        assert_eq!(rest.0.len(), length);
    }
}
