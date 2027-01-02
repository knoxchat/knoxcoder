// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::super::{Http, Request, send_page};
use super::*;
use crate::testing::{Received, Reply, Server};
use knox_types::CancellationToken;

/// The app of all tests, which run at the same time in one process: each has hosts and realms of its own.
struct App;

static PROXIES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
static QUESTIONS: Mutex<Vec<PasswordQuestion>> = Mutex::new(Vec::new());

#[async_trait]
impl ProxyLogin for App {
    async fn ticket(&self, proxy: &str) -> Option<String> {
        let proxies = PROXIES.lock().unwrap();
        proxies.iter().any(|(part, of)| of == proxy && part.starts_with("ticket.")).then(|| "Negotiate abc".into())
    }

    async fn password(&self, question: PasswordQuestion) -> Option<(String, String)> {
        let password = format!("{}-{}", question.realm, question.attempt);
        let may_ask = question.realm != "cancelled";
        QUESTIONS.lock().unwrap().push(question);
        may_ask.then(|| ("knox".into(), password))
    }
}

/// URLs with `part` go through `proxy` from now on.
pub(in crate::http) fn use_proxy(part: &str, proxy: &Server) {
    PROXIES.lock().unwrap().push((part.into(), proxy.url("")));
    set_proxy_resolver(Arc::new(|url| {
        let proxies = PROXIES.lock().unwrap();
        proxies.iter().find(|(part, _)| url.contains(part.as_str())).map(|(_, proxy)| proxy.clone())
    }));
    set_proxy_login(Arc::new(App));
}

fn login(password: &str) -> String {
    format!("Basic {}", BASE64_STANDARD.encode(format!("knox:{password}")))
}

/// The logins that came, in their order.
fn logins(proxy: &Server) -> Vec<Option<String>> {
    proxy.all().iter().map(|request| request.header("proxy-authorization").map(Into::into)).collect()
}

fn attempts(realm: &str) -> Vec<u32> {
    QUESTIONS.lock().unwrap().iter().filter(|question| question.realm == realm).map(|question| question.attempt).collect()
}

/// Takes one login and says which kinds it wants.
async fn proxy_with(login: &str, offers: &[&str]) -> Server {
    let (login, offers) = (login.to_owned(), offers.iter().map(|offer| (*offer).to_owned()).collect::<Vec<_>>());
    Server::start(move |request: &Received| {
        if request.header("proxy-authorization") == Some(&*login) {
            return Reply::json("{}");
        }
        offers.iter().fold(Reply::status(407, "log in"), |reply, offer| reply.with_header("Proxy-Authenticate", offer))
    })
    .await
}

async fn status(http: &Http, url: &str) -> Result<u16, String> {
    let sent = http.send(Request::post(url, "{}".into()), &CancellationToken::new()).await;
    sent.map(|response| response.status().as_u16()).map_err(|error| error.to_string())
}

#[tokio::test]
async fn a_proxy_gets_the_login_that_it_asks_for() {
    let proxy = proxy_with(&login("office-2"), &["Basic realm=\"office\""]).await;
    use_proxy("office.invalid", &proxy);
    let http = Http::new(None);
    assert_eq!(status(&http, "http://office.invalid/v1").await, Ok(200));
    // First without one, then with one that is wrong.
    assert_eq!(logins(&proxy), [None, Some(login("office-1")), Some(login("office-2"))]);
    assert_eq!(attempts("office"), [1, 2]);
    assert!(proxy.all().iter().all(|request| request.body == "{}"));

    // It is known from now on, for models and for pages.
    proxy.forget();
    assert_eq!(status(&http, "http://office.invalid/v1").await, Ok(200));
    assert_eq!(status(&Http::new(None), "http://office.invalid/v1").await, Ok(200));
    let url = Url::parse("http://office.invalid/page").unwrap();
    let make = {
        let url = url.clone();
        move |client: reqwest::ClientBuilder| Ok(client.build()?.get(url.clone()))
    };
    assert_eq!(send_page(url, Box::new(make)).await.unwrap().status(), 200);
    assert_eq!(logins(&proxy), vec![Some(login("office-2")); 3]);
    assert_eq!(attempts("office"), [1, 2]);
}

#[tokio::test]
async fn a_tunnel_gets_it_as_well() {
    let proxy = proxy_with(&login("tunnel-1"), &["NTLM", "Negotiate", "Basic charset=\"UTF-8\", realm=\"tunnel\""]).await;
    use_proxy("tunnel.invalid", &proxy);
    // The proxy of this test has no server behind it, so the request fails later.
    let error = status(&Http::new(None), "https://tunnel.invalid/v1").await.unwrap_err();
    assert!(!error.contains("authorization"), "{error}");
    let connects: Vec<_> = proxy.all().iter().map(|request| (request.method.clone(), request.path.clone())).collect();
    assert!(connects.iter().all(|(method, path)| method == "CONNECT" && path == "tunnel.invalid:443"), "{connects:?}");
    assert_eq!(logins(&proxy).last().unwrap(), &Some(login("tunnel-1")));
}

#[tokio::test]
async fn a_ticket_needs_no_password() {
    let proxy = proxy_with("Negotiate abc", &["Negotiate", "Basic realm=\"ticket\""]).await;
    use_proxy("ticket.invalid", &proxy);
    assert_eq!(status(&Http::new(None), "http://ticket.invalid/v1").await, Ok(200));
    assert_eq!(attempts("ticket"), [0; 0]);
}

#[tokio::test]
async fn without_a_login_the_request_fails() {
    let proxy = proxy_with("none", &["Basic realm=\"cancelled\""]).await;
    use_proxy("cancelled.invalid", &proxy);
    assert_eq!(status(&Http::new(None), "http://cancelled.invalid/v1").await, Ok(407));
    assert!(status(&Http::new(None), "https://cancelled.invalid/v1").await.unwrap_err().contains("proxy authorization required"));
    assert_eq!(attempts("cancelled"), [1, 1]);

    let other = proxy_with("none", &["NTLM"]).await;
    use_proxy("ntlm.invalid", &other);
    assert_eq!(status(&Http::new(None), "http://ntlm.invalid/v1").await, Ok(407));
    assert_eq!(attempts(""), [0; 0]);
}
