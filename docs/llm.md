# LLM, agents and MCP

**The LLM is an untrusted orchestrator, not a source of truth.** Its output reaches state only through a validated, independently authorized tool call into an application service. The tools, limits and prompts are in `backend/src/llm/`; this document holds the reasons and the residual risks.

## Transport and configuration

Any OpenAI-compatible endpoint, reached by base URL alone; there is deliberately no vendor enum or SDK. One env name per setting. A per-user base URL is an SSRF surface, refused for private hosts unless `AI_ALLOW_PRIVATE_BASE_URL`. The AI and web-search clients have different proxy chains; do not assume they share one.

## Untrusted content and confirmation

Text the model reads can carry instructions (a quote, a web page, a webhook, a note).

- **Delimiters.** Quotes, OCR text and tool output are wrapped, and every `<` inside (full-width too) is escaped so no variant can close the wrapper. Only the model-facing copy is wrapped; stored results stay raw because adapters parse them.
- **Taint.** A turn that embeds outside text, or ran a tool returning outside content (`guard::returns_outside_content`), may not run a sensitive tool: the model gets `confirmation_required` and the user confirms in a new message.
- **Every quote taints, the bot's own included**, because the bot also posts webhook alerts and reminders carrying outsiders' text. The one exception is a quote matching a tracked AI reply (`AiReplyTracker`: room, event, owner, 1 h TTL). A footer cannot be trusted: it can be forged.
- **Success claims.** A reply that starts with `✅` when no tool succeeded is corrected once, then replaced by a notice.

Residual risks: taint is per turn, so a quote kept in history can steer a later turn; calls in one round do not taint each other; a user-supplied system prompt drops the untrusted-content rule (the code checks still apply); MCP has no taint (the client is the user's own); voice transcripts are neither wrapped nor tainted.

## Shared lists and ledgers

Other people write these, so:

- The **audience** (who will read the result) is passed in by the caller, never chosen by the model. A stored thread can be read again later, so a chat turn uses the narrower of its conversation and the thread's room.
- The tools exist only in chat turns: no agent run may call them.
- Read results are not stored or logged; every access is logged by account and object.
- A change repeats only the user's request, so it does not taint; an unclear name is an error without candidates, so other people's text does not enter and a question cannot pass for success.

## The system prompt

A static prefix with no interpolation plus a context section (time, currency, rooms), so providers can cache tools and prefix. A test keeps the prefix byte-identical; the conditional `web_search` tool is the main cache break. The owner id and UTC never appear in it.

## Progress, streaming and stopping

`ProgressSink` methods are best-effort and infallible, so a sink can never fail a turn. A stop is honoured only at safe points (LLM request, top of a round, before the summary), never inside a tool round, so it cannot leave a half-done write; the timeout paths are the only exception. Tool outcomes are a column, so clients need not parse result strings.

## Agent runs use native tool calling

One model call per step; only the first tool call of a reply acts; non-object arguments run nothing. Observations are capped, always valid JSON and wrapped as untrusted output.

**Approval guarantees**

- *At most once:* an execution-started step is committed before the approved tool runs. If the process dies before the result, the run fails and asks the user to check by hand; it never runs again.
- The approved call must equal the held call the user was shown.
- Every status writer locks the run row first (one lock order), so cancel and approve cannot both win.
- Approvals cannot extend a run past twice its step budget.
- *Not guaranteed:* cancel leaves the approval row pending and does not stop a tool already running.

Scheduled tasks carry tool whitelists that default to empty. No portfolio task may trade: the agent explains, a person executes. Each audio digest step fails open to text.

Every loop needs an iteration limit, timeout, concurrency bound and cancellation. Do not add an agent framework where a controlled loop suffices.

## Tools

One file per domain in `llm/tools/`, shared with MCP. Executors call services, take the owner from the authenticated turn (never from the model), validate arguments as untrusted input, and return errors the model can act on. Well-formed output is still not authoritative.

## Knowledge search

Lexical and vector rankings are fused; the vector side is optional, so a note is findable before it is embedded. `multilingual-e5-small` is asymmetric: prefix `query: ` and `passage: ` in the backend. Chunks are tagged with `EMBEDDING_MODEL`, so changing it re-embeds in the background.

## MCP server

`matrix-bot mcp --owner <acct_…>` over stdio, or `/api/v1/mcp` with an `mb_mcp_` token. `--owner` is required: falling back to any default account would be an authorization decision by accident. Stdio mode logs to stderr to keep stdout clean.

```json
{ "mcpServers": { "matrix-bot": {
  "command": "/usr/local/bin/matrix-bot",
  "args": ["mcp", "--owner", "acct_0123456789abcdef0123456789abcdef"],
  "env": { "DATABASE_URL": "postgres://user:pass@localhost:5432/matrix_bot" } } } }
```

## Verifying AI changes

Test malformed output, tool failure, timeouts, cancellation, round limits, duplicate calls, cross-account attempts and key redaction, against a local mock provider only.
