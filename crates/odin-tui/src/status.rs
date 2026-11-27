//! The status line: a user command (Claude Code's `statusLine` format) gets
//! session JSON on stdin and prints rows to show above the footer.

use tokio::io::AsyncWriteExt;

/// At most this many rows are shown.
const ROWS: usize = 5;
/// Most output bytes read from the command.
const LIMIT: u64 = 64 * 1024;
/// Longest the command may run.
#[cfg(not(test))]
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
#[cfg(test)]
const TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

/// Runs `command` in `sh` with `input` on stdin; returns its cleaned rows.
/// Dropping the future kills the command (a newer update replaces it).
pub async fn run(command: String, input: String, columns: usize) -> Vec<String> {
    let child = tokio::process::Command::new("sh")
        .args(["-c", &command])
        .env("COLUMNS", columns.to_string())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn();
    let Ok(mut child) = child else {
        return vec!["status line: cannot start the command".into()];
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes()).await;
    }
    // Output past the first 64 KB is never read, and the command gets
    // `TIMEOUT`; `yes` or a hung script must not fill memory or run forever.
    let Some(stdout) = child.stdout.take() else {
        return Vec::new();
    };
    let work = async {
        let mut bytes = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(
            &mut tokio::io::AsyncReadExt::take(stdout, LIMIT),
            &mut bytes,
        )
        .await
        .ok()?;
        let status = child.wait().await.ok()?;
        status.success().then_some(bytes)
    };
    match tokio::time::timeout(TIMEOUT, work).await {
        Ok(Some(bytes)) => crate::render::clean(&String::from_utf8_lossy(&bytes))
            .lines()
            .take(ROWS)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn rows_come_from_the_command_with_json_on_stdin() {
        let rows = super::run(
            "read line; echo \"got $line\"; printf '\\033[32mok\\033[0m\\n'; echo $COLUMNS".into(),
            "{\"a\":1}\n".into(),
            80,
        )
        .await;
        assert_eq!(rows, ["got {\"a\":1}", "ok", "80"]);
        assert!(
            super::run("exit 1".into(), String::new(), 80)
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn endless_or_hung_commands_end() {
        let started = std::time::Instant::now();
        // Endless output: only the first 64 KB are read. `yes` gets SIGPIPE
        // when the pipe closes after that.
        let rows = super::run("yes".into(), String::new(), 80).await;
        assert!(rows.len() <= super::ROWS);
        // A command that prints nothing and never exits is cut at the timeout.
        assert!(
            super::run("sleep 30".into(), String::new(), 80)
                .await
                .is_empty()
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }
}
