//! The status line: a user command (Claude Code's `statusLine` format) gets
//! session JSON on stdin and prints rows to show above the footer.

use tokio::io::AsyncWriteExt;

/// At most this many rows are shown.
const ROWS: usize = 5;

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
    match child.wait_with_output().await {
        Ok(output) if output.status.success() => {
            crate::render::clean(&String::from_utf8_lossy(&output.stdout))
                .lines()
                .take(ROWS)
                .map(str::to_owned)
                .collect()
        }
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
}
