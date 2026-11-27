//! Building the model provider from the command line and environment.

use super::*;

/// Builds the provider and lists the env vars that hold its secret, so tool
/// processes never see them.
pub(crate) fn provider(args: &Common) -> Result<(Provider, Vec<String>), String> {
    if let Some(target) = &args.replay {
        let secrets = vec!["ANTHROPIC_API_KEY".into(), "OPENAI_API_KEY".into()];
        return Ok((replay_provider(target)?, secrets));
    }
    let env = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let name = match args.provider.as_deref() {
        Some(name) => name.to_owned(),
        None if env("ANTHROPIC_API_KEY").is_some() => "anthropic".into(),
        None if env("OPENAI_API_KEY").is_some() => "openai".into(),
        None => {
            return Err(
                "no provider configured. Set ANTHROPIC_API_KEY or OPENAI_API_KEY, or use --provider ollama --model <model>".into(),
            );
        }
    };
    if args.web && name != "anthropic" {
        return Err("--web needs the anthropic provider".into());
    }
    let need_model = || {
        args.model.clone().ok_or_else(|| {
            let hint = if name == "ollama" {
                " (`odin doctor --provider ollama` lists the models you have pulled)"
            } else {
                ""
            };
            format!("--model is required for provider `{name}`{hint}")
        })
    };
    match name.as_str() {
        "anthropic" => {
            let key = env("ANTHROPIC_API_KEY").ok_or("ANTHROPIC_API_KEY is not set")?;
            let model = args
                .model
                .clone()
                .unwrap_or_else(|| "claude-opus-5-5".into());
            let mut client = Anthropic::new(key, model)
                .with_effort(Some(args.effort.clone()))
                .with_web(args.web)
                .with_tool_search(args.tool_search)
                .with_clear_tool_results(args.clear_tool_results);
            if let Some(url) = args.base_url.clone().or_else(|| env("ANTHROPIC_BASE_URL")) {
                client = client.with_base_url(&url);
            }
            Ok((
                Provider::Anthropic(client),
                vec!["ANTHROPIC_API_KEY".into()],
            ))
        }
        "openai" => {
            let url = args
                .base_url
                .clone()
                .or_else(|| env("OPENAI_BASE_URL"))
                .unwrap_or_else(|| "https://api.openai.com/v1".into());
            let client = OpenAiChat::new(&url, env("OPENAI_API_KEY"), need_model()?);
            Ok((Provider::OpenAiChat(client), vec!["OPENAI_API_KEY".into()]))
        }
        "openai-responses" => {
            let url = args
                .base_url
                .clone()
                .or_else(|| env("OPENAI_BASE_URL"))
                .unwrap_or_else(|| "https://api.openai.com/v1".into());
            let client = odin_llm::OpenAiResponses::new(&url, env("OPENAI_API_KEY"), need_model()?)
                .with_effort(Some(args.effort.clone()));
            Ok((
                Provider::OpenAiResponses(client),
                vec!["OPENAI_API_KEY".into()],
            ))
        }
        "ollama" => {
            let url = args
                .base_url
                .clone()
                .unwrap_or_else(|| "http://localhost:11434/v1".into());
            let client = OpenAiChat::new(&url, None, need_model()?);
            Ok((Provider::OpenAiChat(client), Vec::new()))
        }
        other => Err(format!(
            "unknown provider `{other}` (use anthropic, openai, openai-responses, or ollama)"
        )),
    }
}

/// A provider that answers with a logged session's assistant messages, in
/// order. Per-call usage is not logged, so replayed calls report none.
pub(crate) fn replay_provider(target: &str) -> Result<Provider, String> {
    let path = session_path(target);
    let entries =
        SessionLog::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let responses: Vec<odin_llm::Response> = entries
        .into_iter()
        .filter_map(|entry| match entry {
            Entry::Message { message } if message.role == odin_protocol::Role::Assistant => {
                let calls = message
                    .content
                    .iter()
                    .any(|part| matches!(part, odin_protocol::Part::ToolCall { .. }));
                Some(odin_llm::Response {
                    message,
                    stop: if calls {
                        StopReason::ToolUse
                    } else {
                        StopReason::EndTurn
                    },
                    usage: odin_protocol::Usage::default(),
                })
            }
            _ => None,
        })
        .collect();
    if responses.is_empty() {
        return Err(format!("{}: no model answers to replay", path.display()));
    }
    Ok(Provider::Scripted(odin_llm::Scripted::new(responses)))
}
