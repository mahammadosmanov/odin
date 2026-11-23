//! OS sandbox for `bash`: Seatbelt on macOS, bubblewrap on Linux.

use super::*;

/// The Seatbelt profile for sandboxed commands. Reads are open; writes go
/// only to the workspace (minus protected directories) and temp dirs;
/// network and most system services (DNS, opening URLs) are closed, so
/// what a command reads cannot leave the machine. Syntax follows Codex's
/// `codex-rs/sandboxing/src/seatbelt.rs` and `seatbelt_base_policy.sbpl`;
/// each rule was checked with `/usr/bin/sandbox-exec` on macOS (2026-11-22).
const SEATBELT_POLICY: &str = r#"(version 1)
(allow default)
(deny network*)
(deny mach-lookup)
(allow mach-lookup
  (global-name "com.apple.system.opendirectoryd.libinfo")
  (global-name "com.apple.system.logger")
  (global-name "com.apple.logd")
  (global-name "com.apple.system.notification_center"))
(deny file-write*)
(allow file-write*
  (require-all
    (subpath (param "WORKSPACE"))
    PROTECTED_RULES)
  (subpath (param "TMP"))
  (subpath "/private/tmp")
  (literal "/dev/null")
  (literal "/dev/zero")
  (regex #"^/dev/ttys[0-9]+"))
"#;

/// Credential stores under the home folder that sandboxed commands may not
/// read, so a command that runs without asking cannot put keys into the
/// model's context (OWASP: "Minimize sensitive data in agent context";
/// Claude Code on the web keeps credentials out of its sandbox; notes
/// `general_agents_and_security.md`). A command that needs one can be
/// retried outside the sandbox, which always asks.
const SECRET_PATHS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".azure",
    ".docker",
    ".config/gcloud",
    ".config/gh",
    ".netrc",
    ".git-credentials",
    ".npmrc",
    ".pypirc",
    "Library/Keychains",
    // Claude Code on Linux: "credentials are stored in
    // `~/.claude/.credentials.json`" (code.claude.com/docs/en/iam).
    ".claude/.credentials.json",
    // Codex: `auth.json` under `CODEX_HOME`, default `~/.codex`
    // (learn.chatgpt.com/docs/auth, from a summary of the page).
    ".codex/auth.json",
];

/// The credential stores that exist on this machine, resolved.
pub fn secret_paths() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    // Odin's own session logs hold earlier conversations and tool output
    // (Odin's choice). Spill files stay readable: the model may grep them.
    let data = var("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|home| home.join(".local/share")))
        .map(|dir| dir.join("odin/sessions"));
    let codex = var("CODEX_HOME").map(|dir| PathBuf::from(dir).join("auth.json"));
    home.iter()
        .flat_map(|home| SECRET_PATHS.iter().map(move |name| home.join(name)))
        .chain(data)
        .chain(codex)
        .filter_map(|path| path.canonicalize().ok())
        .collect()
}

/// Environment variable names that usually hold secrets. They are removed
/// from every tool process, so an approved command cannot send them away.
pub fn is_secret_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    [
        "KEY",
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "AUTH",
    ]
    .iter()
    .any(|word| upper.contains(word))
        && !matches!(upper.as_str(), "SSH_AUTH_SOCK" | "GPG_AGENT_INFO")
}

/// The sandbox launcher: Seatbelt's `sandbox-exec` on macOS, bubblewrap on
/// Linux.
pub const SANDBOX_EXEC: &str = if cfg!(target_os = "macos") {
    "/usr/bin/sandbox-exec"
} else {
    "/usr/bin/bwrap"
};

/// Arguments for [`SANDBOX_EXEC`] (before the program to run). macOS:
/// `SEATBELT_POLICY` with `workspace` as the writable directory.
pub fn sandbox_args(workspace: &Path, proxy_port: Option<u16>) -> Vec<String> {
    if cfg!(target_os = "linux") {
        return bwrap_args(workspace);
    }
    let workspace = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_owned());
    let temp = std::env::temp_dir();
    let temp = temp.canonicalize().unwrap_or(temp);
    let rules: Vec<String> = (0..PROTECTED.len())
        .map(|index| {
            format!(
                "(require-not (literal (param \"PROTECT_{index}\"))) (require-not (subpath (param \"PROTECT_{index}\")))"
            )
        })
        .collect();
    let mut policy = SEATBELT_POLICY.replace("PROTECTED_RULES", &rules.join(" "));
    let secrets = secret_paths();
    if !secrets.is_empty() {
        let paths: Vec<String> = (0..secrets.len())
            .map(|index| format!("(subpath (param \"SECRET_{index}\"))"))
            .collect();
        policy.push_str(&format!("(deny file-read* {})\n", paths.join(" ")));
    }
    if let Some(port) = proxy_port {
        // Checked on macOS (2026-11-22): this admits only that local port.
        policy.push_str(&format!(
            "(allow network-outbound (remote ip \"localhost:{port}\"))\n"
        ));
    }
    let mut args = vec![
        "-p".to_owned(),
        policy,
        format!("-DWORKSPACE={}", workspace.display()),
        format!("-DTMP={}", temp.display()),
    ];
    for (index, name) in PROTECTED.iter().enumerate() {
        args.push(format!(
            "-DPROTECT_{index}={}",
            workspace.join(name).display()
        ));
    }
    for (index, path) in secrets.iter().enumerate() {
        args.push(format!("-DSECRET_{index}={}", path.display()));
    }
    args
}

/// bubblewrap arguments (flags from the bwrap manual, `bwrap.xml`, fetched
/// 2026-11-22): every namespace unshared, so no network; the root read-only;
/// private /dev, /proc, and /tmp; the workspace writable except the
/// protected folders that exist. Mounts apply in argument order, so the
/// later binds win over the read-only root. `--new-session` stops terminal
/// input injection (TIOCSTI). ponytail: not run on Linux yet; no egress
/// proxy (the network namespace cannot reach the host's loopback), and a
/// missing protected folder can still be created.
pub(crate) fn bwrap_args(workspace: &Path) -> Vec<String> {
    let workspace = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_owned())
        .display()
        .to_string();
    let mut args: Vec<String> = [
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/tmp",
        "--bind",
        &workspace,
        &workspace,
    ]
    .map(str::to_owned)
    .to_vec();
    for name in PROTECTED {
        let path = format!("{workspace}/{name}");
        args.extend(["--ro-bind-try".to_owned(), path.clone(), path]);
    }
    // Credential stores: an empty folder or an empty file over each one.
    for path in secret_paths() {
        let shown = path.display().to_string();
        if path.is_dir() {
            args.extend(["--tmpfs".to_owned(), shown]);
        } else {
            args.extend(["--ro-bind".to_owned(), "/dev/null".to_owned(), shown]);
        }
    }
    args.extend(["--chdir".to_owned(), workspace, "--".to_owned()]);
    args
}

/// Whether this machine has the OS sandbox Odin uses.
pub fn sandbox_available() -> bool {
    cfg!(any(target_os = "macos", target_os = "linux")) && Path::new(SANDBOX_EXEC).exists()
}
