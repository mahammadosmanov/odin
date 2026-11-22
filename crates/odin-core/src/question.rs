//! The `question` tool: the model asks the user and the turn waits for the
//! answer, with no time limit. Both Claude Code and Codex once answered for
//! the user after 60 s, and users objected; Claude Code's questions now stay
//! open until answered (notes `claude_code_and_codex.md`).

use odin_protocol::ToolSpec;
use serde_json::json;

pub(crate) const NAME: &str = "question";

/// Told to the model when no one can answer (`odin exec`, ACP, evals).
pub(crate) const NO_USER: &str =
    "No one can answer questions in this run. Decide yourself, say what you assumed, and continue.";

pub(crate) fn spec() -> ToolSpec {
    ToolSpec {
        name: NAME.into(),
        description: "Ask the user a question and wait for the answer. Use it only when you cannot continue well without the user's decision (a choice between approaches, missing requirements). Do not use it for permission to run tools; the harness asks for that.".into(),
        input_schema: json!({"type": "object", "properties": {
            "question": {"type": "string", "description": "One clear question."},
            "options": {"type": "array", "items": {"type": "string"}, "description": "Optional suggested answers, best first. The user may answer differently."}
        }, "required": ["question"]}),
    }
}

/// An answer a PreToolUse hook put in the input (`updatedInput`), as
/// Claude Code's hooks answer a deferred question; the model never sets it
/// (it is not in the schema).
pub(crate) fn hook_answer(input: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(input)
        .ok()?
        .get("answer")?
        .as_str()
        .map(str::to_owned)
}

/// The question and its options, or a message for the model.
pub(crate) fn parse(input: &str) -> Result<(String, Vec<String>), String> {
    let value: serde_json::Value =
        serde_json::from_str(input).map_err(|error| format!("Invalid input JSON: {error}"))?;
    let question = value["question"]
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .ok_or("`question` must be a non-empty string.")?;
    let options = value["options"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    Ok((question.to_owned(), options))
}
