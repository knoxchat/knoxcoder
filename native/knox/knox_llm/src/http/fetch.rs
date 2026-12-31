// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! [`Http`] for the crates that do not know it.

use super::{Http, Request};
use anyhow::Result;
use async_trait::async_trait;
use knox_config::fetch::{self, Fetch};
use knox_config::policy::network::NetworkMode;
use knox_types::CancellationToken;

#[async_trait]
impl Fetch for Http {
    /// Options of the request take the place of those of this `Http`. Dropping the future closes the connection. Whoever sets a policy
    /// has checked the first host; here it is for those that a server redirects to.
    async fn fetch(&self, request: fetch::Request) -> Result<fetch::Response> {
        let fetch::Request { url, headers, body, options, policy } = request;
        let request = Request { headers: headers.into_iter().collect(), ..body.map_or_else(|| Request::get(&url), |body| Request::post(&url, body)) };
        let own = if policy.mode != NetworkMode::Allow {
            Some(Self { redirects: Some(policy), ..Self::new(options.or_else(|| self.options().cloned())) })
        } else {
            options.map(|options| Self::new(Some(options)))
        };
        let response = own.as_ref().unwrap_or(self).send(request, &CancellationToken::new()).await?;
        Ok(fetch::Response { status: response.status().as_u16(), body: response.text().await? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Reply, Server};
    use knox_config::fetch::Guarded;
    use knox_config::policy::network::NetworkPolicy;
    use knox_types::RequestOptions;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn a_request_has_its_own_options_and_any_status_is_an_answer() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/log", server.local_addr().unwrap());
        let served = tokio::spawn(async move {
            let mut seen = Vec::new();
            for answer in [
                "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok",
                "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            ] {
                let (mut stream, _) = server.accept().await.unwrap();
                let mut buffer = vec![0; 4096];
                let read = stream.read(&mut buffer).await.unwrap();
                seen.push(String::from_utf8_lossy(&buffer[..read]).into_owned());
                stream.write_all(answer.as_bytes()).await.unwrap();
            }
            seen
        });
        let options = RequestOptions { headers: Some([("x-own".to_string(), "1".to_string())].into_iter().collect()), ..Default::default() };
        let post = fetch::Request {
            url: url.clone(),
            headers: vec![("x-sent".into(), "2".into())],
            body: Some("{}".into()),
            options: Some(options),
            ..Default::default()
        };
        let answer = Http::default().fetch(post).await.unwrap();
        assert_eq!((answer.is_ok(), answer.body.as_str()), (true, "ok"));
        assert_eq!(Http::default().fetch(fetch::Request::get(url)).await.unwrap().status, 404);
        let seen = served.await.unwrap();
        assert!(seen[0].starts_with("POST /log ") && seen[0].contains("x-own: 1") && seen[0].contains("x-sent: 2"), "{}", seen[0]);
        assert!(seen[1].starts_with("GET /log ") && !seen[1].contains("x-own"), "{}", seen[1]);
    }

    #[tokio::test]
    async fn a_redirect_leads_to_no_host_that_is_not_allowed() {
        let server = Server::start(|request| match request.path.as_str() {
            "/away" => Reply::status(302, "").with_header("location", "http://other.invalid/?token=FAKE"),
            "/near" => Reply::status(302, "").with_header("location", "/end"),
            "/round" => Reply::status(302, "").with_header("location", "/round"),
            _ => Reply::status(200, "here"),
        })
        .await;
        let policy = NetworkPolicy { mode: NetworkMode::Allowlist, allowlist: vec!["127.0.0.1".into()] };
        let http = Http::default();
        let ask = async |path: &str| Guarded { http: &http, policy: policy.clone() }.fetch(fetch::Request::get(server.url(path))).await;
        assert_eq!(ask("/near").await.unwrap().body, "here");
        let error = format!("{:#}", ask("/away").await.unwrap_err());
        assert!(error.contains(&policy.denied_message("other.invalid")) && !error.contains("FAKE"), "{error}");
        assert!(format!("{:#}", ask("/round").await.unwrap_err()).contains("too many redirects"));

        let asked = server.count();
        let denied = Guarded { http: &http, policy: NetworkPolicy { mode: NetworkMode::Deny, ..policy.clone() } };
        denied.fetch(fetch::Request::get(server.url("/"))).await.unwrap_err();
        assert_eq!(server.count(), asked);
    }
}
