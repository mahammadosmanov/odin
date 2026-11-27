//! `odin serve --socket` and `--websocket`: one session that any number of
//! clients can attach to and detach from. Every client gets every event
//! from the moment it attaches, after the session so far (every event but
//! deltas, since the last thread start); ops from any client go to the one
//! session. A client is trusted like the user: it can approve actions.
//!
//! The Unix socket is mode 0600. The WebSocket listens on 127.0.0.1 only and
//! needs a random token in its URL, because web pages in a browser can open
//! connections to local ports.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::{SinkExt, StreamExt};
use odin_protocol::{Event, Op};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc};

use crate::{Common, Setup, thread_maker};

/// What every connection needs: the op sender, the live events, and the
/// session so far.
#[derive(Clone)]
struct Hub {
    ops: mpsc::UnboundedSender<Op>,
    fanout: broadcast::Sender<String>,
    past: Arc<Mutex<Vec<String>>>,
}

impl Hub {
    /// The session so far and a receiver for what comes next, with no gap.
    fn attach(&self) -> (Vec<String>, broadcast::Receiver<String>) {
        let past = self.past.lock().unwrap_or_else(PoisonError::into_inner);
        (past.clone(), self.fanout.subscribe())
    }

    /// Reads one line from a client: an op, or an error event to send back.
    fn op(&self, line: &str) -> Option<String> {
        match serde_json::from_str::<Op>(line) {
            Ok(op) => {
                let _ = self.ops.send(op);
                None
            }
            Err(error) => Some(
                serde_json::to_string(&Event::Error {
                    message: format!("bad op: {error}"),
                })
                .expect("serializes"),
            ),
        }
    }
}

pub async fn serve(
    common: Common,
    socket: Option<PathBuf>,
    websocket: Option<u16>,
) -> Result<ExitCode, String> {
    let unix = match &socket {
        Some(path) => Some(bind_unix(path)?),
        None => None,
    };
    let web = match websocket {
        Some(port) => {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
                .await
                .map_err(|error| format!("websocket: {error}"))?;
            let token = token()?;
            let port = listener.local_addr().map_err(|e| e.to_string())?.port();
            eprintln!("odin: websocket on ws://127.0.0.1:{port}/?token={token}");
            Some((listener, token))
        }
        None => None,
    };
    if let Some(path) = &socket {
        eprintln!("odin: serving on {}", path.display());
    }
    let Setup {
        sandbox,
        proxy,
        engine,
        thread,
        cwd,
        data,
        secret_vars,
    } = common.setup().await?;
    let model = engine.provider().model().to_owned();
    let new_thread = thread_maker(cwd, model, data, secret_vars, sandbox, proxy);
    let (ops_tx, ops_rx) = mpsc::unbounded_channel();
    let (events_tx, mut events_rx) = mpsc::unbounded_channel::<Event>();
    let hub = Hub {
        ops: ops_tx,
        fanout: broadcast::channel(4096).0,
        past: Arc::default(),
    };
    // Not a Hub clone: an op sender here would keep the session alive.
    let (fanout, record) = (hub.fanout.clone(), Arc::clone(&hub.past));
    let forward = async move {
        while let Some(event) = events_rx.recv().await {
            let line = serde_json::to_string(&event).expect("serializes");
            let mut past = record.lock().unwrap_or_else(PoisonError::into_inner);
            match &event {
                Event::ThreadStarted { .. } => *past = vec![line.clone()],
                Event::ItemDelta { .. } => {}
                _ => past.push(line.clone()),
            }
            let _ = fanout.send(line);
        }
    };
    let accept = async move {
        let mut clients = tokio::task::JoinSet::new();
        let ctrl_c = tokio::signal::ctrl_c();
        tokio::pin!(ctrl_c);
        loop {
            tokio::select! {
                _ = &mut ctrl_c => break,
                Some(Ok((stream, _))) = async { match &unix { Some((l, _)) => Some(l.accept().await), None => None } } => {
                    // Before the chmod above, the socket had umask
                    // permissions; a connection from then waits in the
                    // backlog. Only this user's processes get in.
                    let me = unix.as_ref().map(|(_, uid)| *uid);
                    if stream.peer_cred().is_ok_and(|peer| Some(peer.uid()) == me) {
                        clients.spawn(unix_client(stream, hub.clone()));
                    }
                }
                Some(Ok((stream, _))) = async { match &web { Some((l, _)) => Some(l.accept().await), None => None } } => {
                    let token = web.as_ref().map(|(_, token)| token.clone()).unwrap_or_default();
                    clients.spawn(web_client(stream, token, hub.clone()));
                }
            }
        }
        clients.abort_all();
        // The last op sender goes: the session ends.
        drop(hub);
    };
    let server = odin_core::serve(&engine, thread, new_thread, ops_rx, events_tx);
    tokio::join!(server, forward, accept);
    if let Some(path) = &socket {
        let _ = std::fs::remove_file(path);
    }
    Ok(ExitCode::SUCCESS)
}

/// The listener and this user's id (the socket file's owner).
fn bind_unix(path: &std::path::Path) -> Result<(tokio::net::UnixListener, u32), String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    if path.exists() {
        return Err(format!("{} exists; remove it first", path.display()));
    }
    let listener = tokio::net::UnixListener::bind(path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    // Only this user may connect: a client can run tools as this user.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let uid = std::fs::metadata(path)
        .map_err(|error| format!("{}: {error}", path.display()))?
        .uid();
    Ok((listener, uid))
}

/// 128 random bits as hex, from the OS.
fn token() -> Result<String, String> {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|error| format!("random token: {error}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

async fn unix_client(stream: tokio::net::UnixStream, hub: Hub) {
    let (read, mut write) = stream.into_split();
    let (past, mut events) = hub.attach();
    for line in past {
        if write
            .write_all(format!("{line}\n").as_bytes())
            .await
            .is_err()
        {
            return;
        }
    }
    // `split` is cancel safe (tokio docs), as `select!` needs; bad UTF-8
    // becomes a bad-op error instead of ending the client.
    let mut lines = tokio::io::BufReader::new(read).split(b'\n');
    loop {
        let out = tokio::select! {
            line = lines.next_segment() => match line.map(|line| line.map(crate::lossy_line)) {
                Ok(Some(line)) if line.trim().is_empty() => continue,
                Ok(Some(line)) => match hub.op(&line) { Some(error) => error, None => continue },
                _ => return,
            },
            event = events.recv() => match event {
                Ok(line) => line,
                // A slow client skips what it missed.
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return,
            },
        };
        if write
            .write_all(format!("{out}\n").as_bytes())
            .await
            .is_err()
        {
            return;
        }
    }
}

// The callback's error type is fixed by tungstenite's `Callback` trait.
#[allow(clippy::result_large_err)]
/// Compares tokens without stopping at the first different byte, so the
/// time taken tells a caller nothing about how much of a guess was right.
fn same_token(given: &str, token: &str) -> bool {
    given.len() == token.len()
        && given
            .bytes()
            .zip(token.bytes())
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            == 0
}

async fn web_client(stream: tokio::net::TcpStream, token: String, hub: Hub) {
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
    // The callback's error type is tungstenite's, and large.
    #[allow(clippy::result_large_err)]
    let check = |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
        let given = request
            .uri()
            .query()
            .into_iter()
            .flat_map(|query| query.split('&'))
            .find_map(|pair| pair.strip_prefix("token="));
        if given.is_some_and(|given| same_token(given, &token)) {
            Ok(response)
        } else {
            let mut refused = ErrorResponse::new(Some("bad or missing token".into()));
            *refused.status_mut() = tokio_tungstenite::tungstenite::http::StatusCode::FORBIDDEN;
            Err(refused)
        }
    };
    // A client that connects and says nothing gets 10 s for the handshake.
    let handshake = tokio_tungstenite::accept_hdr_async(stream, check);
    let Ok(Ok(socket)) = tokio::time::timeout(std::time::Duration::from_secs(10), handshake).await
    else {
        return;
    };
    let (mut write, mut read) = socket.split();
    let (past, mut events) = hub.attach();
    for line in past {
        if write.send(Message::text(line)).await.is_err() {
            return;
        }
    }
    loop {
        let out = tokio::select! {
            message = read.next() => match message {
                Some(Ok(Message::Text(text))) => match hub.op(text.as_str()) { Some(error) => error, None => continue },
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                Some(Ok(_)) => continue,
            },
            event = events.recv() => match event {
                Ok(line) => line,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return,
            },
        };
        if write.send(Message::text(out)).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::same_token;

    #[test]
    fn tokens_compare_exactly() {
        assert!(same_token("abc123", "abc123"));
        assert!(!same_token("abc124", "abc123"));
        assert!(!same_token("abc12", "abc123"));
        assert!(!same_token("", "abc123"));
    }
}
