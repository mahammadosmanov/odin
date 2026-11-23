//! Egress proxy for sandboxed commands (`docs/PLAN.md` §4.8, M4). The
//! sandbox lets a command reach only this proxy on 127.0.0.1; the proxy
//! opens HTTPS tunnels (`CONNECT host:port`) to allowlisted domains only.
//! Following the MCP security guidance in the research notes
//! (`general_agents_and_security.md`), it refuses private, loopback, and
//! link-local addresses and connects to the exact address it checked.
//!
//! ponytail: CONNECT only (HTTPS and other TLS); plain-HTTP forwarding is
//! not supported. It only constrains programs that honor `HTTPS_PROXY`;
//! others simply get no network.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Request heads larger than this are refused.
const HEAD_LIMIT: usize = 16 * 1024;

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
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = client.read(&mut buffer).await?;
        if read == 0 || head.len() > HEAD_LIMIT {
            return Ok(());
        }
        head.extend_from_slice(&buffer[..read]);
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
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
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
    !host.is_empty()
        && allow
            .iter()
            .filter(|domain| !domain.is_empty())
            .any(|domain| host == domain || host.ends_with(&format!(".{domain}")))
}

/// Not loopback, private, link-local, or otherwise special: the ranges
/// that Rust's unstable `is_global` excludes (std `Ipv4Addr`/`Ipv6Addr`
/// docs, fetched 2026-11-23).
pub fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !(v4.is_loopback()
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
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => public(IpAddr::V4(v4)),
            None => {
                !(v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    || v6.is_unique_local()
                    || v6.is_unicast_link_local()
                    // 2001:2::/48 benchmarking; 2001:db8::/32, 3fff::/20 documentation.
                    || (v6.segments()[0] == 0x2001 && v6.segments()[1] == 2 && v6.segments()[2] == 0)
                    || (v6.segments()[0] == 0x2001 && v6.segments()[1] == 0xdb8)
                    || (v6.segments()[0] == 0x3fff && v6.segments()[1] < 0x1000))
            }
        },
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
        ] {
            assert!(!public(private.parse().unwrap()), "{private}");
        }
        assert!(public("93.184.216.34".parse().unwrap()));
        // Just outside the new ranges.
        for edge in [
            "198.17.255.255",
            "198.20.0.1",
            "239.255.255.254",
            "2001:3::1",
            "3fff:1000::1",
        ] {
            let ip: IpAddr = edge.parse().unwrap();
            assert_eq!(public(ip), !ip.is_multicast(), "{edge}");
        }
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
