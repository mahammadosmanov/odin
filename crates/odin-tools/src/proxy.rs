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

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Request heads larger than this are refused.
const HEAD_LIMIT: usize = 16 * 1024;

/// Starts the proxy on 127.0.0.1 and returns its port. `allow` holds
/// domains; each also allows its subdomains.
pub async fn start(allow: Vec<String>) -> std::io::Result<u16> {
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
            tokio::spawn(async move {
                let _ = handle(stream, &allow).await;
            });
        }
    });
    Ok(port)
}

async fn handle(mut client: TcpStream, allow: &[String]) -> std::io::Result<()> {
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
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    if method != "CONNECT" {
        return refuse(
            &mut client,
            "405 Method Not Allowed",
            "only HTTPS (CONNECT) is supported",
        )
        .await;
    }
    let Some((host, port)) = target.rsplit_once(':') else {
        return refuse(&mut client, "400 Bad Request", "expected host:port").await;
    };
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    let Ok(port) = port.parse::<u16>() else {
        return refuse(&mut client, "400 Bad Request", "bad port").await;
    };
    if !allowed(&host, allow) {
        let reason = format!("{host} is not in Odin's network allowlist");
        return refuse(&mut client, "403 Forbidden", &reason).await;
    }
    let addresses: Vec<SocketAddr> = match tokio::net::lookup_host((host.as_str(), port)).await {
        Ok(found) => found.collect(),
        Err(_) => return refuse(&mut client, "502 Bad Gateway", "DNS lookup failed").await,
    };
    // Every address must be public, so DNS cannot point an allowed name at
    // the local network; the checked address is the one used.
    let Some(address) = addresses
        .first()
        .filter(|_| addresses.iter().all(|a| public(a.ip())))
    else {
        return refuse(&mut client, "403 Forbidden", "address is not public").await;
    };
    let mut server = match TcpStream::connect(address).await {
        Ok(server) => server,
        Err(_) => return refuse(&mut client, "502 Bad Gateway", "connect failed").await,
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

/// Not loopback, private, link-local, or otherwise special.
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
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64))
        }
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => public(IpAddr::V4(v4)),
            None => {
                !(v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    || v6.is_unique_local()
                    || v6.is_unicast_link_local())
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
        ] {
            assert!(!public(private.parse().unwrap()), "{private}");
        }
        assert!(public("93.184.216.34".parse().unwrap()));
    }

    #[tokio::test]
    async fn refuses_hosts_outside_the_allowlist_and_private_addresses() {
        let port = start(vec!["localhost".into()]).await.unwrap();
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
    }
}
