// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Events about the use of Knox (`core/data`, `pkg/config-yaml/schemas/data`): always as JSON lines on this computer, and
//! also sent to where `data:` of the config says.

use crate::config::file::{DataDestination, DataLevel};
use crate::fetch::{Fetch, Request};
use crate::schema::{Field, Format, Schema, array, number, optional, required, string};
use anyhow::{Context, Result, anyhow, bail};
use futures::future::join_all;
use knox_types::IdeInfo;
use knox_types::protocol::core::{DevdataLog, TokensPerDay, TokensPerModel};
use knox_util::i18n::{t, t_with};
use knox_util::{clock, js, log::Logger, paths, private, uri};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;
use url::Url;

const LOG: Logger = Logger("DevData");

/// The kinds of events there are.
pub const EVENTS: [&str; 4] = ["quickEdit", "chatFeedback", "tokensGenerated", "chatInteraction"];

/// Fields with text of the user, which `level: noCode` leaves out.
const CODE: [&str; 4] = ["prompt", "completion", "path", "diffs"];

fn fields_of(event: &str) -> Option<Vec<Field>> {
    let text = |name| required(name, string());
    let base = || {
        let time = Schema::String { min: None, max: None, format: Some(Format::DateTime) };
        vec![required("timestamp", time), text("userId"), text("userAgent"), text("selectedProfileId"), text("eventName")]
    };
    let (mut fields, own) = match event {
        "quickEdit" => {
            let diff = Schema::Object(vec![required("type", Schema::OneOf(&["new", "old", "same"])), text("line")]);
            let own = vec![text("prompt"), optional("path", string()), text("label"), optional("diffs", array(diff)), optional("model", string())];
            (Vec::new(), own)
        }
        "chatFeedback" => {
            let id = Schema::String { min: None, max: None, format: Some(Format::Uuid) };
            (base(), vec![text("prompt"), text("completion"), text("modelTitle"), optional("feedback", Schema::Boolean), required("sessionId", id)])
        }
        "tokensGenerated" => (base(), vec![text("model"), text("provider"), required("promptTokens", number()), required("generatedTokens", number())]),
        "chatInteraction" => (base(), vec![text("prompt"), text("completion"), text("modelTitle"), text("modelProvider"), text("sessionId")]),
        _ => return None,
    };
    fields.extend(own);
    Some(fields)
}

/// The event as this level reports it.
fn at_level(event: &DevdataLog, level: DataLevel, info: Option<&IdeInfo>, profile_id: &str) -> Result<Value> {
    let mut fields = fields_of(&event.name).ok_or_else(|| anyhow!("There is no event \"{}\"", event.name))?;
    if level == DataLevel::NoCode {
        fields.retain(|field| !CODE.contains(&field.name));
    }
    let mut data = event.data.clone();
    if fields.iter().any(|field| field.name == "eventName") {
        data.insert("eventName".into(), event.name.clone().into());
        if data.get("timestamp").is_none_or(|time| matches!(time, Value::Null) || *time == json!("")) {
            data.insert("timestamp".into(), clock::now_iso().into());
        }
        let agent =
            info.map_or_else(|| "Unknown/Unknown (Knox/Unknown)".into(), |info| format!("{}/{} (Knox/{})", info.name, info.version, info.extension_version));
        data.insert("userAgent".into(), agent.into());
        data.insert("selectedProfileId".into(), profile_id.into());
        data.insert("userId".into(), "".into());
    }
    Schema::Object(fields).parse(&data.into()).map_err(|issues| anyhow!("Failed to parse event data for event {}\n:{issues}", event.name))
}

fn append(file: &Path, open: impl FnOnce(&Path) -> io::Result<File>, data: &impl Serialize) -> Result<()> {
    // One write, so that lines of two windows do not mix.
    let line = format!("{}\n", js::stringify(data)?);
    Ok(open(file).with_context(|| format!("Could not write {}", file.display()))?.write_all(line.as_bytes())?)
}

/// Saves the event on this computer and sends it to every destination. What fails is logged: no task waits for it.
pub async fn log(event: &DevdataLog, info: Option<&IdeInfo>, profile_id: &str, destinations: &[DataDestination], fetch: &dyn Fetch) {
    if !EVENTS.contains(&event.name.as_str()) {
        LOG.error(format_args!("{} there is no event \"{}\"", t("errorLoggingLocalDevData"), event.name));
        return;
    }
    let saved = match at_level(event, DataLevel::All, info, profile_id) {
        Ok(data) => append(&paths::dev_data_file(&event.name), private::open_to_append, &data),
        Err(error) => {
            LOG.debug(format_args!("not saved: {error:#}"));
            Ok(())
        }
    };
    if let Err(error) = saved {
        LOG.error(format_args!("{} {error:#}", t("errorLoggingLocalDevData")));
    }

    join_all(destinations.iter().map(async |destination| {
        if destination.events.as_ref().is_some_and(|events| !events.contains(&event.name)) {
            return;
        }
        if let Err(error) = send(event, destination, info, profile_id, fetch).await {
            LOG.error(t_with("errorLoggingData", &[("destination", &destination.destination), ("error", &format!("{error:#}"))]));
        }
    }))
    .await;
}

async fn send(event: &DevdataLog, to: &DataDestination, info: Option<&IdeInfo>, profile_id: &str, fetch: &dyn Fetch) -> Result<()> {
    let data = at_level(event, to.level, info, profile_id)?;
    let url = Url::parse(&to.destination).ok();
    match url.as_ref().map_or("", Url::scheme) {
        "http" | "https" => {
            let mut headers = vec![("Content-Type".into(), "application/json".into())];
            headers.extend(to.api_key.as_ref().filter(|key| !key.is_empty()).map(|key| ("Authorization".into(), format!("Bearer {key}"))));
            let body = js::stringify(&json!({ "name": event.name, "data": data, "level": to.level, "profileId": profile_id }))?;
            let request = Request { url: to.destination.clone(), headers, body: Some(body), options: to.request_options.clone(), ..Request::default() };
            let response = fetch.fetch(request).await?;
            if !response.is_ok() {
                bail!("Post request failed. {}", response.status);
            }
            Ok(())
        }
        "file" => {
            let folder = uri::to_path(&to.destination);
            fs::create_dir_all(&folder)?;
            // The event as it came. 2.x wrote all of it for `noCode`, too.
            let mut data: Map<String, Value> = event.data.clone();
            if to.level == DataLevel::NoCode {
                data.retain(|name, _| !CODE.contains(&name.as_str()));
            }
            append(&folder.join(format!("{}.jsonl", event.name)), |file| OpenOptions::new().create(true).append(true).open(file), &data)
        }
        scheme => bail!(t_with("unsupportedUriScheme", &[("scheme", &scheme)])),
    }
}

/// The tokens that versions before 2.3 counted on this computer; since then the provider does.
pub mod tokens {
    use super::*;

    /// The tokens of the prompts and of the answers for each value of a column.
    fn sums(of: &str) -> Result<Vec<(String, u64, u64)>> {
        let file = paths::dev_data_sqlite();
        if !file.exists() {
            return Ok(Vec::new());
        }
        let database = Connection::open_with_flags(&file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        database.busy_timeout(Duration::from_secs(3))?;
        let mut names = database.prepare("SELECT name FROM pragma_table_info('tokens_generated')")?;
        let names: Vec<String> = names.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
        if names.is_empty() {
            return Ok(Vec::new());
        }
        // The first versions did not count the tokens of prompts.
        let prompt = if names.iter().any(|name| name == "tokens_prompt") { "tokens_prompt" } else { "0" };
        let mut rows = database.prepare(&format!("SELECT {of}, sum({prompt}), sum(tokens_generated) FROM tokens_generated GROUP BY {of}"))?;
        let rows = rows.query_map([], |row| {
            let sum = |at| Ok::<_, rusqlite::Error>(row.get::<_, i64>(at)?.try_into().unwrap_or(0));
            Ok((row.get::<_, Option<String>>(0)?.unwrap_or_default(), sum(1)?, sum(2)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn per_day() -> Result<Vec<TokensPerDay>> {
        let days = sums("date(timestamp)")?.into_iter();
        Ok(days.map(|(day, prompt_tokens, generated_tokens)| TokensPerDay { day, prompt_tokens, generated_tokens }).collect())
    }

    pub fn per_model() -> Result<Vec<TokensPerModel>> {
        let models = sums("model")?.into_iter();
        Ok(models.map(|(model, prompt_tokens, generated_tokens)| TokensPerModel { model, prompt_tokens, generated_tokens }).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::Response;
    use knox_util::testing::GlobalDir;
    use serde::Deserialize;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Server(Mutex<Vec<Request>>, u16);

    #[async_trait::async_trait]
    impl Fetch for Server {
        async fn fetch(&self, request: Request) -> Result<Response> {
            self.0.lock().unwrap().push(request);
            Ok(Response { status: self.1, body: String::new() })
        }
    }

    #[derive(Deserialize)]
    struct Case {
        event: Value,
        level: DataLevel,
        /// What 2.x wrote here, sent to a server and wrote to a folder.
        local: Option<String>,
        sent: Option<String>,
        file: Option<String>,
    }

    fn destination(to: String, level: DataLevel) -> DataDestination {
        DataDestination { name: "d".into(), destination: to, level, events: None, request_options: None, api_key: Some("k".into()) }
    }

    fn event_of(value: &Value) -> DevdataLog {
        DevdataLog { name: value["name"].as_str().unwrap().into(), data: value["data"].as_object().unwrap().clone() }
    }

    #[tokio::test]
    async fn events_are_reported_as_by_2_x() {
        let global = GlobalDir::new();
        let folder = global.path().join("mirror/of events");
        let info = IdeInfo { name: "KnoxCoder".into(), version: "1.2.3".into(), extension_version: "2.3.6".into(), ..IdeInfo::default() };
        let read = |file: &Path| {
            let text = fs::read_to_string(file).ok();
            fs::remove_file(file).ok();
            text
        };
        let mut count = 0;
        for line in include_str!("../tests/fixtures/dev-data.jsonl").lines() {
            let case: Case = serde_json::from_str(line).unwrap();
            let event = event_of(&case.event);
            let server = Server(Mutex::default(), 200);
            let destinations = [destination("https://example.com/events".into(), case.level), destination(uri::from_path(&folder), case.level)];
            log(&event, Some(&info), "local", &destinations, &server).await;

            assert_eq!(read(&paths::dev_data_file(&event.name)), case.local, "{line}");
            let sent = server.0.into_inner().unwrap();
            assert_eq!(sent.iter().map(|request| request.body.as_deref().unwrap()).collect::<Vec<_>>(), Vec::from_iter(case.sent.as_deref()), "{line}");
            for request in &sent {
                assert_eq!(request.headers, [("Content-Type".into(), "application/json".into()), ("Authorization".into(), "Bearer k".into())]);
            }
            let file = read(&folder.join(format!("{}.jsonl", event.name)));
            if case.level == DataLevel::All {
                assert_eq!(file, case.file, "{line}");
            } else {
                assert_eq!(file.is_some(), case.file.is_some(), "{line}");
                assert!(file.is_none_or(|file| CODE.iter().all(|field| !file.contains(&format!("\"{field}\"")))), "{line}");
            }
            count += 1;
        }
        assert_eq!(count, 26);
    }

    #[tokio::test]
    async fn only_the_wanted_events_are_sent() {
        let _global = GlobalDir::new();
        let event = event_of(
            &json!({ "name": "chatInteraction", "data": { "prompt": "p", "completion": "c", "modelTitle": "m", "modelProvider": "x", "sessionId": "s" } }),
        );
        let server = Server(Mutex::default(), 500);
        let some = |events: &[&str]| DataDestination {
            events: Some(events.iter().map(ToString::to_string).collect()),
            ..destination("http://localhost/".into(), DataLevel::All)
        };
        // A failure does not stop the others.
        let destinations =
            [destination("ftp://x/".into(), DataLevel::All), destination("x".into(), DataLevel::All), some(&["quickEdit"]), some(&["chatInteraction"])];
        log(&event, None, "", &destinations, &server).await;
        assert_eq!(server.0.lock().unwrap().len(), 1);

        let saved: Value = serde_json::from_str(&fs::read_to_string(paths::dev_data_file("chatInteraction")).unwrap()).unwrap();
        assert_eq!(saved["userAgent"], "Unknown/Unknown (Knox/Unknown)");
        assert!(saved["timestamp"].as_str().unwrap().ends_with('Z'), "{saved}");
    }

    #[test]
    fn tokens_of_older_versions_are_read() {
        let _global = GlobalDir::new();
        assert_eq!(tokens::per_day().unwrap(), []);
        fs::write(paths::dev_data_sqlite(), include_bytes!("../tests/fixtures/devdata.sqlite")).unwrap();
        let day = |day: &str, prompt_tokens, generated_tokens| TokensPerDay { day: day.into(), prompt_tokens, generated_tokens };
        assert_eq!(tokens::per_day().unwrap(), [day("2026-01-01", 10, 1), day("2026-01-02", 50, 5)]);
        let model = |model: &str, prompt_tokens, generated_tokens| TokensPerModel { model: model.into(), prompt_tokens, generated_tokens };
        assert_eq!(tokens::per_model().unwrap(), [model("m1", 40, 4), model("m2", 20, 2)]);

        fs::remove_file(paths::dev_data_sqlite()).unwrap();
        let old = Connection::open(paths::dev_data_sqlite()).unwrap();
        assert_eq!(tokens::per_model().unwrap(), []);
        old.execute_batch("CREATE TABLE tokens_generated (model TEXT, provider TEXT, tokens_generated INTEGER, timestamp DATETIME); INSERT INTO tokens_generated VALUES ('m', 'p', 7, '2024-01-01');").unwrap();
        assert_eq!(tokens::per_model().unwrap(), [model("m", 0, 7)]);
    }
}
