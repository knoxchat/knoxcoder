// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Where a PostgreSQL database is and who logs in: the options, the connection strings and the variables of `pg`. What a string says
//! wins over an option, and an option over a variable. No error holds a value.

use super::percent_decoded;
use super::tls::{Check, Hints, Tls};
use crate::context::params::Params;
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use knox_config::policy::paths::home_dir;
use knox_util::log::Logger;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use url::Url;

const LOG: Logger = Logger("databases");
const OPTIONS: Hints = Hints { ca: "ssl.ca", trust: "ssl.rejectUnauthorized: false", any_name: "ssl.rejectUnauthorized: false", off: "ssl: false" };
/// In a connection string.
const PARAMETERS: Hints = Hints { ca: "sslrootcert", trust: "sslmode=no-verify", any_name: "sslmode=no-verify", off: "sslmode=disable" };

pub(super) type Environment<'a> = &'a (dyn Fn(&str) -> Option<String> + Sync);

pub(super) struct Settings {
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    pub password: Option<String>,
    pub database: Option<String>,
    /// For the server process, such as `-c search_path=x`.
    pub options: Option<String>,
    /// What the server shows for this connection.
    pub application: String,
    pub tls: Option<Tls>,
    /// TLS from the first byte on, without asking the server for it.
    pub direct: bool,
    pub hints: &'static Hints,
}

impl Settings {
    pub fn read(params: &Params, environment: Environment) -> Result<Self> {
        // What a string leaves out, such as the port, is not taken from the options either.
        let string = params.text("connectionString").map(|text| parse(&text).context("`connectionString` is not valid")).transpose()?;
        let hints = if string.as_ref().is_some_and(|string| string.contains_key("ssl")) { &PARAMETERS } else { &OPTIONS };
        let params = &params.replaced_by(string.unwrap_or_default());
        let setting = |key, variable| params.text(key).or_else(|| environment(variable));
        let tls = match (params.get("ssl"), environment("PGSSLMODE").as_deref()) {
            (Some(ssl), _) => Tls::from_setting(Some(ssl))?,
            (None, Some("prefer" | "require" | "verify-ca" | "verify-full")) => Some(Tls::default()),
            (None, Some("no-verify")) => Some(Tls { check: Check::Nothing, ..Tls::default() }),
            _ => None,
        };
        let direct = match setting("sslnegotiation", "PGSSLNEGOTIATION").as_deref() {
            None | Some("postgres") => false,
            Some("direct") => true,
            Some(_) => bail!("`sslnegotiation` must be `postgres` or `direct`"),
        };
        ensure!(!direct || tls.is_some(), "`sslnegotiation=direct` needs `ssl`");
        let mut settings = Self {
            host: setting("host", "PGHOST").unwrap_or_else(|| "localhost".into()),
            port: setting("port", "PGPORT").map_or(Ok(5432), |port| port.parse().context("`port` is not a number"))?,
            user: setting("user", "PGUSER"),
            password: setting("password", "PGPASSWORD"),
            database: setting("database", "PGDATABASE"),
            options: setting("options", "PGOPTIONS"),
            application: setting("application_name", "PGAPPNAME").unwrap_or_else(|| "KnoxCoder".into()),
            tls,
            direct,
            hints,
        };
        if settings.password.is_none() {
            settings.password = settings.password_of_file(environment);
        }
        Ok(settings)
    }

    /// From `~/.pgpass`, whose lines are `host:port:database:user:password`.
    fn password_of_file(&self, environment: Environment) -> Option<String> {
        let file = environment("PGPASSFILE").map(PathBuf::from).unwrap_or_else(|| match environment("APPDATA") {
            Some(data) if cfg!(windows) => Path::new(&data).join("postgresql").join("pgpass.conf"),
            _ => Path::new(&home_dir()).join(".pgpass"),
        });
        if !is_private(&file)? {
            LOG.warn("the password file of PostgreSQL is not used, because other users can read it");
            return None;
        }
        let text = std::fs::read_to_string(&file).map_err(|error| LOG.warn(format!("the password file of PostgreSQL cannot be read: {error}"))).ok()?;
        let user = self.user.clone().or_else(|| environment(if cfg!(windows) { "USERNAME" } else { "USER" })).unwrap_or_default();
        let wanted = [&self.host, &self.port.to_string(), self.database.as_ref().unwrap_or(&user), &user];
        let mut entries = text.lines().filter(|line| !line.trim_start().starts_with('#')).filter_map(fields);
        entries.find(|entry| entry.iter().zip(wanted).all(|(field, wanted)| field == "*" || field == wanted)).map(|[.., password]| password)
    }
}

/// `None` when there is no such file.
fn is_private(file: &Path) -> Option<bool> {
    let about = std::fs::metadata(file).ok()?;
    #[cfg(unix)]
    return Some(about.is_file() && std::os::unix::fs::PermissionsExt::mode(&about.permissions()) & 0o077 == 0);
    #[cfg(not(unix))]
    return Some(about.is_file());
}

/// The five fields of a line. `\:` and `\\` stand for the letter itself.
fn fields(line: &str) -> Option<[String; 5]> {
    let mut fields = vec![String::new()];
    let mut letters = line.chars();
    while let Some(letter) = letters.next() {
        // A password needs no `\` before its colons.
        let is_last = fields.len() == 5;
        let field = fields.last_mut()?;
        match letter {
            '\\' => field.extend(letters.next()),
            ':' if !is_last => fields.push(String::new()),
            _ => field.push(letter),
        }
    }
    fields.try_into().ok()
}

/// A connection string as options with the names of `pg`.
fn parse(text: &str) -> Result<Map<String, Value>> {
    if text.starts_with('/') {
        let mut parts = text.split(' ');
        return Ok(Map::from_iter([("host".into(), parts.next().into()), ("database".into(), parts.next().into())]));
    }
    // A URL may leave out the host, which its rules forbid beside a user.
    let url = Url::parse(text).or_else(|_| Url::parse(&text.replacen("@/", "@localhost/", 1))).map_err(|_| anyhow!("it is no URL"))?;
    let mut options: Map<String, Value> = url.query_pairs().map(|(key, value)| (key.into_owned(), value.into())).collect();
    let mut complete = |key: &str, value: String| {
        if options.get(key).and_then(Value::as_str).is_none_or(str::is_empty) {
            options.insert(key.into(), value.into());
        }
    };
    complete("user", percent_decoded(url.username()));
    complete("password", percent_decoded(url.password().unwrap_or_default()));
    let path = percent_decoded(url.path());
    if url.scheme() == "socket" {
        let database = options.get("db").cloned().unwrap_or_default();
        options.extend([("host".into(), path.into()), ("database".into(), database)]);
        return Ok(options);
    }
    complete("host", percent_decoded(url.host_str().unwrap_or_default().trim_matches(['[', ']'])));
    complete("port", url.port().map(|port| port.to_string()).unwrap_or_default());
    options.insert("database".into(), path.trim_start_matches('/').into());
    if let Some(ssl) = ssl(&Params::from(Some(&Value::Object(options.clone()))))? {
        options.insert("ssl".into(), ssl);
    }
    Ok(options)
}

/// `ssl` for the `ssl…` parameters of a string. Unlike in libpq, `require` checks the server too, unless `uselibpqcompat` is there.
fn ssl(options: &Params) -> Result<Option<Value>> {
    let mut ssl = Map::new();
    for (parameter, option) in [("sslcert", "cert"), ("sslkey", "key"), ("sslrootcert", "ca")] {
        if let Some(file) = options.text(parameter) {
            let pem = std::fs::read_to_string(&file).with_context(|| format!("Cannot read the file of `{parameter}`"))?;
            ssl.insert(option.into(), pem.into());
        }
    }
    let mode = options.text("sslmode");
    let has_authority = ssl.contains_key("ca");
    let as_libpq = options.text("uselibpqcompat").as_deref() == Some("true");
    match (mode.as_deref(), as_libpq) {
        (None, _) if ssl.is_empty() => {
            // `direct` is TLS, whatever else is missing.
            let is_direct = options.get("ssl").is_none() && options.text("sslnegotiation").as_deref() == Some("direct");
            return Ok(is_direct.then_some(json!(true)));
        }
        (Some("disable"), _) => return Ok(Some(json!(false))),
        (Some("no-verify"), false) | (Some("prefer"), true) => drop(ssl.insert("rejectUnauthorized".into(), json!(false))),
        (Some("require"), true) if !has_authority => drop(ssl.insert("rejectUnauthorized".into(), json!(false))),
        (Some("verify-ca"), true) if !has_authority => bail!("`sslmode=verify-ca` needs `sslrootcert`"),
        (Some("require" | "verify-ca"), true) => drop(ssl.insert("verifyIdentity".into(), json!(false))),
        _ => {}
    }
    Ok(Some(Value::Object(ssl)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::databases::testing::Authority;
    use crate::testing::fixture;
    use knox_util::testing::TempDir;

    fn params(value: &Value) -> Params {
        Params::from(Some(value))
    }

    #[test]
    fn settings_are_those_of_pg() {
        let dir = TempDir::new("postgres-settings");
        let authority = Authority::new();
        let own = authority.issue(&[], "me");
        for (name, text) in [("ca.crt", authority.pem()), ("own.crt", own.certificate), ("own.key", own.key)] {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        for case in fixture::<Value>("databases.json")["postgres_settings"].as_array().unwrap() {
            // With `/`, as a URL has it on Windows too.
            let folder = dir.path().to_string_lossy().replace('\\', "/");
            let here = |value: &Value| -> Value { serde_json::from_str(&value.to_string().replace("/tmp/knox-fixture", &folder)).unwrap() };
            let variables = params(&case["env"]);
            // There is no password file.
            let environment = |name: &str| if name == "PGPASSFILE" { Some("/tmp/knox-fixture/none".into()) } else { variables.text(name) };
            let result = &case["result"];
            let settings = match Settings::read(&params(&here(&case["config"])), &environment) {
                Ok(settings) => settings,
                Err(error) => {
                    assert!(result.get("error").is_some(), "{case}: {error:#}");
                    continue;
                }
            };
            let tls = settings.tls.as_ref().map(|tls| {
                let check = match tls.check {
                    Check::Full => "full",
                    Check::Issuer => "issuer",
                    Check::Nothing => "nothing",
                };
                json!({ "check": check, "ca": !tls.ca.is_empty(), "own": tls.identity.is_some() })
            });
            let found = json!({
                "host": settings.host,
                "port": settings.port,
                "user": settings.user,
                "password": settings.password,
                "database": settings.database,
                "options": settings.options,
                "tls": tls,
                "direct": settings.direct,
            });
            let mut expected = result.clone();
            match case["config"]["connectionString"].as_str() {
                // `pg` takes these words for TLS, and it cannot connect to a host in brackets.
                Some("postgres://u:p@h/d?ssl=false") => expected["tls"] = Value::Null,
                Some(text) if text.contains("[::1]") => expected["host"] = json!("::1"),
                _ => {}
            }
            assert_eq!(found, expected, "{case}");
        }
    }

    #[test]
    fn the_name_of_the_application() {
        let name = |config: Value, variable: Option<&str>| {
            Settings::read(&params(&config), &|name| variable.filter(|_| name == "PGAPPNAME").map(str::to_string)).unwrap().application
        };
        assert_eq!(name(json!({ "password": "p" }), None), "KnoxCoder");
        assert_eq!(name(json!({ "password": "p" }), Some("env")), "env");
        assert_eq!(name(json!({ "connectionString": "postgres://u:p@h/d?application_name=string", "application_name": "option" }), Some("env")), "string");
    }

    #[test]
    fn errors_name_a_setting_and_not_its_value() {
        for (config, part) in [
            (json!({ "connectionString": "SECRET" }), "`connectionString` is not valid: it is no URL"),
            (json!({ "connectionString": "postgres://u:SECRET@h:99999/d" }), "it is no URL"),
            (json!({ "connectionString": "postgres://u:SECRET@h/d?sslrootcert=/tmp/knox-fixture/none" }), "`sslrootcert`"),
            (json!({ "connectionString": "postgres://u:SECRET@h/d?port=x" }), "`port` is not a number"),
            (json!({ "password": "SECRET", "sslnegotiation": "x" }), "`sslnegotiation` must be"),
        ] {
            let error = format!("{:#}", Settings::read(&params(&config), &|_| None).err().unwrap());
            assert!(error.contains(part) && !error.contains("SECRET"), "{error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_password_comes_from_the_password_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("pgpass");
        let file = dir.path().join("pgpass");
        std::fs::write(&file, "# db:5432:shop:me:comment\nbroken line\ndb:5432:shop:other:one\n*:5432:sh\\:op:me:t\\:w\\\\o:3\ndb:*:*:me:four\n").unwrap();
        let read = |config: Value, password: Option<&str>| {
            let environment = |name: &str| match name {
                "PGPASSFILE" => Some(file.to_string_lossy().into_owned()),
                "PGPASSWORD" => password.map(str::to_string),
                _ => None,
            };
            Settings::read(&params(&config), &environment).unwrap().password
        };
        let me = |database: &str| json!({ "host": "db", "user": "me", "database": database });
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read(me("shop"), None).as_deref(), Some("four"));
        assert_eq!(read(me("sh:op"), None).as_deref(), Some(r"t:w\o:3"));
        assert_eq!(read(json!({ "host": "x", "user": "me" }), None), None);
        assert_eq!(read(me("shop"), Some("env")).as_deref(), Some("env"));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert_eq!(read(me("shop"), None), None);
    }
}
