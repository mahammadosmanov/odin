//! Egress proxy for sandboxed commands (`docs/PLAN.md` §4.8, M4). The
//! sandbox lets a command reach only this proxy on 127.0.0.1; the proxy
//! opens HTTPS tunnels (`CONNECT host:port`) to allowlisted domains only.
//! Following the MCP security guidance in the research notes
//! (`general_agents_and_security.md`), it refuses private, loopback, and
//! link-local addresses and connects to the exact address it checked.
//!
//! On Linux the sandbox has its own network namespace, so the host's
//! loopback is out of reach. [`bridge`] puts a Unix socket in front of the
//! proxy, and [`relay`] runs inside the sandbox, listening on the same
//! loopback port and forwarding to that socket. The TCP → Unix socket → TCP
//! shape follows Codex (`codex-rs/linux-sandbox/README.md`, "managed proxy
//! mode") and Anthropic's sandbox-runtime (`linux-sandbox-utils.ts`, which
//! uses socat); bubblewrap brings up `lo` in a new network namespace
//! (`bubblewrap.c`, `loopback_setup`). All fetched 2026-12-03.
//!
//! ponytail: CONNECT only (HTTPS and other TLS); plain-HTTP forwarding is
//! not supported. It only constrains programs that honor `HTTPS_PROXY`;
//! others simply get no network.

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};

/// Request heads larger than this are refused.
const HEAD_LIMIT: usize = 16 * 1024;

/// A client has this long to send its whole request head, so one that sends
/// nothing cannot hold a task open.
#[cfg(not(test))]
const HEAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
#[cfg(test)]
const HEAD_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(200);

/// How a Linux sandbox reaches one proxy: the Unix socket in front of it
/// and the program (the `odin` binary) that relays to it from inside.
#[derive(Clone, Debug)]
pub struct Route {
    /// The Unix socket in front of the proxy.
    pub socket: PathBuf,
    /// The relay program mounted into the sandbox.
    pub relay: PathBuf,
}

/// Routes by proxy port. A process-wide table: the port is what every tool
/// context already carries. The socket folders live as long as the process.
/// ponytail: they stay in the temp folder after exit; the OS clears it.
static ROUTES: Mutex<BTreeMap<u16, (Route, tempfile::TempDir)>> = Mutex::new(BTreeMap::new());

/// The route [`bridge`] opened for this proxy port.
pub fn route(port: u16) -> Option<Route> {
    let routes = ROUTES.lock().unwrap_or_else(|error| error.into_inner());
    routes.get(&port).map(|(route, _)| route.clone())
}

/// Opens a private Unix socket that forwards to the proxy on `port`.
/// `relay` is a program that takes `__relay SOCKET PORT -- COMMAND...` and
/// calls [`relay()`].
pub fn bridge(port: u16, relay: PathBuf) -> std::io::Result<Route> {
    let folder = tempfile::Builder::new()
        .prefix("odin-proxy-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let socket = folder.path().join("proxy.sock");
    let listener = UnixListener::bind(&socket)?;
    tokio::spawn(async move {
        while let Ok((mut inside, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut proxy = TcpStream::connect(("127.0.0.1", port)).await?;
                tokio::io::copy_bidirectional(&mut inside, &mut proxy).await
            });
        }
    });
    let route = Route { socket, relay };
    ROUTES
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(port, (route.clone(), folder));
    Ok(route)
}

/// The in-sandbox half: listens on 127.0.0.1:`port`, forwards each
/// connection to `socket`, runs `command`, and returns its exit code. It
/// listens before the command starts, and the command is its child, so
/// nothing outlives it to hold the command's output open.
pub async fn relay(socket: &Path, port: u16, command: &[String]) -> std::io::Result<u8> {
    let Some((program, args)) = command.split_first() else {
        return Err(std::io::Error::other("relay: no command"));
    };
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    let mut child = tokio::process::Command::new(program).args(args).spawn()?;
    let socket = socket.to_owned();
    let forward = async {
        loop {
            let (mut client, _) = listener.accept().await?;
            let socket = socket.clone();
            tokio::spawn(async move {
                let mut proxy = UnixStream::connect(socket).await?;
                tokio::io::copy_bidirectional(&mut client, &mut proxy).await
            });
        }
        #[allow(unreachable_code)]
        Ok::<(), std::io::Error>(())
    };
    let status = tokio::select! {
        status = child.wait() => status?,
        failed = forward => {
            failed?;
            child.wait().await?
        }
    };
    // A command killed by a signal exits as shells report it: 128 + signal.
    let code = status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
    Ok(u8::try_from(code).unwrap_or(1))
}

/// The variables that send a command's HTTP and HTTPS traffic to the proxy.
pub fn env(port: u16) -> impl Iterator<Item = (&'static str, String)> {
    [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ]
    .into_iter()
    .map(move |name| (name, format!("http://127.0.0.1:{port}")))
}

/// Starts the proxy on 127.0.0.1 and returns its port. `allow` holds
/// domains; each also allows its subdomains. With `log`, every request's
/// target and verdict is appended there as a JSON line (the egress audit).
pub async fn start(allow: Vec<String>, log: Option<PathBuf>) -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let allow: Vec<String> = allow
        .into_iter()
        .map(|domain| {
            domain
                .trim()
                .trim_start_matches("*.")
                .trim_end_matches('.')
                .to_ascii_lowercase()
        })
        // An empty entry would match every name that ends with a dot.
        .filter(|domain| !domain.is_empty())
        .collect();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let allow = allow.clone();
            let log = log.clone();
            tokio::spawn(async move {
                let _ = handle(stream, &allow, log.as_deref()).await;
            });
        }
    });
    Ok(port)
}

async fn handle(
    mut client: TcpStream,
    allow: &[String],
    log: Option<&Path>,
) -> std::io::Result<()> {
    let mut head = Vec::new();
    let mut buffer = [0u8; 4096];
    let read_head = async {
        while !head.windows(4).any(|window| window == b"\r\n\r\n") {
            let read = client.read(&mut buffer).await?;
            if read == 0 || head.len() > HEAD_LIMIT {
                return Ok(false);
            }
            head.extend_from_slice(&buffer[..read]);
        }
        Ok::<bool, std::io::Error>(true)
    };
    if !tokio::time::timeout(HEAD_TIMEOUT, read_head)
        .await
        .unwrap_or(Ok(false))?
    {
        return Ok(());
    }
    let line = String::from_utf8_lossy(&head);
    let target: String = line
        .split_whitespace()
        .nth(1)
        .unwrap_or("")
        .chars()
        .take(300)
        .collect();
    let mut server = match connect(&line, allow).await {
        Ok(server) => {
            audit(log, &target, "allowed");
            server
        }
        Err((status, reason)) => {
            audit(log, &target, &format!("refused: {reason}"));
            return refuse(&mut client, status, &reason).await;
        }
    };
    client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;
    // Bytes the client sent after the head belong to the tunnel.
    let end = head
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(head.len(), |i| i + 4);
    server.write_all(&head[end..]).await?;
    tokio::io::copy_bidirectional(&mut client, &mut server).await?;
    Ok(())
}

/// Checks a request head's target and connects to it, or says why not.
async fn connect(line: &str, allow: &[String]) -> Result<TcpStream, (&'static str, String)> {
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    if method != "CONNECT" {
        return Err((
            "405 Method Not Allowed",
            "only HTTPS (CONNECT) is supported".into(),
        ));
    }
    let Some((host, port)) = target.rsplit_once(':') else {
        return Err(("400 Bad Request", "expected host:port".into()));
    };
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    let Ok(port) = port.parse::<u16>() else {
        return Err(("400 Bad Request", "bad port".into()));
    };
    if !allowed(&host, allow) {
        let reason = format!("{host} is not in Odin's network allowlist");
        return Err(("403 Forbidden", reason));
    }
    let addresses: Vec<SocketAddr> = match tokio::net::lookup_host((host.as_str(), port)).await {
        Ok(found) => found.collect(),
        Err(_) => return Err(("502 Bad Gateway", "DNS lookup failed".into())),
    };
    // Every address must be public, so DNS cannot point an allowed name at
    // the local network; the checked address is the one used.
    let Some(address) = addresses
        .first()
        .filter(|_| addresses.iter().all(|a| public(a.ip())))
    else {
        return Err(("403 Forbidden", "address is not public".into()));
    };
    match TcpStream::connect(address).await {
        Ok(server) => Ok(server),
        Err(_) => Err(("502 Bad Gateway", "connect failed".to_string())),
    }
}

/// Appends one egress decision to the audit log (best effort).
fn audit(log: Option<&Path>, target: &str, verdict: &str) {
    let Some(path) = log else { return };
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let line =
        serde_json::json!({"time": time, "target": target, "verdict": verdict}).to_string() + "\n";
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    // The hosts a session reached say what it worked on: private.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let _ = options
        .open(path)
        .and_then(|mut file| std::io::Write::write_all(&mut file, line.as_bytes()));
}

async fn refuse(client: &mut TcpStream, status: &str, reason: &str) -> std::io::Result<()> {
    let body = format!("Odin proxy: {reason}\n");
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    client.write_all(response.as_bytes()).await
}

/// `host` is an allowlisted domain or one of its subdomains.
pub fn allowed(host: &str, allow: &[String]) -> bool {
    // Only host-name characters: `evil.test#.good.test` must not pass the
    // suffix check below and then reach a resolver that stops at `#`.
    let name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | ':');
    !host.is_empty()
        && host.chars().all(name)
        && allow
            .iter()
            .filter(|domain| !domain.is_empty())
            .any(|domain| host == domain || host.ends_with(&format!(".{domain}")))
}

/// Not loopback, private, link-local, or otherwise special: the ranges
/// that Rust's unstable `is_global` excludes (std `Ipv4Addr`/`Ipv6Addr`
/// docs) and those IANA's special-purpose registries mark not globally
/// reachable (iana-ipv4-special-registry, iana-ipv6-special-registry;
/// both fetched 2026-11-23). 192.0.0.0/24 and 2001::/23 are refused whole,
/// with their few anycast service addresses.
pub fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !(v4.octets()[0] == 0
                || v4.octets()[..3] == [192, 0, 0]
                || v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                // 100.64.0.0/10, carrier-grade NAT.
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64)
                // 198.18.0.0/15, benchmarking.
                || (v4.octets()[0] == 198 && (v4.octets()[1] & 0xfe) == 18)
                // 240.0.0.0/4, reserved.
                || v4.octets()[0] >= 240)
        }
        IpAddr::V6(v6) => match embedded_v4(v6) {
            Some(v4) => public(IpAddr::V4(v4)),
            None => {
                let s = v6.segments();
                !(v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    || v6.is_unique_local()
                    || v6.is_unicast_link_local()
                    // 2001::/23 IETF (incl. 2001:2::/48 benchmarking);
                    // 2001:db8::/32, 3fff::/20 documentation.
                    || (s[0] == 0x2001 && s[1] < 0x200)
                    || (s[0] == 0x2001 && s[1] == 0xdb8)
                    || (s[0] == 0x3fff && s[1] < 0x1000)
                    // 64:ff9b:1::/48 translation, 100::/64 discard, 5f00::/16 SRv6.
                    || (s[0] == 0x64 && s[1] == 0xff9b && s[2] == 1)
                    || (s[0] == 0x100 && s[1..4] == [0, 0, 0])
                    || s[0] == 0x5f00)
            }
        },
    }
}

/// The IPv4 address inside an IPv4-mapped (`::ffff:0:0/96`), NAT64
/// (`64:ff9b::/96`), or 6to4 (`2002::/16`) address. Inference: a NAT64 or
/// 6to4 gateway may forward to that address, so it is judged instead.
fn embedded_v4(v6: std::net::Ipv6Addr) -> Option<std::net::Ipv4Addr> {
    let pair = |high: u16, low: u16| {
        let [a, b] = high.to_be_bytes();
        let [c, d] = low.to_be_bytes();
        std::net::Ipv4Addr::new(a, b, c, d)
    };
    if let Some(v4) = v6.to_ipv4_mapped() {
        return Some(v4);
    }
    match v6.segments() {
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] => Some(pair(high, low)),
        [0x2002, high, low, ..] => Some(pair(high, low)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_and_address_rules() {
        let allow = vec!["crates.io".to_owned()];
        assert!(allowed("crates.io", &allow) && allowed("static.crates.io", &allow));
        assert!(!allowed("evilcrates.io", &allow) && !allowed("crates.io.evil.com", &allow));
        assert!(!allowed("", &[String::new()]) && !allowed("any.", &[String::new()]));
        for odd in [
            "evil.test#.crates.io",
            "evil.test/.crates.io",
            "evil.test?.crates.io",
            "evil.test@.crates.io",
            "evil.test\\.crates.io",
            "evil.test .crates.io",
            "evil.test\0.crates.io",
            "évil.crates.io",
        ] {
            assert!(!allowed(odd, &allow), "{odd}");
        }
        for private in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.0.1",
            "169.254.169.254",
            "::1",
            "fd00::1",
            "::ffff:10.0.0.1",
            "198.18.0.1",
            "198.19.255.255",
            "240.0.0.1",
            "2001:2::1",
            "2001:db8::1",
            "3fff:fff::1",
            "0.1.2.3",
            "192.0.0.9",
            "64:ff9b::a00:1",
            "64:ff9b:1::1",
            "2002:7f00:1::",
            "100::1",
            "2001::1",
            "2001:1ff::1",
            "5f00::1",
        ] {
            assert!(!public(private.parse().unwrap()), "{private}");
        }
        assert!(public("93.184.216.34".parse().unwrap()));
        // Just outside the new ranges.
        for edge in [
            "198.17.255.255",
            "198.20.0.1",
            "239.255.255.254",
            "192.0.1.1",
            "1.0.0.1",
            "2001:200::1",
            "3fff:1000::1",
            "64:ff9b::808:808",
            "2002:808:808::",
            "100:0:0:1::1",
        ] {
            let ip: IpAddr = edge.parse().unwrap();
            assert_eq!(public(ip), !ip.is_multicast(), "{edge}");
        }
    }

    #[tokio::test]
    async fn a_silent_client_is_dropped() {
        let port = start(vec!["localhost".into()], None).await.unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let mut reply = Vec::new();
        // The proxy closes the connection; without the timeout this waits.
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            stream.read_to_end(&mut reply),
        )
        .await
        .expect("proxy kept a silent client open")
        .unwrap();
        assert!(reply.is_empty());
    }

    #[tokio::test]
    async fn refuses_hosts_outside_the_allowlist_and_private_addresses() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("egress.jsonl");
        let port = start(vec!["localhost".into()], Some(log.clone()))
            .await
            .unwrap();
        for (target, status) in [("example.com:443", "403"), ("localhost:443", "403")] {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            stream
                .write_all(
                    format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes(),
                )
                .await
                .unwrap();
            let mut reply = String::new();
            stream.read_to_string(&mut reply).await.unwrap();
            assert!(
                reply.starts_with(&format!("HTTP/1.1 {status}")),
                "{target}: {reply}"
            );
        }
        let lines: Vec<serde_json::Value> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&log).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "the audit log is private");
        }
        assert_eq!(lines[0]["target"], "example.com:443");
        assert!(
            lines[0]["verdict"]
                .as_str()
                .unwrap()
                .starts_with("refused: example.com is not")
        );
        assert_eq!(lines[1]["verdict"], "refused: address is not public");
    }
}
