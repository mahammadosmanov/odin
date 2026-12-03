//! `odin sandbox --allow-domain` against the real OS sandbox. No internet:
//! the allowlisted name is `localhost`, which the proxy refuses as private,
//! so an answer from the proxy proves the whole path to it.

use std::process::Command;
use std::time::{Duration, Instant};

#[test]
fn a_sandboxed_command_reaches_the_egress_proxy_and_nothing_else() {
    if !odin_tools::sandbox_available() {
        return; // Needs sandbox-exec (macOS) or bwrap (Linux).
    }
    // A service on the host's loopback that the sandbox must not reach.
    let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let other = other.local_addr().unwrap().port();
    let dir = tempfile::tempdir().unwrap();
    let script = format!(
        "exec 3<>/dev/tcp/127.0.0.1/${{HTTPS_PROXY##*:}} \
         && printf 'CONNECT localhost:443 HTTP/1.1\\r\\n\\r\\n' >&3 && cat <&3; \
         (exec 4<>/dev/tcp/127.0.0.1/{other}) 2>/dev/null && echo REACHED; exit 7"
    );
    let start = Instant::now();
    let output = Command::new(env!("CARGO_BIN_EXE_odin"))
        .args(["sandbox", "--allow-domain", "localhost", "-C"])
        .arg(dir.path())
        .args(["bash", "-c", &script])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(
        text.starts_with("HTTP/1.1 403") && text.contains("Odin proxy: address is not public"),
        "no answer from the proxy: {text} {errors}"
    );
    assert!(!text.contains("REACHED"), "another local port was open");
    assert_eq!(output.status.code(), Some(7), "the command's exit code");
    assert!(start.elapsed() < Duration::from_secs(30), "something hung");
}

#[test]
fn the_relay_forwards_and_returns_the_exit_code() {
    // Without a sandbox: the relay's port to a Unix socket that answers.
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("s");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        std::io::Write::write_all(&mut stream, b"through\n").unwrap();
    });
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let output = Command::new(env!("CARGO_BIN_EXE_odin"))
        .arg("__relay")
        .arg(&socket)
        .arg(port.to_string())
        .args(["--", "bash", "-c"])
        .arg(format!(
            "exec 3<>/dev/tcp/127.0.0.1/{port} && cat <&3; kill -TERM $$"
        ))
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "through\n");
    assert_eq!(
        output.status.code(),
        Some(128 + 15),
        "a signal, as a shell reports it"
    );
}

/// A host service's Unix socket outside `/tmp` and `/run` (both empty in the
/// Linux sandbox) must not be reachable from a sandboxed command.
#[test]
fn a_sandboxed_command_cannot_reach_a_host_unix_socket() {
    if !odin_tools::sandbox_available() {
        return;
    }
    let home = std::env::var("HOME").unwrap();
    let dir = tempfile::Builder::new()
        .prefix("o")
        .tempdir_in(&home)
        .unwrap();
    let work = tempfile::tempdir_in(&home).unwrap();
    let socket = dir.path().join("s");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let script = format!(
        "import socket; s = socket.socket(socket.AF_UNIX); s.connect({:?}); print('REACHED')",
        socket.display().to_string()
    );
    let output = Command::new(env!("CARGO_BIN_EXE_odin"))
        .args(["sandbox", "-C"])
        .arg(work.path())
        .args(["python3", "-c", &script])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(
        !text.contains("REACHED") && listener.accept().is_err(),
        "the host socket was reached: {text} {errors}"
    );
    assert!(
        errors.contains("Error"),
        "python ran and reported why it could not connect: {errors}"
    );
}

/// Linux: the filter still allows the stream pairs processes use among
/// themselves, and refuses datagram pairs, which could send to a named
/// socket.
#[test]
fn the_linux_filter_keeps_stream_pairs_and_refuses_datagram_pairs() {
    if !cfg!(target_os = "linux") || !odin_tools::sandbox_available() {
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let script = "import socket
a, b = socket.socketpair(); a.send(b'x'); print(b.recv(1).decode())
try:
    socket.socketpair(type=socket.SOCK_DGRAM); print('DGRAM')
except PermissionError:
    print('refused')
try:
    socket.socket(socket.AF_UNIX); print('SOCKET')
except PermissionError:
    print('refused')";
    let output = Command::new(env!("CARGO_BIN_EXE_odin"))
        .args(["sandbox", "-C"])
        .arg(work.path())
        .args(["python3", "-c", script])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "x\nrefused\nrefused\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
