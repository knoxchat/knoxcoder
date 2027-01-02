// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::*;
use futures::StreamExt;
use knox_config::policy::network::NetworkMode;
use std::collections::VecDeque;
use std::sync::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const PUBLIC: IpAddr = IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34));

/// Answers in this order, and the URLs that were asked for.
struct Prepared {
    addresses: Vec<IpAddr>,
    answers: Mutex<VecDeque<Answer>>,
    asked: Mutex<Vec<String>>,
    /// The names of the headers and the body of each request.
    sent: Mutex<Vec<(Vec<String>, Option<String>)>>,
}

#[async_trait]
impl Pages for Prepared {
    async fn resolve(&self, _: &str) -> Result<Vec<IpAddr>> {
        Ok(self.addresses.clone())
    }
    async fn ask(&self, url: &Url, addresses: &[IpAddr], headers: &[(&str, &str)], body: Option<&str>) -> Result<Answer> {
        assert_eq!(addresses, self.addresses);
        self.asked.lock().unwrap().push(url.to_string());
        self.sent.lock().unwrap().push((headers.iter().map(|(name, _)| name.to_string()).collect(), body.map(Into::into)));
        let next = self.answers.lock().unwrap().pop_front();
        match next {
            Some(answer) => Ok(answer),
            None => std::future::pending().await,
        }
    }
}

fn answer(status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> Answer {
    let body = stream::once(std::future::ready(Ok(body.into()))).boxed();
    Answer { status: StatusCode::from_u16(status).unwrap(), location: None, content_type: content_type.into(), body }
}

fn redirect(status: u16, location: &str) -> Answer {
    Answer { location: Some(location.into()), ..answer(status, "", "") }
}

fn pages(answers: impl IntoIterator<Item = Answer>) -> Prepared {
    Prepared { addresses: vec![PUBLIC], answers: Mutex::new(answers.into_iter().collect()), asked: Mutex::default(), sent: Mutex::default() }
}

fn guard(allow_private: bool) -> Guard {
    Guard { policy: NetworkPolicy { mode: NetworkMode::Allow, allowlist: Vec::new() }, allow_private }
}

async fn get(url: &str, pages: &Prepared) -> Result<ContextItem, String> {
    fetch(url, &guard(false), pages, Duration::from_millis(200)).await.map_err(|error| error.to_string())
}

#[test]
fn only_public_addresses_are_allowed() {
    for address in [
        "127.0.0.1",
        "10.1.2.3",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "192.0.0.1",
        "198.18.0.1",
        "224.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "fe80::1",
        "fec0::1",
        "fd00::1",
        "ff02::1",
        "64:ff9b::a00:1",
        "2001::1",
        "::ffff:127.0.0.1",
        "::ffff:7f00:1",
        "::10.0.0.1",
        "2002:7f00:1::",
    ] {
        assert!(is_blocked(address.parse().unwrap()), "{address}");
    }
    for address in ["8.8.8.8", "93.184.216.34", "172.32.0.1", "192.1.0.1", "2606:4700::1111", "2001:4860:4860::8888", "::ffff:8.8.8.8"] {
        assert!(!is_blocked(address.parse().unwrap()), "{address}");
    }
}

#[tokio::test]
async fn urls_are_checked_before_any_request() {
    for (url, expected) in [
        ("nonsense", "Invalid URL: nonsense"),
        ("file:///etc/passwd", "Only http and https URLs can be fetched (got file:)"),
        ("https://u:p@example.com", "URLs with embedded credentials are not allowed"),
        ("http://localhost:3000", "Blocked host: localhost"),
        ("http://LOCALHOST./", "Blocked host: localhost"),
        ("http://printer.local", "Blocked host: printer.local"),
        ("http://169.254.169.254/latest", "Blocked address: 169.254.169.254"),
        ("http://127.0.0.1:8080", "Blocked address: 127.0.0.1"),
        // Other ways to write 127.0.0.1.
        ("http://2130706433/", "Blocked address: 127.0.0.1"),
        ("http://[::ffff:127.0.0.1]/", "Blocked address: ::ffff:127.0.0.1"),
        ("http://[::1]/", "Blocked address: ::1"),
    ] {
        let pages = pages([]);
        assert_eq!(get(url, &pages).await.unwrap_err(), expected, "{url}");
        assert!(pages.asked.lock().unwrap().is_empty());
    }
    let private = Prepared { addresses: vec![PUBLIC, "10.0.0.5".parse().unwrap()], ..pages([]) };
    assert_eq!(get("http://evil.example", &private).await.unwrap_err(), "Blocked host (resolves to a private address): evil.example");
    let (url, addresses) = guard(true).check("http://localhost:3000", &pages([])).await.unwrap();
    assert_eq!((url.as_str(), addresses.len()), ("http://localhost:3000/", 0));
}

#[tokio::test]
async fn the_network_policy_counts_for_redirects_too() {
    let guard = Guard { policy: NetworkPolicy { mode: NetworkMode::Allowlist, allowlist: vec!["example.com".into()] }, allow_private: false };
    let pages = pages([redirect(302, "https://other.example/")]);
    let error = fetch("https://example.com/", &guard, &pages, TIME_LIMIT).await.unwrap_err().to_string();
    assert_eq!(error, guard.policy.denied_message("other.example"));
}

#[tokio::test]
async fn pages_become_markdown_and_text_stays() {
    let html = "<title>Hello Doc</title><h1>Hello Doc</h1><p>This is <b>bold</b>.</p>";
    let item = get("https://example.com/doc", &pages([answer(200, "text/html; charset=utf-8", html)])).await.unwrap();
    assert_eq!((item.name.as_str(), item.description.as_str()), ("Hello Doc", "https://example.com/doc"));
    assert_eq!(item.content, "# Hello Doc\n\nThis is **bold**.");
    assert_eq!(item.uri.unwrap(), ContextItemUri { kind: ContextItemUriType::Url, value: "https://example.com/doc".into() });
    let item = get("https://example.com/a.json", &pages([answer(200, "application/json", "{\"a\":1}")])).await.unwrap();
    assert_eq!((item.name.as_str(), item.content.as_str()), ("example.com", "{\"a\":1}"));
}

#[tokio::test]
async fn redirects_are_followed_and_checked() {
    let found = pages([redirect(302, "/next"), answer(200, "text/plain", "done")]);
    let item = get("https://example.com/a", &found).await.unwrap();
    assert_eq!((item.content.as_str(), item.description.as_str()), ("done", "https://example.com/next"));
    assert_eq!(*found.asked.lock().unwrap(), ["https://example.com/a", "https://example.com/next"]);

    let bad = pages([redirect(301, "http://169.254.169.254/")]);
    assert_eq!(get("https://example.com/a", &bad).await.unwrap_err(), "Blocked address: 169.254.169.254");
    assert_eq!(bad.asked.lock().unwrap().len(), 1);

    let endless = pages((0..9).map(|_| redirect(302, "/loop")));
    assert_eq!(get("https://example.com/", &endless).await.unwrap_err(), "Too many redirects (max 5)");
    assert_eq!(endless.asked.lock().unwrap().len(), 6);
    assert_eq!(get("https://example.com/", &pages([answer(304, "", "")])).await.unwrap_err(), "Redirect (304) without a Location header");
}

#[tokio::test]
async fn large_pages_are_cut() {
    const NOTICE: &str = "\n\n[Output truncated: page exceeded the size limit.]";
    let item = get("https://example.com/big", &pages([answer(200, "text/plain", "x".repeat(70_000))])).await.unwrap();
    assert_eq!(item.content, "x".repeat(MAX_CHARS) + NOTICE);
    let chunks = stream::repeat_with(|| Ok(vec![b' '; 100_000])).boxed();
    let endless = Answer { body: chunks, ..answer(200, "text/html", "") };
    assert_eq!(get("https://example.com/endless", &pages([endless])).await.unwrap().content, NOTICE);
}

#[tokio::test]
async fn other_answers_are_errors() {
    for (answer, expected) in [
        (answer(200, "image/png", "x"), "Unsupported content type: image/png"),
        (answer(404, "text/html", "no"), "HTTP 404 Not Found"),
        (answer(599, "text/html", "no"), "HTTP 599"),
    ] {
        assert_eq!(get("https://example.com/x", &pages([answer])).await.unwrap_err(), expected);
    }
    assert_eq!(get("https://example.com/slow", &pages([])).await.unwrap_err(), "Timed out fetching https://example.com/slow");
}

/// The address that a name has here, and requests over the real network.
struct Named(IpAddr, Web);

#[async_trait]
impl Pages for Named {
    async fn resolve(&self, _: &str) -> Result<Vec<IpAddr>> {
        Ok(vec![self.0])
    }
    async fn ask(&self, url: &Url, addresses: &[IpAddr], headers: &[(&str, &str)], body: Option<&str>) -> Result<Answer> {
        self.1.ask(url, addresses, headers, body).await
    }
}

/// A proxy gets the name and not the address that was checked, and looks it up itself. What is private here never gets to it.
#[tokio::test]
async fn a_proxy_only_gets_what_is_public_here() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    let (asked, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let served = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 4096];
            let length = stream.read(&mut request).await.unwrap();
            asked.send(String::from_utf8_lossy(&request[..length]).lines().next().unwrap_or_default().to_string()).unwrap();
            stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
        }
    });
    let web = |address: &str| {
        let proxy = proxy.clone();
        Named(address.parse().unwrap(), web_with(move || ClientBuilder::new().proxy(reqwest::Proxy::all(&proxy).unwrap())))
    };
    let public = web("93.184.216.34");
    for (url, line) in [("http://pages.example/a", "GET http://pages.example/a HTTP/1.1"), ("https://pages.example/a", "CONNECT pages.example:443 HTTP/1.1")] {
        fetch(url, &guard(false), &public, TIME_LIMIT).await.unwrap_err();
        assert_eq!(seen.recv().await.unwrap(), line);
    }
    for url in ["http://127.0.0.1/", "http://10.0.0.5/", "http://[::1]/", "http://localhost/", "http://169.254.169.254/latest"] {
        let error = fetch(url, &guard(false), &public, TIME_LIMIT).await.unwrap_err().to_string();
        assert!(error.starts_with("Blocked "), "{url}: {error}");
    }
    let error = fetch("http://intranet.example/", &guard(false), &web("10.0.0.5"), TIME_LIMIT).await.unwrap_err();
    assert_eq!(error.to_string(), "Blocked host (resolves to a private address): intranet.example");
    assert!(seen.try_recv().is_err(), "the proxy was not asked");
    served.abort();
}

fn web_with(client: impl Fn() -> ClientBuilder + Send + Sync + 'static) -> Web {
    Web {
        client: Some(Arc::new(move |_, make: MakeRequest| {
            let request = make(client());
            Box::pin(async move { Ok(request?.send().await.map_err(reqwest::Error::without_url)?) })
        })),
    }
}

/// The host has no address anywhere else, so an answer shows that the request went to the given one.
#[tokio::test]
async fn a_request_goes_to_the_checked_address() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = vec![0; 4096];
        let length = stream.read(&mut request).await.unwrap();
        stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Type: Text/Plain\r\nContent-Length: 2\r\n\r\nhi").await.unwrap();
        String::from_utf8_lossy(&request[..length]).into_owned()
    });
    let web = web_with(|| ClientBuilder::new().no_proxy());
    let url = Url::parse(&format!("http://knox-fixture.invalid:{port}/page")).unwrap();
    let answer = web.ask(&url, &[Ipv4Addr::LOCALHOST.into()], &PAGE_HEADERS, None).await.unwrap();
    assert_eq!((answer.status.as_u16(), answer.location.as_deref(), answer.content_type.as_str()), (302, Some("/next"), "text/plain"));
    assert_eq!(answer.body.try_concat().await.unwrap(), b"hi");
    let request = server.await.unwrap().to_lowercase();
    assert!(request.starts_with("get /page http/1.1\r\n") && request.contains("user-agent: knoxcoder/1.0 (+fetch_url)"), "{request}");
}

fn request(url: &str) -> Request {
    Request { url: url.into(), headers: vec![("X-API-KEY".into(), "SECRET".into())], body: Some("{}".into()), ..Request::default() }
}

async fn ask(url: &str, reach: Reach, pages: &Prepared) -> Result<Response, String> {
    send(request(url), reach, &guard(false), pages, Duration::from_millis(200)).await.map_err(|error| format!("{error:#}"))
}

#[tokio::test]
async fn a_server_that_the_user_configured_may_be_private() {
    let local = || Prepared { addresses: vec![Ipv4Addr::LOCALHOST.into()], ..pages([answer(500, "", "no")]) };
    let answer_of_localhost = ask("http://localhost:8000/context", Reach::Configured, &local()).await.unwrap();
    assert_eq!(answer_of_localhost, Response { status: 500, body: "no".into() }, "the caller looks at the status");
    assert_eq!(ask("http://localhost:8000/context", Reach::Public, &local()).await.unwrap_err(), "Blocked host: localhost");

    for url in ["http://169.254.169.254/latest", "http://[fe80::1]/", "http://[::ffff:169.254.169.254]/"] {
        assert!(ask(url, Reach::Configured, &pages([])).await.unwrap_err().starts_with("Blocked address: "), "{url}");
    }
    let metadata = Prepared { addresses: vec!["169.254.169.254".parse().unwrap()], ..pages([]) };
    assert!(ask("http://metadata.example/", Reach::Configured, &metadata).await.unwrap_err().starts_with("Blocked host"));

    let denied = Guard { policy: NetworkPolicy { mode: NetworkMode::Deny, allowlist: Vec::new() }, allow_private: false };
    let error = send(request("http://localhost:8000/"), Reach::Configured, &denied, &pages([]), TIME_LIMIT).await.unwrap_err();
    assert_eq!(error.to_string(), denied.policy.denied_message("localhost"));
}

#[tokio::test]
async fn a_key_goes_to_no_other_server() {
    for location in ["https://evil.example/", "http://api.example:81/", "http://localhost/"] {
        let away = pages([redirect(307, location), answer(200, "", "")]);
        assert!(ask("http://api.example/v1", Reach::Configured, &away).await.unwrap_err().starts_with("api.example redirects to another server"));
        assert_eq!(away.asked.lock().unwrap().len(), 1, "{location}");
    }
    // The same server may ask for the safer address; only 307 and 308 repeat the body.
    let moved = pages([redirect(308, "https://api.example/v2"), redirect(303, "/result"), answer(200, "", "done")]);
    assert_eq!(ask("http://api.example/v1", Reach::Public, &moved).await.unwrap().body, "done");
    let headers = vec!["X-API-KEY".to_string()];
    let body = || Some("{}".to_string());
    assert_eq!(*moved.sent.lock().unwrap(), [(headers.clone(), body()), (headers.clone(), body()), (headers, None)]);
}

#[tokio::test]
async fn errors_do_not_repeat_what_was_sent() {
    let slow = ask("https://api.example/?key=SECRET", Reach::Public, &pages([])).await.unwrap_err();
    let large = ask("https://api.example/?key=SECRET", Reach::Public, &pages([answer(200, "", vec![b'x'; MAX_BYTES + 1])])).await.unwrap_err();
    let invalid = ask("api.example?key=SECRET", Reach::Public, &pages([])).await.unwrap_err();
    // Nobody listens there.
    let web = web_with(|| ClientBuilder::new().no_proxy());
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    let refused = send(request(&format!("http://127.0.0.1:{closed}/?key=SECRET")), Reach::Configured, &guard(false), &web, TIME_LIMIT).await;
    let mut bad_header = request("http://127.0.0.1/");
    bad_header.headers[0].1 = "SECRET\n".into();
    let bad_header = send(bad_header, Reach::Configured, &guard(false), &web, TIME_LIMIT).await;
    let errors = [slow, large, invalid, format!("{:#}", refused.unwrap_err()), format!("{:#}", bad_header.unwrap_err())];
    assert!(errors[1].ends_with("is larger than 2 MB"));
    assert!(errors.iter().all(|error| !error.contains("SECRET")), "{errors:#?}");
}
