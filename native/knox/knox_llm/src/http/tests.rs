// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::*;
use crate::testing::{Reply, Server};
use futures::StreamExt;
use serde_json::json;
use std::time::Instant;

fn options(json: Value) -> Option<RequestOptions> {
    Some(serde_json::from_value(json).unwrap())
}

async fn send(server: &Server, options: Option<RequestOptions>, request: Request) -> crate::testing::Received {
    let response = Http::new(options).send(request, &CancellationToken::new()).await.unwrap();
    assert_eq!(response.status(), 200);
    server.last()
}

#[tokio::test]
async fn request_options_change_headers_and_body() {
    let server = Server::start(|_| Reply::json("{}")).await;
    let request = Request::post(server.url("/v1/x"), r#"{"model":"m","n":1.0}"#.into()).header("authorization", "Bearer fake").header("X-Keep", "1");
    let received =
        send(&server, options(json!({"headers": {"Authorization": "Bearer own", "X-A": "b"}, "extraBodyProperties": {"n": 2, "knox": {"a": 1}}})), request)
            .await;
    assert_eq!(received.headers("authorization"), ["Bearer own"], "the user's header replaces ours, whatever its case");
    assert_eq!((received.header("x-a"), received.header("x-keep")), (Some("b"), Some("1")));
    assert_eq!(received.body, r#"{"model":"m","n":2,"knox":{"a":1}}"#);

    let received = send(&server, options(json!({"extraBodyProperties": {"n": 2}})), Request::post(server.url("/"), "no json".into())).await;
    assert_eq!(received.body, "no json");
}

#[tokio::test]
async fn localhost_is_127_0_0_1() {
    let server = Server::start(|_| Reply::json("{}")).await;
    let url = server.url("/v1").replace("127.0.0.1", "localhost");
    let received = send(&server, None, Request::get(url)).await;
    assert!(received.header("host").unwrap().starts_with("127.0.0.1:"));
}

#[tokio::test]
async fn a_proxy_gets_the_request_unless_the_host_is_excluded() {
    let proxy = Server::start(|_| Reply::json("{}")).await;
    let server = Server::start(|_| Reply::json("{}")).await;
    let proxied = json!({"proxy": proxy.url("")});
    let response = Http::new(options(proxied)).send(Request::get("http://model.invalid/v1/models"), &CancellationToken::new()).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(proxy.last().path, "http://model.invalid/v1/models");

    let excluded = json!({"proxy": proxy.url(""), "noProxy": ["other", "localhost"]});
    send(&server, options(excluded), Request::get(server.url("/direct").replace("127.0.0.1", "localhost"))).await;
    assert_eq!((server.count(), proxy.count()), (1, 1));
}

#[tokio::test]
async fn the_app_supplies_a_proxy_for_other_machines() {
    let proxy = Server::start(|_| Reply::json("{}")).await;
    let server = Server::start(|_| Reply::json("{}")).await;
    let address = proxy.url("");
    // For one host and for this machine, because other tests run beside this one.
    set_proxy_resolver(Arc::new(move |url| (url.contains("app-proxy.invalid") || url.contains("/local")).then(|| address.clone())));
    let get = async |http: &Http, url: String| http.send(Request::get(url), &CancellationToken::new()).await.is_ok();
    let http = Http::new(None);
    assert!(get(&http, "http://app-proxy.invalid/v1".into()).await);
    assert!(get(&http, server.url("/local")).await);
    assert_eq!((proxy.count(), server.count()), (1, 1));
    assert!(!get(&Http::new(options(json!({"noProxy": ["app-proxy.invalid"]}))), "http://app-proxy.invalid/v1".into()).await);
    assert_eq!(proxy.count(), 1);
}

#[tokio::test]
async fn a_silent_server_times_out_and_cancelling_is_immediate() {
    let server = Server::start(|request| if request.path == "/hang" { Reply::Hang } else { Reply::sse_open("data: {\"a\":1}\n\n") }).await;
    let http = Http::new(options(json!({"timeout": 0.2})));
    let error = http.send(Request::get(server.url("/hang")), &CancellationToken::new()).await.unwrap_err();
    assert_eq!(error.downcast_ref::<LlmError>().unwrap().kind, LlmErrorKind::Timeout);

    let response = http.send(Request::get(server.url("/open")), &CancellationToken::new()).await.unwrap();
    let mut events = sse::stream(response, sse::Reading::Lines, CancellationToken::new());
    assert_eq!(events.next().await.unwrap().unwrap(), json!({"a": 1}));
    assert_eq!(events.next().await.unwrap().unwrap_err().to_string(), "Request timed out.");

    let started = Instant::now();
    let cancel = CancellationToken::new();
    let http = Http::new(None);
    let (result, ()) = tokio::join!(http.send(Request::get(server.url("/hang")), &cancel), async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        cancel.cancel();
    });
    assert!(is_cancelled(&result.unwrap_err()));

    let cancel = CancellationToken::new();
    let response = http.send(Request::get(server.url("/open")), &cancel).await.unwrap();
    let mut events = sse::stream(response, sse::Reading::Events, cancel.clone());
    assert!(events.next().await.unwrap().is_ok());
    cancel.cancel();
    assert!(is_cancelled(&events.next().await.unwrap().unwrap_err()));
    assert!(events.next().await.is_none());
    assert!(started.elapsed() < Duration::from_secs(5));
    server.wait_for_closed(2).await;
}

#[tokio::test]
async fn dropping_a_stream_closes_the_connection() {
    let server = Server::start(|_| Reply::sse_open("data: {\"a\":1}\n\n")).await;
    let response = Http::new(None).send(Request::get(server.url("/")), &CancellationToken::new()).await.unwrap();
    let mut events = sse::stream(response, sse::Reading::Lines, CancellationToken::new());
    assert!(events.next().await.unwrap().is_ok());
    drop(events);
    server.wait_for_closed(1).await;
}

#[tokio::test]
async fn failures_name_their_reason() {
    let server = Server::start(|_| Reply::status(503, "busy").with_header("retry-after", "7")).await;
    let response = Http::new(None).send(Request::get(server.url("/")), &CancellationToken::new()).await.unwrap();
    let error = sse::stream(response, sse::Reading::Lines, CancellationToken::new()).next().await.unwrap().unwrap_err();
    let error = error.downcast_ref::<LlmError>().unwrap();
    assert_eq!((error.status, error.message.as_str(), error.retry_after.as_deref()), (Some(503), "busy", Some("7")));

    let error = Http::new(None).send(Request::get("http://127.0.0.1:1/x"), &CancellationToken::new()).await.unwrap_err();
    assert_eq!(error.downcast_ref::<LlmError>().unwrap().kind, LlmErrorKind::Connection);
    assert!(error.to_string().starts_with("request to http://127.0.0.1:1/x failed, reason: "), "{error}");
}

#[tokio::test]
async fn an_answer_that_breaks_off_is_a_connection_error() {
    let server = Server::start(|_| Reply::sse_dropped("data: {\"a\":1}\n\n")).await;
    let response = Http::new(None).send(Request::get(server.url("/")), &CancellationToken::new()).await.unwrap();
    let events: Vec<_> = sse::stream(response, sse::Reading::Events, CancellationToken::new()).collect().await;
    assert_eq!(events.len(), 2);
    let error = events[1].as_ref().unwrap_err().downcast_ref::<LlmError>().unwrap().clone();
    assert_eq!((error.kind, error.message.as_str()), (LlmErrorKind::Connection, "Premature close"));
}

mod tls;

/// `User-Agent: KnoxCoder/<version>` takes the version of this crate, which is raised with the app's.
#[test]
fn requests_name_the_version_of_the_app() {
    let product: serde_json::Value = serde_json::from_str(include_str!("../../../../../port/product.json")).unwrap();
    assert_eq!(super::KNOX_USER_AGENT, format!("KnoxCoder/{}", product["knoxcoderVersion"].as_str().unwrap()));
}
