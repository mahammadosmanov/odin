//! The terminal UI surfaces: `odin` (in-process engine) and `odin attach`
//! (a session served on a Unix socket).

use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

use odin_core::session::{Entry, SessionLog, data_dir};
use odin_protocol::Event;

use crate::{AttachArgs, Common, Setup, StatusKind, StatusLine, thread_maker};

/// The terminal UI: the engine and the UI run on one thread and talk
/// through protocol channels.
pub(crate) async fn tui(common: Common) -> Result<ExitCode, String> {
    if common.plain || std::env::var("TERM").is_ok_and(|term| term == "dumb") {
        // Piped input is the conversation, not an answer to this question.
        if std::io::stdin().is_terminal() {
            approve_env_keys(&common)?;
        }
        return crate::text::plain(common).await;
    }
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err("the terminal UI needs a terminal; for scripts use `odin exec`".into());
    }
    approve_env_keys(&common)?;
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
    let config = ui_config(
        &model,
        &cwd,
        engine.mode().name(),
        Some(sandbox),
        data.as_deref(),
        common.fullscreen,
        common.status_line.as_ref(),
    );
    let logging = data.is_some();
    let new_thread = thread_maker(cwd, model, data, secret_vars, sandbox, proxy);
    let (ops_tx, ops_rx) = tokio::sync::mpsc::unbounded_channel();
    let (events_tx, events_rx) = tokio::sync::mpsc::unbounded_channel();
    let server = odin_core::serve(&engine, thread, new_thread, ops_rx, events_tx);
    let ui = odin_tui::run(config, ops_tx, events_rx);
    let ((), result) = tokio::join!(server, ui);
    let exit = result.map_err(|error| format!("terminal: {error}"))?;
    if logging && !exit.thread_id.is_empty() {
        println!("Resume this session: odin --resume {}", exit.thread_id);
    }
    Ok(ExitCode::SUCCESS)
}

/// Terminal UI settings shared by `odin` and `odin attach`.
pub(crate) fn ui_config(
    model: &str,
    cwd: &std::path::Path,
    mode: &str,
    sandbox: Option<bool>,
    data: Option<&std::path::Path>,
    fullscreen: bool,
    status: Option<&StatusLine>,
) -> odin_tui::Config {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let shown_cwd = match home.as_deref().and_then(|home| cwd.strip_prefix(home).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => cwd.display().to_string(),
    };
    let info = odin_llm::model_info(model);
    odin_tui::Config {
        context_window: info.as_ref().map(|info| info.context_window),
        price: info
            .as_ref()
            .and_then(|info| info.price)
            .map(|price| [price.input, price.output, price.cache_read]),
        model: model.to_owned(),
        mode: mode.to_owned(),
        cwd: shown_cwd,
        root: cwd.to_owned(),
        sandbox,
        history_file: data.map(|dir| dir.join("history.jsonl")),
        fullscreen,
        status_command: status.map(|line| {
            let StatusKind::Command = line.kind;
            line.command.clone()
        }),
        status_padding: status.map_or(0, |line| line.padding),
        status_refresh: status
            .and_then(|line| line.refresh_interval)
            .map(|seconds| std::time::Duration::from_secs(seconds.max(1))),
        sessions_dir: data.map(|dir| dir.join("sessions")),
        skills: odin_tools::list_skills(&odin_tools::skill_roots(cwd, home.as_deref()))
            .into_iter()
            .map(|skill| skill.name)
            .collect(),
    }
}

/// The terminal UI on a session that `odin serve --socket` runs. Quitting
/// detaches; the session goes on.
/// Before the first interactive use of an API key from the environment,
/// asks once (Claude Code skips login for `ANTHROPIC_API_KEY` only after you
/// approve it; notes `ui_ux_patterns.md`). Only a SHA-256 fingerprint is
/// stored, in `approved-keys.json` (mode 0600) in the config folder.
pub(crate) fn approve_env_keys(common: &Common) -> Result<(), String> {
    use std::io::Write;
    if common.replay.is_some() {
        return Ok(());
    }
    let (_, names) = crate::provider(common)?;
    let path = odin_core::session::config_dir().join("approved-keys.json");
    let mut approved: Vec<String> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    for name in names {
        let Some(value) = std::env::var(&name).ok().filter(|value| !value.is_empty()) else {
            continue;
        };
        let print = odin_core::session::sha256_hex(value.as_bytes());
        if approved.contains(&print) {
            continue;
        }
        eprint!("Use the {name} from your environment? Requests are billed to it. [y/N] ");
        let _ = std::io::stderr().flush();
        let mut answer = String::new();
        let _ = std::io::stdin().read_line(&mut answer);
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            return Err(format!("not using {name}; nothing was sent"));
        }
        approved.push(print);
        let write = || -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                odin_core::session::private_dir(dir)?;
            }
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            options.open(&path)?.write_all(
                serde_json::to_string(&approved)
                    .expect("serializes")
                    .as_bytes(),
            )
        };
        // Approved for this run even if it cannot be remembered.
        if let Err(error) = write() {
            eprintln!(
                "odin: could not save the approval ({}): {error}",
                path.display()
            );
        }
    }
    Ok(())
}

pub(crate) async fn attach(
    args: AttachArgs,
    status: Option<StatusLine>,
) -> Result<ExitCode, String> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err("attach needs a terminal".into());
    }
    let stream = tokio::net::UnixStream::connect(&args.socket)
        .await
        .map_err(|error| format!("{}: {error}", args.socket.display()))?;
    let (read, mut write) = stream.into_split();
    let mut lines = tokio::io::BufReader::new(read).lines();
    // A session's replay starts with its thread; its log names the model.
    let first = loop {
        match lines.next_line().await {
            Ok(Some(line)) => {
                if let Ok(event) = serde_json::from_str::<Event>(&line) {
                    break event;
                }
            }
            _ => return Err("the session closed".into()),
        }
    };
    let data = data_dir();
    let header = match &first {
        Event::ThreadStarted { thread_id, .. } => {
            SessionLog::read(&data.join("sessions").join(format!("{thread_id}.jsonl")))
                .ok()
                .and_then(|entries| match entries.into_iter().next() {
                    Some(Entry::Header { model, cwd, .. }) => Some((model, cwd)),
                    _ => None,
                })
        }
        _ => None,
    };
    let (model, cwd) = header.unwrap_or_else(|| ("unknown model".into(), PathBuf::from("?")));
    // The server sends its mode (`mode_changed`) in the replay. The sandbox
    // setting is not in the protocol, so the header shows none.
    let config = ui_config(
        &model,
        &cwd,
        "ask",
        None,
        Some(&data),
        args.fullscreen,
        status.as_ref(),
    );
    let (ops_tx, mut ops_rx) = tokio::sync::mpsc::unbounded_channel::<odin_protocol::Op>();
    let (events_tx, events_rx) = tokio::sync::mpsc::unbounded_channel();
    let _ = events_tx.send(first);
    tokio::spawn(async move {
        while let Ok(Some(line)) = lines.next_line().await {
            if let Ok(event) = serde_json::from_str(&line)
                && events_tx.send(event).is_err()
            {
                break;
            }
        }
    });
    tokio::spawn(async move {
        while let Some(op) = ops_rx.recv().await {
            let line = serde_json::to_string(&op).expect("serializes") + "\n";
            if write.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });
    odin_tui::run(config, ops_tx, events_rx)
        .await
        .map_err(|error| format!("terminal: {error}"))?;
    Ok(ExitCode::SUCCESS)
}
