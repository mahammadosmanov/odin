# OpenAI-compatible APIs: wire facts for the provider layer

Evidence type: SUPPORTED by official docs, fetched 2026-11-22 through a web
fetch agent. Gaps are marked UNVERIFIED.

Sources:
- [R1] https://developers.openai.com/api/reference/resources/responses/streaming-events (very large page; only partly read)
- [R2] https://developers.openai.com/api/docs/guides/streaming-responses.md
- [R3] https://developers.openai.com/api/reference/resources/chat/subresources/completions/streaming-events
- [R4] https://docs.ollama.com/api/openai-compatibility
- [R5] https://developers.openai.com/api/docs/guides/function-calling.md (first 39,922 characters verbatim; rest summarized)

## Chat Completions streaming (the common denominator) [R3]

- Chunk `object` is `"chat.completion.chunk"`. Top-level fields: `id`, `choices`,
  `created`, `model`, `object`, optional `service_tier`, `system_fingerprint`, `usage`.
- `choices[]`: `delta`, `index`, `finish_reason`, `logprobs`.
- `delta`: `content` (string or null), `refusal`, `role`, `tool_calls`
  (plus deprecated `function_call`).
- `tool_calls[]`: `index` (required integer), optional `id`, optional `type`
  (`"function"`), optional `function` {`name`, `arguments`}. Accumulate
  `arguments` fragments per `index`; the first fragment carries `id` and `name`.
- `finish_reason`: `stop`, `length`, `tool_calls`, `content_filter`,
  `function_call` (deprecated), or null.
- Usage only with `stream_options: {"include_usage": true}`: null on all chunks
  except the last; the last chunk can have empty `choices`. "If the stream is
  interrupted or cancelled, you may not receive the final usage chunk."
  Usage fields: `prompt_tokens`, `completion_tokens`, `total_tokens`,
  `completion_tokens_details.reasoning_tokens`, `prompt_tokens_details.cached_tokens`.
- `[DONE]` terminator: UNVERIFIED (not on the fetched page). The client should
  accept both `data: [DONE]` and end-of-stream.
- Secondary evidence (WebSearch result, Google AI forum): some OpenAI-compatible
  providers omitted `index` on streamed tool-call deltas
  (https://discuss.ai.google.dev/t/gemini-openai-compatibility-issue-with-tool-call-streaming/59886).
  The client must tolerate a missing `index` (fall back to "current call").

## Responses API [R1, R2, R5]

- Verified stream event type strings: `response.created`,
  `response.output_text.delta`, `response.completed`, `error` [R2].
  Function calls stream as `response.output_item.added`, then
  `response.function_call_arguments.delta` events, then
  `response.function_call_arguments.done` [R5, summarized].
- Function call item: `type: "function_call"`, `call_id`, `name`, `arguments`
  (JSON string), optional `id`, optional `status` [R1].
- Tool result input item: `{"type": "function_call_output", "call_id": ..., "output": ...}`;
  output "should typically be a string" [R5].
- "any reasoning items returned in model responses with tool calls must also be
  passed back with tool call outputs" [R5].
- Reasoning item: `id`, `summary[]` (`summary_text`), optional `content[]`,
  `encrypted_content`, `status` [R1]. "When streaming, use the completed
  reasoning item and its encrypted_content from the response.output_item.done
  event in subsequent requests ... especially important when store is false or
  when using Zero Data Retention" [R1].
- A `response.compaction.compacting` progress event exists [R1].
- UNVERIFIED: exact payload fields (`item_id`, `output_index`, `sequence_number`,
  usage shape) of each event. Read the reference before implementing this provider.

## Ollama [R4]

- "Ollama supports a subset of the OpenAI API." Local base URL
  `http://localhost:11434/v1/`; cloud `https://ollama.com/v1` with `OLLAMA_API_KEY`.
  Locally "The client requires an API key value, but Ollama ignores it."
- `/v1/chat/completions` supports `stream`, `stream_options.include_usage`,
  `tools`, `reasoning_effort`, `response_format`, `seed`, `max_tokens`; does not
  support `tool_choice`, `logit_bias`, `user`, `n`, `logprobs`.
- `/v1/responses`: "Only the non-stateful flavor is supported"; no
  `previous_response_id`. Also `/v1/models`, `/v1/embeddings`, `/v1/completions`.

## Lessons for Odin (coordinator analysis)

- Implement Chat Completions first as the generic adapter: it covers Ollama,
  OpenRouter-style gateways, vLLM, LM Studio, and many hosted providers.
- Keep the harness stateless toward providers (send full history each turn).
  This matches Ollama's non-stateful Responses support and avoids server state.
- Normalize every provider stream into one internal event enum
  (text delta, reasoning delta, tool-call start/args-delta/end, usage, stop).

## Responses API wire facts (fetched 2026-11-22)

Sources: [R6] https://developers.openai.com/api/reference/resources/responses/methods/create
(platform.openai.com redirects there); [R7] openai-python `src/openai/types/responses/`
on GitHub main (`response_text_delta_event.py`, `response_output_item_done_event.py`,
`response_reasoning_summary_text_delta_event.py`, `response_completed_event.py`,
`response_incomplete_event.py`, `response_failed_event.py`, `response_error_event.py`,
`response_usage.py`, `response_function_tool_call.py`, `response_reasoning_item.py`,
`response_output_message.py`, `response.py`).

- Request [R6]: `model`, `input` (array of items), `instructions`, flat function
  tools `{type: "function", name, description, parameters, strict}`, `reasoning`
  `{effort, summary: auto|concise|detailed}`, `include: ["reasoning.encrypted_content"]`,
  `store` (default true), `max_output_tokens` (min 16), `stream`.
- Input items [R6]: user `{role: "user", content}`; function call
  `{type: "function_call", call_id, name, arguments}`; output
  `{type: "function_call_output", call_id, output}`; reasoning replay
  `{id, type: "reasoning", summary: [{type: "summary_text", text}], encrypted_content}`;
  output items may be passed back as returned.
- Events [R7]: `response.output_text.delta` {item_id, output_index, content_index,
  delta}; `response.reasoning_summary_text.delta` {item_id, summary_index, delta};
  `response.function_call_arguments.delta` {item_id, delta};
  `response.output_item.added`/`.done` {item, output_index}; `response.completed`,
  `response.incomplete`, `response.failed` {response}; `error` {code, message, param}.
- Reasoning: use the item from `response.output_item.done` for replay; the
  added event's `encrypted_content` may be incomplete [R7].
- Usage [R7]: `input_tokens`, `output_tokens`, `input_tokens_details.cached_tokens`,
  `input_tokens_details.cache_write_tokens`, `output_tokens_details.reasoning_tokens`.
- `incomplete_details.reason` [R6, R7]: max_output_tokens, max_messages,
  content_filter, steered. Response status values (docstring): completed, failed,
  in_progress, cancelled, queued, incomplete.
- Not verified: whether `input_tokens` includes cached tokens.

## Responses compaction (fetched 2026-11-22)

Sources: https://developers.openai.com/api/docs/guides/compaction.md (read in full), https://developers.openai.com/api/reference/resources/responses/methods/compact.md (parts verbatim, parts only as a model summary). [doc]
- `POST /v1/responses/compact`: optional body fields `model`, `input`, `instructions`, `previous_response_id`, `prompt_cache_key`, `prompt_cache_options`, `prompt_cache_retention`, `service_tier`. Returns `{id, created_at, object: "response.compaction", output: [...]}`. The guide: the window "includes an encrypted compaction item" and "can also include retained items"; "do not prune `/responses/compact` output … pass it into your next `/responses` call as-is"; "fully stateless and ZDR-friendly". Histories with `configuration_update` items are rejected.
- Server-side alternative: `context_management: [{"type": "compaction", "compact_threshold": 200000}]` on `/responses`; append `{"type": "compaction_trigger"}` to compact now.
- Not documented on the read parts: usage for compaction, a compaction-specific model list, the exact compaction item JSON.
