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
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);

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
        let result = match builder.send().await {
            Ok(response) if response.status().is_success() => Ok(response),
            Ok(response) => Err(http_error(response).await),
            Err(error) => Err(Error::Network(error)),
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

async fn http_error(response: reqwest::Response) -> Error {
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs);
    let body = response.text().await.unwrap_or_default();
    Error::Http {
        status,
        body,
        retry_after,
    }
}
