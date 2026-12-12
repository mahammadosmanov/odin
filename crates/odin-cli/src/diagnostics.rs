//! Diagnostic commands: `odin doctor`, `odin check`, `odin sandbox`.

use std::path::PathBuf;
use std::process::ExitCode;

use odin_core::session::data_dir;
use odin_core::{Guard, Mode, Rule};

use crate::{CheckArgs, Common, SandboxArgs, provider};

pub(crate) fn check(args: CheckArgs) -> Result<ExitCode, String> {
    let common = &args.common;
    let tool = odin_tools::Tool::from_name(&args.tool)
        .ok_or_else(|| format!("unknown tool `{}`", args.tool))?;
    let mode =
        Mode::parse(&common.mode).ok_or_else(|| format!("unknown mode `{}`", common.mode))?;
    let cwd = match &common.cd {
        Some(dir) => dir.clone(),
        None => std::env::current_dir().map_err(|error| error.to_string())?,
    }
    .canonicalize()
    .map_err(|error| format!("bad working directory: {error}"))?;
    let parse = |rules: &[String]| -> Result<Vec<Rule>, String> {
        rules.iter().map(|rule| Rule::parse(rule)).collect()
    };
    let mut guard = Guard::new(cwd, mode, parse(&common.allow)?, parse(&common.deny)?)
        .with_ask(parse(&common.ask)?);
    guard.sandbox = common.sandbox()?;
    // `apply_patch` takes the patch text; the others a command or a path.
    let field = match tool {
        odin_tools::Tool::Bash => "command",
        odin_tools::Tool::ApplyPatch => "input",
        _ => "path",
    };
    let input = serde_json::json!({ field: args.argument }).to_string();
    let (word, code) = match guard.check(tool, &input) {
        odin_core::Decision::Allow => ("allow".to_owned(), 0),
        odin_core::Decision::Ask(reason) => (format!("ask: {reason}"), 2),
        odin_core::Decision::Deny(reason) => (format!("deny: {reason}"), 1),
    };
    println!("{word}");
    Ok(ExitCode::from(code))
}

pub(crate) async fn sandbox_run(args: SandboxArgs) -> Result<ExitCode, String> {
    if !odin_tools::sandbox_available() {
        return Err(
            "no OS sandbox on this machine (macOS sandbox-exec, or Linux /usr/bin/bwrap)".into(),
        );
    }
    let cwd = match args.cd {
        Some(dir) => dir,
        None => std::env::current_dir().map_err(|error| error.to_string())?,
    }
    .canonicalize()
    .map_err(|error| format!("bad working directory: {error}"))?;
    let proxy = match args.allow_domain.is_empty() {
        true => None,
        false => Some(crate::start_proxy(args.allow_domain, None).await?),
    };
    let mut command = tokio::process::Command::new(odin_tools::SANDBOX_EXEC);
    command
        .args(odin_tools::sandbox_args(&cwd, proxy))
        .args(&args.command)
        .current_dir(&cwd);
    if let Some(port) = proxy {
        command.envs(odin_tools::proxy::env(port));
    }
    for (name, _) in std::env::vars_os() {
        if name.to_str().is_some_and(odin_tools::is_secret_name) {
            command.env_remove(name);
        }
    }
    let status = command.status().await.map_err(|error| error.to_string())?;
    Ok(match status.code() {
        Some(0) => ExitCode::SUCCESS,
        Some(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        None => ExitCode::FAILURE,
    })
}

/// Prints one line per check; fails if any check fails.
pub(crate) async fn doctor(common: Common) -> Result<ExitCode, String> {
    let mut failed = false;
    let mut check = |name: &str, result: Result<String, String>| match &result {
        Ok(text) => println!("ok    {name}: {text}"),
        Err(text) => {
            failed = true;
            println!("FAIL  {name}: {text}");
        }
    };
    let built = provider(&common);
    if let Ok((provider, _)) = &built
        && matches!(provider, odin_llm::Provider::Anthropic(_))
        && odin_llm::model_info(provider.model()).is_none()
    {
        println!(
            "warn  model `{}` is not in Odin's model table: the footer shows no cost or context %, and the output limit is 16K",
            provider.model()
        );
    }
    check(
        "provider",
        built.map(|(provider, _)| format!("model {}", provider.model())),
    );
    if common.provider.as_deref() == Some("ollama") {
        let url = common
            .base_url
            .clone()
            .unwrap_or_else(|| "http://localhost:11434/v1".into());
        let found = odin_llm::ollama_models(&url).await;
        check(
            "ollama",
            match (found, &common.model) {
                (Err(error), _) => Err(format!(
                    "not reachable at {url} ({error}); start it with `ollama serve`"
                )),
                (Ok(models), _) if models.is_empty() => {
                    Err("no models pulled; run `ollama pull <model>`".into())
                }
                (Ok(models), Some(model))
                    if !models.iter().any(|name| {
                        name == model || name.strip_suffix(":latest") == Some(model.as_str())
                    }) =>
                {
                    Err(format!(
                        "`{model}` is not pulled (have: {}); run `ollama pull {model}`",
                        models.join(", ")
                    ))
                }
                (Ok(models), _) => Ok(format!("{} model(s): {}", models.len(), models.join(", "))),
            },
        );
    }
    check(
        "sandbox",
        common.sandbox().map(|on| {
            if on && cfg!(target_os = "linux") {
                "on (bubblewrap; not tested on Linux yet)"
            } else if on {
                "on (Seatbelt)"
            } else {
                "off: shell commands ask before they run"
            }
            .to_owned()
        }),
    );
    let config = odin_core::session::config_dir();
    // Claude Code's auto mode ignores allow rules "that run any package,
    // like `Bash(pnpm dlx *)`" (2.1.327 changelog). Odin has no such mode,
    // so it names them; the other runners are an inference.
    const RUNNERS: [&str; 7] = [
        "npx", "pnpm dlx", "yarn dlx", "bunx", "uvx", "pipx run", "deno run",
    ];
    let any_package: Vec<&String> = common
        .allow
        .iter()
        .filter(|rule| {
            let rule = rule.to_ascii_lowercase();
            rule.starts_with("bash(")
                && RUNNERS
                    .iter()
                    .any(|runner| rule.trim_start_matches("bash(").starts_with(runner))
        })
        .collect();
    if !any_package.is_empty() {
        println!(
            "warn  allow rules that run any package (they allow any code): {}",
            any_package
                .iter()
                .map(|rule| format!("`{rule}`"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    check(
        "settings",
        Ok(format!(
            "{} allow, {} ask, {} deny, {} domains, status line {}",
            common.allow.len(),
            common.ask.len(),
            common.deny.len(),
            common.allow_domain.len(),
            if common.status_line.is_some() {
                "on"
            } else {
                "off"
            }
        )),
    );
    let cwd = match &common.cd {
        Some(dir) => dir.clone(),
        None => std::env::current_dir().map_err(|error| error.to_string())?,
    };
    check(
        "hooks",
        crate::load_hooks(&cwd, false, false).and_then(|(_, warnings)| match warnings.is_empty() {
            true => Ok("loaded".to_owned()),
            false => Err(warnings.join("; ")),
        }),
    );
    let mcp_config = common
        .mcp
        .clone()
        .unwrap_or_else(|| config.join("mcp.json"));
    let trust = data_dir().join("mcp-trust.json");
    check(
        "mcp",
        odin_mcp::start(&mcp_config, &common.extra_mcp, &cwd, &trust, false)
            .await
            .and_then(|started| match started.problems.is_empty() {
                true => Ok(format!("{} tools", started.mcp.tools().len())),
                false => Err(started.problems.join("; ")),
            }),
    );
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let skills = odin_tools::list_skills(&odin_tools::skill_roots(&cwd, home.as_deref()));
    check("skills", Ok(format!("{} found", skills.len())));
    let files = odin_core::instruction_files(&config, &cwd);
    check(
        "instructions",
        Ok(match files.is_empty() {
            true => "none (AGENTS.md, CLAUDE.md)".into(),
            // Claude Code's target: under 200 lines per file; longer files
            // "reduce adherence" (notes `general_agents_and_security.md`).
            false => files
                .iter()
                .map(|(path, text)| match text.lines().count() {
                    lines @ 201.. => {
                        format!(
                            "{} ({lines} lines; over 200 may be followed less well)",
                            path.display()
                        )
                    }
                    _ => path.display().to_string(),
                })
                .collect::<Vec<_>>()
                .join(", "),
        }),
    );
    for path in odin_core::skipped_instruction_files(&config, &cwd) {
        println!(
            "warn  {} is not read: it is not a regular file under 1 MB, or it links into a credential store or (in a project) out of the repository",
            path.display()
        );
    }
    let data = data_dir();
    check(
        "data",
        odin_core::session::private_dir(&data)
            .and_then(|()| tempfile::tempfile_in(&data))
            .map(|_| format!("{} writable", data.display()))
            .map_err(|error| format!("{}: {error}", data.display())),
    );
    #[cfg(unix)]
    if let Ok(meta) = std::fs::metadata(&data) {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            println!(
                "warn  {} is mode {mode:o}: other users can read session logs. Fix: chmod 700 {}",
                data.display(),
                data.display()
            );
        }
    }
    if let Some(note) = data_size_note(crate::sessions::folder_size(&data)) {
        println!("warn  {} {note}", data.display());
    }
    check(
        "git",
        std::process::Command::new("git")
            .arg("--version")
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
            .ok_or_else(|| "not found (needed for --worktree)".to_owned()),
    );
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// A hint when the data folder (session logs and saved tool output, which
/// nothing removes on its own) has grown past 1 GiB.
fn data_size_note(bytes: u64) -> Option<String> {
    const LIMIT: u64 = 1 << 30;
    (bytes > LIMIT).then(|| {
        format!(
            "holds {} MB of session logs and saved output. `odin prune 30` lists what is older than 30 days",
            bytes / 1_000_000
        )
    })
}

#[cfg(test)]
mod size_tests {
    use super::data_size_note;

    #[test]
    fn a_big_data_folder_gets_a_prune_hint() {
        assert_eq!(data_size_note(1 << 30), None);
        let note = data_size_note(3_000_000_000).unwrap();
        assert!(
            note.contains("3000 MB") && note.contains("odin prune 30"),
            "{note}"
        );
    }
}
