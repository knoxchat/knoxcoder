// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Signing in from the editor (`host/oauth`).

use std::net::Ipv4Addr;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Where the sign-in to KnoxChat waits for its answer (`knox_llm::oauth::knoxchat`).
const CALLBACK_PORT: u16 = 8733;

/// The answer of a sign-in that came as a `knoxcoder://` link goes to the listener, which checks it as one from the browser.
/// Nobody listens when no sign-in is running. `query` is the one of a parsed URL, so it has no spaces or line breaks.
pub async fn forward_callback(query: String) {
    let _ = forward(CALLBACK_PORT, &query).await;
}

async fn forward(port: u16, query: &str) -> std::io::Result<()> {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    stream.write_all(format!("GET /callback?{query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").as_bytes()).await?;
    stream.read_to_end(&mut Vec::new()).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn the_answer_reaches_the_listener() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let sent = tokio::spawn(async move { forward(port, "code=abc&state=x%2Fz").await });
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = [0; 512];
        let length = stream.read(&mut request).await.unwrap();
        assert!(request[..length].starts_with(b"GET /callback?code=abc&state=x%2Fz HTTP/1.1\r\n"));
        drop(stream);
        sent.await.unwrap().unwrap();
    }
}
