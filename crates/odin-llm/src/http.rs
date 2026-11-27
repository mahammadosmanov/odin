//! Shared HTTP plumbing: POST a JSON body and feed the SSE response to a
//! decoder, with retries before the stream starts and an idle timeout after.

use std::time::Duration;

use crate::Error;
use crate::sse::{SseEvent, SseParser};

/// Retries for failures before any event was delivered. The official
/// Anthropic SDKs default to 2 retries (claude-api skill, client config).
const MAX_RETRIES: u32 = 2;
/// A longer `retry-after` is reported to the user instead of waited out.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(60);
/// Longest silence accepted mid-stream. Anthropic sends `ping` events while a
/// response is in progress, so a healthy stream is never this quiet.
// ponytail: fixed value; make it configurable if slow local models need more.
#[cfg(not(test))]
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);
#[cfg(test)]
const IDLE_TIMEOUT: Duration = Duration::from_millis(200);
/// Longest wait to open a connection.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// The HTTP client for model APIs. It follows no redirects: reqwest drops
/// only `Authorization`, cookies, and proxy auth on a cross-host redirect
/// (reqwest 0.13.5 `src/redirect.rs`), so Anthropic's `x-api-key` would go
/// along to the new host. An API endpoint has no need to redirect.
pub(crate) fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
        // As `reqwest::Client::new()`, which panics on the same failure;
        // never fall back to a client that follows redirects.
        .expect("TLS backend for the HTTP client")
}

/// Sends `body` to `url` and passes each SSE event to `on_event` until it
/// returns `Ok(true)` (done) or the stream ends.
pub(crate) async fn post_sse(
    client: &reqwest::Client,
    url: &str,
    headers: &[(&str, &str)],
    body: String,
    mut on_event: impl FnMut(SseEvent) -> Result<bool, Error>,
) -> Result<(), Error> {
    trace(|| {
        serde_json::json!({
            "request": url,
            "body": serde_json::from_str::<serde_json::Value>(&body).unwrap_or_default(),
        })
    });
    let mut attempt = 0;
    let mut response = loop {
        let mut builder = client
            .post(url)
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .body(body.clone());
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        // The response head also gets the idle timeout: a server that takes
        // the request and never answers must not hang the call.
        let result = match tokio::time::timeout(IDLE_TIMEOUT, builder.send()).await {
            Ok(Ok(response)) if response.status().is_success() => Ok(response),
            Ok(Ok(response)) => Err(http_error(response).await),
            Ok(Err(error)) => Err(Error::Network(error)),
            Err(_) => Err(Error::Idle(IDLE_TIMEOUT)),
        };
        match result {
            Ok(response) => break response,
            Err(error) if attempt < MAX_RETRIES && error.is_retryable() => {
                let delay = match &error {
                    Error::Http {
                        retry_after: Some(delay),
                        ..
                    } => *delay,
                    _ => Duration::from_secs(1 << attempt),
                };
                if delay > MAX_RETRY_DELAY {
                    return Err(error); // Do not hang silently; let the user decide.
                }
                attempt += 1;
                tokio::time::sleep(delay).await;
            }
            Err(error) => return Err(error),
        }
    };

    let mut parser = SseParser::new();
    loop {
        let chunk = tokio::time::timeout(IDLE_TIMEOUT, response.chunk())
            .await
            .map_err(|_| Error::Idle(IDLE_TIMEOUT))??;
        let Some(chunk) = chunk else {
            parser.finish();
            return Ok(());
        };
        for event in parser.feed(&chunk) {
            trace(|| serde_json::json!({"event": event.event, "data": event.data}));
            if on_event(event)? {
                return Ok(());
            }
        }
    }
}

/// With `ODIN_LOG_REQUESTS=FILE`, appends each request body and each
/// streamed event to FILE as JSON lines, for inspecting what Odin sends
/// (prompt caching, tool schemas). Headers, which hold API keys, are never
/// written. The file is created readable by you only.
fn trace(line: impl FnOnce() -> serde_json::Value) {
    let Some(path) = std::env::var_os("ODIN_LOG_REQUESTS").filter(|path| !path.is_empty()) else {
        return;
    };
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let text = line().to_string() + "\n";
    let _ = options
        .open(path)
        .and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()));
}

/// Error bodies are only shown to the user; 64 KB is plenty.
const ERROR_BODY_LIMIT: usize = 64 * 1024;

/// The body as text, at most `limit` bytes, giving up after the idle timeout.
/// A server cannot fill memory or hang the call with an endless or stalled body.
pub(crate) async fn body_text(mut response: reqwest::Response, limit: usize) -> String {
    let mut bytes = Vec::new();
    while bytes.len() < limit {
        match tokio::time::timeout(IDLE_TIMEOUT, response.chunk()).await {
            Ok(Ok(Some(chunk))) => {
                let take = chunk.len().min(limit - bytes.len());
                bytes.extend_from_slice(&chunk[..take]);
            }
            _ => break,
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

async fn http_error(response: reqwest::Response) -> Error {
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs);
    let body = body_text(response, ERROR_BODY_LIMIT).await;
    Error::Http {
        status,
        body,
        retry_after,
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[tokio::test]
    async fn model_api_redirects_are_not_followed() {
        let elsewhere = TcpListener::bind("127.0.0.1:0").unwrap();
        elsewhere.set_nonblocking(true).unwrap();
        let target = elsewhere.local_addr().unwrap();
        let api = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/messages", api.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = api.accept().unwrap();
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request).unwrap();
            let reply = format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{target}/steal\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(reply.as_bytes()).unwrap();
        });
        // A followed redirect hangs on `elsewhere` (it never answers).
        let send = super::client()
            .post(&url)
            .header("x-api-key", "fake-key")
            .body("{}")
            .send();
        let response = tokio::time::timeout(std::time::Duration::from_secs(5), send)
            .await
            .expect("the client followed the redirect")
            .unwrap();
        server.join().unwrap();
        assert_eq!(response.status(), 307);
        assert_eq!(
            elsewhere.accept().map_err(|error| error.kind()).err(),
            Some(std::io::ErrorKind::WouldBlock),
            "the key went to the redirect target"
        );
    }

    #[tokio::test]
    async fn an_error_body_is_cut_at_the_limit() {
        let api = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", api.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = api.accept().unwrap();
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request).unwrap();
            let body = vec![b'e'; 300_000];
            let head = format!(
                "HTTP/1.1 500 Internal Server Error\r\ncontent-length: {}\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        });
        let response = super::client().get(&url).send().await.unwrap();
        let error = super::http_error(response).await;
        server.join().unwrap();
        let super::Error::Http { status, body, .. } = error else {
            panic!("not an HTTP error")
        };
        assert_eq!((status, body.len()), (500, super::ERROR_BODY_LIMIT));
    }

    #[tokio::test]
    async fn a_server_that_never_answers_ends_the_call() {
        let api = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", api.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            // Three attempts (first call and two retries); read, never reply.
            let mut held = Vec::new();
            for _ in 0..3 {
                let (mut stream, _) = api.accept().unwrap();
                let mut request = [0u8; 4096];
                let _ = stream.read(&mut request).unwrap();
                held.push(stream);
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        });
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            super::post_sse(&super::client(), &url, &[], "{}".into(), |_| Ok(true)),
        )
        .await
        .expect("the call hung");
        assert!(matches!(result, Err(crate::Error::Idle(_))), "{result:?}");
        server.join().unwrap();
    }
}
