//! Ravens (`docs/PLAN.md` M7): read-only helper agents. A raven starts with
//! a fresh context, may only read, grep, and glob, and returns one report,
//! so a broad search does not fill the main thread's context.

use odin_llm::Request;
use odin_protocol::{Message, Role, StopReason, ToolSpec, Usage};
use odin_tools::{Context, Output, Tool};
use serde_json::json;

use crate::guard::Decision;
use crate::{Engine, MAX_STOP_HOOK_ROUNDS, Thread, result_part};

pub(crate) const NAME: &str = "raven";

/// A raven gives up after this many model calls.
const MAX_ROUNDS: usize = 25;

const TOOLS: [Tool; 3] = [Tool::Glob, Tool::Grep, Tool::Read];

const SYSTEM: &str = "You are a raven: a read-only research helper for a coding agent. You can only use read, grep, and glob. Investigate the task you are given in the working directory, then reply with one concise report: the answer first, then the evidence as path:line references with short quotes. Say plainly what you could not find or verify. Do not suggest that you changed anything.";

pub(crate) fn spec() -> ToolSpec {
    ToolSpec {
        name: NAME.into(),
        description: "Send a read-only helper agent (a raven) to research a question in this project. It can only read, grep, and glob, starts with no context, and returns one report. Give it a complete, specific task. Use it for broad searches whose details you do not need in your own context.".into(),
        input_schema: json!({"type": "object", "properties": {
            "task": {"type": "string", "description": "What to find out, with all the context the raven needs."}
        }, "required": ["task"]}),
    }
}

impl Engine {
    /// Runs one raven to the end; returns its report and the tokens it used.
    /// SubagentStart and SubagentStop hooks see it as agent type `raven`
    /// with the call id as agent id (Claude Code hooks reference).
    pub(crate) async fn raven(
        &self,
        thread: &Thread,
        call_id: &str,
        input: &str,
    ) -> (Output, Usage) {
        let mut usage = Usage::default();
        let task = match serde_json::from_str::<serde_json::Value>(input) {
            Ok(value) => match value["task"].as_str() {
                Some(task) if !task.trim().is_empty() => task.to_owned(),
                _ => return (Output::error("raven needs a non-empty `task`."), usage),
            },
            Err(error) => return (Output::error(format!("Invalid input: {error}")), usage),
        };
        // Its own tool state: what a raven reads does not count as read by
        // the main agent (edits require a read first).
        let ctx = Context::new(thread.cwd.clone(), thread.tools.spill_dir.clone());
        self.hide_denied(&ctx);
        let tools: Vec<ToolSpec> = TOOLS.iter().map(|tool| tool.spec()).collect();
        let agent = json!({"agent_id": call_id, "agent_type": NAME});
        let start = self
            .hook(thread, "SubagentStart", NAME, agent.clone())
            .await;
        let mut first = format!(
            "Working directory: {}\n\nTask: {task}",
            thread.cwd.display()
        );
        if !start.context.is_empty() {
            first.push_str(&format!(
                "\n\n<hook_context>\n{}\n</hook_context>",
                start.context.join("\n")
            ));
        }
        let mut messages = vec![Message::user_text(first)];
        let mut stop_hooks = 0usize;
        for _ in 0..MAX_ROUNDS {
            let request = Request {
                system: SYSTEM,
                messages: &messages,
                tools: &tools,
            };
            let provider = self.raven_provider.as_ref().unwrap_or(&self.provider);
            let response = match provider.stream(&request, &mut |_| {}).await {
                Ok(response) => response,
                Err(error) => return (Output::error(format!("raven failed: {error}")), usage),
            };
            usage += response.usage;
            let calls: Vec<(String, String, String)> = response
                .message
                .tool_calls()
                .map(|call| {
                    (
                        call.id.to_owned(),
                        call.name.to_owned(),
                        call.input.to_owned(),
                    )
                })
                .collect();
            let text = response.message.text();
            messages.push(response.message);
            if calls.is_empty() || response.stop != StopReason::ToolUse {
                // A SubagentStop hook may send the raven back with a reason.
                if stop_hooks < MAX_STOP_HOOK_ROUNDS {
                    let mut input = agent.clone();
                    input["stop_hook_active"] = json!(stop_hooks > 0);
                    input["last_assistant_message"] = json!(text);
                    if let Some(reason) = self.hook(thread, "SubagentStop", NAME, input).await.block
                    {
                        stop_hooks += 1;
                        messages.push(Message::user_text(reason));
                        continue;
                    }
                }
                return if text.trim().is_empty() {
                    (Output::error("The raven returned no report."), usage)
                } else {
                    (Output::ok(text), usage)
                };
            }
            let mut results = Vec::new();
            for (id, name, input) in calls {
                let tool = Tool::from_name(&name).filter(|tool| TOOLS.contains(tool));
                let output = match tool {
                    None => Output::error(format!(
                        "A raven can only use read, grep, and glob, not `{name}`."
                    )),
                    // A raven cannot ask the user, so anything not allowed outright is refused.
                    Some(tool) => {
                        let decision = self.guard().check(tool, &input);
                        match decision {
                            Decision::Allow => tool.run(&input, &id, &ctx, None).await,
                            Decision::Ask(reason) | Decision::Deny(reason) => {
                                Output::error(format!("Not allowed for a raven: {reason}."))
                            }
                        }
                    }
                };
                results.push(result_part(&id, output));
            }
            messages.push(Message {
                role: Role::User,
                content: results,
            });
        }
        (
            Output::error(format!(
                "The raven stopped after {MAX_ROUNDS} model calls without a report."
            )),
            usage,
        )
    }
}
