//! `odin run RECIPE`: a task file to share or schedule (the Goose lesson in
//! notes `general_agents_and_security.md`; the format is Odin's own):
//!
//! ```json
//! {"prompt": "Update {{crate}} and fix what breaks.",
//!  "params": {"crate": null, "branch": "main"},
//!  "check": "cargo test -q", "retries": 2}
//! ```
//!
//! `{{name}}` takes `--param name=value`, else the default; a `null`
//! default makes the parameter required. With `check`, the shell command
//! runs after each turn; while it fails and retries remain, its output goes
//! back to the agent. Exit code: 0 done (check passed), 3 not done.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

use odin_protocol::StopReason;

use crate::{Common, ExecClient, Setup};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Recipe {
    prompt: String,
    #[serde(default)]
    params: BTreeMap<String, Option<String>>,
    #[serde(default)]
    check: Option<String>,
    #[serde(default = "default_retries")]
    retries: usize,
}

fn default_retries() -> usize {
    2
}

#[derive(clap::Args)]
pub(crate) struct RunArgs {
    /// The recipe file (JSON).
    recipe: PathBuf,
    /// A parameter value: NAME=VALUE. Repeatable.
    #[arg(long = "param", value_name = "NAME=VALUE")]
    params: Vec<String>,
    #[command(flatten)]
    pub(crate) common: Common,
}

/// The prompt with every `{{name}}` filled in.
fn render(recipe: &Recipe, given: &[String]) -> Result<String, String> {
    let mut values: BTreeMap<&str, &str> = BTreeMap::new();
    for pair in given {
        let (name, value) = pair
            .split_once('=')
            .ok_or_else(|| format!("--param `{pair}`: use NAME=VALUE"))?;
        if !recipe.params.contains_key(name) {
            return Err(format!("unknown parameter `{name}`"));
        }
        values.insert(name, value);
    }
    let mut prompt = recipe.prompt.clone();
    for (name, default) in &recipe.params {
        let value = match (values.get(name.as_str()), default) {
            (Some(value), _) => *value,
            (None, Some(default)) => default.as_str(),
            (None, None) => {
                return Err(format!(
                    "parameter `{name}` is required (--param {name}=...)"
                ));
            }
        };
        prompt = prompt.replace(&format!("{{{{{name}}}}}"), value);
    }
    Ok(prompt)
}

pub(crate) async fn run(args: RunArgs) -> Result<ExitCode, String> {
    let text = std::fs::read_to_string(&args.recipe)
        .map_err(|error| format!("{}: {error}", args.recipe.display()))?;
    let recipe: Recipe = serde_json::from_str(&text)
        .map_err(|error| format!("{}: {error}", args.recipe.display()))?;
    let mut prompt = render(&recipe, &args.params)?;
    let Setup {
        engine, mut thread, ..
    } = args.common.setup().await?;
    let mut client = ExecClient {
        json: false,
        ask: false,
        reasoning: false,
        styled: false,
        line_open: false,
        reasoning_items: Default::default(),
        tool_items: Default::default(),
        budget: None,
    };
    let mut done = false;
    for attempt in 0..=recipe.retries {
        let ctrl_c = async {
            if tokio::signal::ctrl_c().await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        let stop = engine
            .run_turn(&mut thread, &prompt, &mut client, ctrl_c)
            .await;
        if !matches!(stop, Ok(StopReason::EndTurn)) {
            break;
        }
        let Some(check) = &recipe.check else {
            done = true;
            break;
        };
        let (passed, output) = crate::eval::check(check, &thread.cwd).await;
        if passed {
            client.note(&format!("check passed: {check}"));
            done = true;
            break;
        }
        client.note(&format!(
            "check failed ({} of {} tries): {check}",
            attempt + 1,
            recipe.retries + 1
        ));
        prompt = format!(
            "The check `{check}` failed. Its output ends with:\n\n{output}\n\nFix the cause, then stop."
        );
    }
    engine.end_session(&thread, "other").await;
    Ok(if done {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_fill_the_prompt_and_required_ones_are_checked() {
        let recipe: Recipe = serde_json::from_str(
            r#"{"prompt": "Bump {{crate}} on {{branch}}.", "params": {"crate": null, "branch": "main"}}"#,
        )
        .unwrap();
        assert_eq!(
            render(&recipe, &["crate=serde".into()]).unwrap(),
            "Bump serde on main."
        );
        assert!(
            render(&recipe, &[])
                .unwrap_err()
                .contains("`crate` is required")
        );
        assert!(
            render(&recipe, &["nope=1".into()])
                .unwrap_err()
                .contains("unknown parameter")
        );
    }
}
