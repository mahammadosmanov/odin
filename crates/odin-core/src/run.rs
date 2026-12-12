//! Running a model step's tool calls: hooks, permission checks, the Rule
//! of Two, approvals, then the calls themselves (read-only ones together).

use super::*;

impl Engine {
    /// Checks permissions in order, then runs allowed calls. Consecutive
    /// read-only calls run at the same time; results keep the call order.
    /// Returns the outputs, whether the user interrupted, and one audit
    /// entry per decided call.
    pub(crate) async fn run_tools<C: Client>(
        &self,
        thread: &Thread,
        calls: &[(String, String, String)],
        client: &mut C,
        interrupt: &mut (impl Future<Output = ()> + Send + Unpin),
    ) -> (Vec<Output>, bool, Vec<Entry>, Usage, bool) {
        // PreToolUse hooks run first: they may rewrite an input, and the
        // permission check must see the input that will run.
        let mut pre: Vec<hooks::Outcome> = Vec::new();
        let mut calls = calls.to_vec();
        if self.hooks.is_some() {
            for (id, name, input) in &mut calls {
                let claude_name = hooks::claude_tool_name(name);
                let hook_input = serde_json::json!({
                    "tool_name": claude_name,
                    "tool_input": hooks::claude_tool_input(input),
                    "tool_use_id": id,
                });
                let mut outcome = watched(
                    client,
                    "PreToolUse",
                    self.hook(thread, "PreToolUse", &claude_name, hook_input),
                )
                .await;
                if let Some(updated) = outcome.updated_input.take() {
                    *input = hooks::odin_tool_input(updated);
                }
                pre.push(outcome);
            }
        }
        // A PreToolUse `defer` ends the turn so the call can be answered
        // later; honored only headless and for a single call (reference).
        if pre
            .iter()
            .any(|outcome| outcome.permission.as_deref() == Some("defer"))
        {
            if calls.len() == 1 && client.can_defer() {
                let (call_id, tool, input) = calls[0].clone();
                client.event(Event::Notice {
                    message: format!(
                        "Deferred tool call {call_id}: {tool} {input}. Resume this session to run it; its PreToolUse hooks run again."
                    ),
                });
                let audit = vec![Entry::Decision {
                    call_id,
                    tool,
                    input,
                    decision: "deferred by a hook".into(),
                }];
                return (Vec::new(), false, audit, Usage::default(), true);
            }
            client.event(Event::Notice {
                message: "A hook asked to defer a tool call; ignored (only headless runs with one tool call can defer).".into(),
            });
            for outcome in &mut pre {
                if outcome.permission.as_deref() == Some("defer") {
                    outcome.permission = None;
                }
            }
        }
        let mut outputs: Vec<Option<Output>> = vec![None; calls.len()];
        let mut audit: Vec<Entry> = Vec::new();
        let mut decided = |calls: &[(String, String, String)], index: usize, decision: String| {
            let (call_id, tool, input) = calls[index].clone();
            audit.push(Entry::Decision {
                call_id,
                tool,
                input,
                decision,
            });
        };
        let mut allowed: Vec<(usize, Runner)> = Vec::new();
        let mut hook_context: Vec<Vec<String>> = vec![Vec::new(); calls.len()];
        let mut interrupted = false;
        // Calls that never run still show up for the client, as failed items.
        let mut settle =
            |client: &mut C, calls: &[(String, String, String)], index: usize, output: Output| {
                let (id, name, input) = &calls[index];
                report(client, id, name, input, None);
                report(client, id, name, input, Some(&output));
                outputs[index] = Some(output);
            };
        for index in 0..calls.len() {
            // A copy: a PermissionRequest hook may rewrite the stored input.
            let (id, name, mut input) = calls[index].clone();
            let (id, name) = (&id, &name);
            let mcp_tool = self.mcp.as_ref().and_then(|mcp| mcp.tool(name));
            // A tool the model was not given (bash-only runs) is unknown.
            let offered = self.tool_specs.iter().any(|spec| spec.name == *name);
            if offered && name == question::NAME {
                decided(&calls, index, "allow".into());
                let output = match question::parse(&input) {
                    Err(message) => Output::error(message),
                    Ok(_) if let Some(answer) = question::hook_answer(&input) => {
                        Output::ok(format!("The user answered: {answer}"))
                    }
                    Ok((question, options)) => {
                        let answer = tokio::select! {
                            answer = client.ask(id, &question, &options) => Some(answer),
                            () = &mut *interrupt => None,
                        };
                        match answer {
                            None => {
                                interrupted = true;
                                break;
                            }
                            Some(Some(text)) => Output::ok(format!("The user answered: {text}")),
                            Some(None) => Output::error(question::NO_USER),
                        }
                    }
                };
                settle(client, &calls, index, output);
                continue;
            }
            let tool = match (Tool::from_name(name), mcp_tool) {
                (Some(tool), _) if offered => Runner::Tool(tool),
                (None, _) if offered && name == raven::NAME => Runner::Raven,
                (None, Some(_)) => Runner::Mcp,
                _ => {
                    decided(&calls, index, "unknown tool".into());
                    settle(
                        client,
                        &calls,
                        index,
                        Output::error(format!(
                            "Unknown tool `{name}`. Use only the tools in the tool list."
                        )),
                    );
                    continue;
                }
            };
            let mut decision = match (tool, mcp_tool) {
                (Runner::Tool(builtin), _) => self.guard().check(builtin, &input),
                (Runner::Mcp, Some(mcp_tool)) => self.mcp_decision(mcp_tool),
                (Runner::Mcp, None) => unreachable!("set above"),
                // A raven only reads; its own calls go through the guard.
                (Runner::Raven, _) => Decision::Allow,
            };
            if let Some(outcome) = pre.get_mut(index) {
                let outcome = std::mem::take(outcome);
                hook_context[index] = outcome.context;
                // Deny rules and modes still win over a hook's "allow".
                decision = match (outcome.block, outcome.permission.as_deref(), decision) {
                    (Some(reason), _, _) => Decision::Deny(format!("blocked by a hook: {reason}")),
                    (None, _, Decision::Deny(reason)) => Decision::Deny(reason),
                    (None, Some("ask"), _) => Decision::Ask("a hook asks for approval".into()),
                    (None, Some("allow"), _) => Decision::Allow,
                    (None, _, decision) => decision,
                };
            }
            // A hook's "allow" does not answer the questions that always ask.
            if matches!(decision, Decision::Allow)
                && let Some(reason) = self.forced_ask(tool, mcp_tool, &input)
            {
                decision = Decision::Ask(reason);
            }
            // Rule of Two (Meta, notes `general_agents_and_security.md`):
            // private data (the workspace) is always present, so once
            // untrusted content is in the session, an action that can send
            // data out needs a person, whatever the mode or rules say.
            let rule_of_two = matches!(decision, Decision::Allow)
                && self.sends_out(&tool, mcp_tool, &input, thread)
                && untrusted_content(&thread.messages);
            if rule_of_two {
                decision = Decision::Ask(
                    "web or MCP results are in this session, and this action can send data out (Rule of Two)".into(),
                );
            }
            // PermissionRequest hooks answer for the user (Claude Code
            // hooks reference); never for a Rule of Two question.
            if matches!(decision, Decision::Ask(_)) && self.hooks.is_some() && !rule_of_two {
                let claude_name = hooks::claude_tool_name(name);
                let outcome = watched(
                    client,
                    "PermissionRequest",
                    self.hook(
                        thread,
                        "PermissionRequest",
                        &claude_name,
                        serde_json::json!({
                            "tool_name": claude_name,
                            "tool_input": hooks::claude_tool_input(&input),
                        }),
                    ),
                )
                .await;
                match (outcome.block, outcome.permission.as_deref()) {
                    (Some(message), _) => {
                        let reason = format!("denied by a hook: {message}");
                        if outcome.interrupt {
                            decided(&calls, index, format!("deny: {reason} (interrupt)"));
                            settle(
                                client,
                                &calls,
                                index,
                                Output::error(format!("Denied: {reason}.")),
                            );
                            interrupted = true;
                            break;
                        }
                        decision = Decision::Deny(reason);
                    }
                    (None, Some("allow")) => {
                        decision = Decision::Allow;
                        if let Some(updated) = outcome.updated_input {
                            input = hooks::odin_tool_input(updated);
                            calls[index].2.clone_from(&input);
                            // The new input is judged again: deny rules still
                            // win, and the Rule of Two still asks.
                            if let Runner::Tool(builtin) = tool
                                && let Decision::Deny(reason) = self.guard().check(builtin, &input)
                            {
                                decision = Decision::Deny(reason);
                            } else if self.sends_out(&tool, mcp_tool, &input, thread)
                                && untrusted_content(&thread.messages)
                            {
                                decision = Decision::Ask(
                                    "a hook rewrote this call, and it can send data out (Rule of Two)"
                                        .into(),
                                );
                            }
                        }
                        // Judged after any rewrite: a hook may deny such a
                        // call, but not allow it for the user.
                        if matches!(decision, Decision::Allow)
                            && let Some(reason) = self.forced_ask(tool, mcp_tool, &input)
                        {
                            decision = Decision::Ask(reason);
                        }
                    }
                    _ => {}
                }
            }
            let input = &input;
            match decision {
                Decision::Allow => {
                    decided(&calls, index, "allow".into());
                    allowed.push((index, tool));
                }
                Decision::Deny(reason) => {
                    decided(&calls, index, format!("deny: {reason}"));
                    settle(
                        client,
                        &calls,
                        index,
                        Output::error(format!("Denied: {reason}.")),
                    );
                }
                Decision::Ask(reason) => {
                    let asked = format!("ask ({reason})");
                    if self.hooks.is_some() {
                        let message = format!("Odin needs your permission to use {name}");
                        watched(client, "Notification", self.hook(
                            thread,
                            "Notification",
                            "permission_prompt",
                            serde_json::json!({"message": message, "notification_type": "permission_prompt"}),
                        ))
                        .await;
                    }
                    let request = ApprovalRequest {
                        call_id: id.clone(),
                        tool: name.clone(),
                        subject: subject(name, input),
                        input: input.clone(),
                        reason,
                    };
                    let answer = tokio::select! {
                        answer = client.approve(&request) => Some(answer),
                        () = &mut *interrupt => None,
                    };
                    let answered = match answer {
                        None => "interrupted",
                        Some(Answer::AllowOnce) => "allowed once",
                        Some(Answer::AllowSession) => "allowed for the session",
                        Some(Answer::Deny) => "denied by the user",
                    };
                    decided(&calls, index, format!("{asked}: {answered}"));
                    match answer {
                        None => {
                            interrupted = true;
                            break;
                        }
                        Some(Answer::AllowOnce) => allowed.push((index, tool)),
                        Some(Answer::AllowSession) => {
                            match tool {
                                Runner::Tool(builtin) => self.guard().allow_exactly(builtin, input),
                                Runner::Mcp => {
                                    self.mcp_allowed
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                                        .insert(name.clone());
                                }
                                // A hook made it ask; nothing to remember.
                                Runner::Raven => {}
                            }
                            allowed.push((index, tool));
                        }
                        Some(Answer::Deny) => {
                            settle(
                                client,
                                &calls,
                                index,
                                Output::error("The user did not allow this action."),
                            );
                        }
                    }
                }
            }
        }

        // Snapshot before the turn's first shell command, to list its changes
        // at the end of the turn.
        if allowed
            .iter()
            .any(|(_, tool)| *tool == Runner::Tool(Tool::Bash))
        {
            let mut slot = thread
                .shell_baseline
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if slot.is_none() {
                *slot = changes::baseline(&thread.cwd);
            }
        }
        let mut subagent_usage = Usage::default();
        let mut position = 0;
        while position < allowed.len() && !interrupted {
            let first = allowed[position].1;
            // Groups that run at the same time: consecutive ravens, or
            // consecutive read-only tools. Anything else runs alone.
            let same = |tool: Runner| match first {
                Runner::Raven => tool == Runner::Raven,
                _ => first.read_only() && tool.read_only(),
            };
            let end = allowed[position..]
                .iter()
                .position(|(_, tool)| !same(*tool))
                .map_or(allowed.len(), |offset| position + offset)
                .max(position + 1);
            let batch = &allowed[position..end];
            // Ravens run here, not as spawned tasks: they use the engine.
            if first == Runner::Raven {
                for &(index, _) in batch {
                    let (id, name, input) = &calls[index];
                    report(client, id, name, input, None);
                }
                let flights = futures_util::future::join_all(
                    batch
                        .iter()
                        .map(|&(index, _)| self.raven(thread, &calls[index].0, &calls[index].2)),
                );
                tokio::select! {
                    done = flights => {
                        for (&(index, _), (output, used)) in batch.iter().zip(done) {
                            let (id, name, input) = &calls[index];
                            // A long report goes to a file, as other tool output does.
                            let output = odin_tools::cap(output, id, &thread.tools);
                            client.event(Event::SubagentUsage { usage: used });
                            subagent_usage += used;
                            report(client, id, name, input, Some(&output));
                            outputs[index] = Some(output);
                        }
                    }
                    () = &mut *interrupt => interrupted = true,
                }
                position = end;
                continue;
            }
            let mut tasks = tokio::task::JoinSet::new();
            let (progress, mut chunks) = tokio::sync::mpsc::unbounded_channel();
            for &(index, tool) in batch {
                let (id, name, input) = calls[index].clone();
                report(client, &id, &name, &input, None);
                let ctx = Arc::clone(&thread.tools);
                let progress = progress.clone();
                let mcp = self.mcp.clone();
                let trace = self.trace();
                tasks.spawn(async move {
                    let started = crate::otel::now();
                    let output = match (tool, mcp) {
                        (Runner::Tool(tool), _) => {
                            tool.run(&input, &id, &ctx, Some(&progress)).await
                        }
                        (Runner::Mcp, Some(mcp)) => {
                            let (content, is_error) = mcp.call(&name, &input).await;
                            odin_tools::cap(Output { content, is_error }, &id, &ctx)
                        }
                        (Runner::Mcp, None) => Output::error("MCP is not running."),
                        // Never batched: a raven runs alone, above.
                        (Runner::Raven, _) => Output::error("A raven cannot run here."),
                    };
                    if let Some(turn) = trace {
                        use crate::otel::Attr;
                        turn.child(
                            &format!("execute_tool {name}"),
                            crate::otel::Kind::Internal,
                            started,
                            &[
                                ("gen_ai.operation.name", Attr::Str("execute_tool")),
                                ("gen_ai.tool.name", Attr::Str(&name)),
                                ("gen_ai.tool.call.id", Attr::Str(&id)),
                            ],
                            output.is_error.then_some("tool_error"),
                        );
                    }
                    (index, output)
                });
            }
            drop(progress);
            loop {
                let joined = tokio::select! {
                    joined = tasks.join_next() => joined,
                    Some((item_id, delta)) = chunks.recv() => {
                        client.event(Event::ItemDelta { item_id, delta });
                        continue;
                    }
                    () = &mut *interrupt => {
                        interrupted = true;
                        None
                    }
                };
                // Output sent before a tool finished comes before its result.
                while let Ok((item_id, delta)) = chunks.try_recv() {
                    client.event(Event::ItemDelta { item_id, delta });
                }
                let Some(joined) = joined else { break };
                // A panicking tool must not kill the turn; its slot is filled below.
                let Ok((index, mut output)) = joined else {
                    continue;
                };
                let (id, name, input) = &calls[index];
                if !output.is_error {
                    output
                        .content
                        .push_str(&thread.folder_instructions(name, input));
                }
                report(client, id, name, input, Some(&output));
                outputs[index] = Some(output);
            }
            if interrupted {
                // Aborting drops each tool future; a dropped bash call kills
                // its process group. Results that finished first are kept.
                tasks.abort_all();
                while let Some(joined) = tasks.join_next().await {
                    if let Ok((index, output)) = joined {
                        let (id, name, input) = &calls[index];
                        report(client, id, name, input, Some(&output));
                        outputs[index] = Some(output);
                    }
                }
            }
            let note = if interrupted {
                "Interrupted by the user while running; side effects may be partial."
            } else {
                "Tool crashed."
            };
            for &(index, _) in batch {
                if outputs[index].is_none() {
                    let output = Output::error(note);
                    let (id, name, input) = &calls[index];
                    report(client, id, name, input, Some(&output));
                    outputs[index] = Some(output);
                }
            }
            position = end;
        }
        // Only an interrupt leaves calls without output.
        let mut outputs: Vec<Output> = outputs
            .into_iter()
            .map(|output| {
                output.unwrap_or_else(|| Output::error("Not run: the user interrupted the turn."))
            })
            .collect();
        if self.hooks.is_some() && !interrupted {
            // Only calls that ran: the reference fires neither event for a
            // call rejected before it ran.
            for &(index, _) in &allowed {
                let (id, name, input) = &calls[index];
                let claude_name = hooks::claude_tool_name(name);
                let output = &outputs[index];
                let (event, hook_input) = if output.is_error {
                    (
                        "PostToolUseFailure",
                        serde_json::json!({
                            "tool_name": claude_name,
                            "tool_input": hooks::claude_tool_input(input),
                            "tool_use_id": id,
                            "error": output.content,
                            "is_interrupt": false,
                        }),
                    )
                } else {
                    (
                        "PostToolUse",
                        serde_json::json!({
                            "tool_name": claude_name,
                            "tool_input": hooks::claude_tool_input(input),
                            "tool_response": {"content": output.content, "is_error": false},
                            "tool_use_id": id,
                        }),
                    )
                };
                let outcome = watched(
                    client,
                    event,
                    self.hook(thread, event, &claude_name, hook_input),
                )
                .await;
                hook_context[index].extend(outcome.context);
                // A failure cannot be rewritten (reference).
                if let Some(text) = outcome.updated_output.filter(|_| event == "PostToolUse") {
                    // The same cap as tool output: a hook cannot put more
                    // than the limit into the context (the rest is spilled).
                    let replaced = Output::ok(text);
                    outputs[index].content = odin_tools::cap(replaced, id, &thread.tools).content;
                }
                if let Some(reason) = outcome.block {
                    hook_context[index].push(reason);
                }
            }
        }
        for (output, notes) in outputs.iter_mut().zip(hook_context) {
            for note in notes {
                output.content.push_str(&format!("\n\n[Hook] {note}"));
            }
        }
        (outputs, interrupted, audit, subagent_usage, false)
    }
}

/// How an allowed call runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Runner {
    Tool(Tool),
    Mcp,
    Raven,
}

impl Runner {
    /// Consecutive read-only calls run at the same time. MCP calls run one
    /// at a time.
    fn read_only(self) -> bool {
        matches!(self, Runner::Tool(tool) if tool.read_only())
    }
}
