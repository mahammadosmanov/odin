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
