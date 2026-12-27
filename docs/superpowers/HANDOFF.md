# Agent handoff

**Read this before touching code.** [`AGENTS.md`](../../AGENTS.md) holds the rules and the reference documents in [`docs/`](../) hold the reasons. This file holds what neither the code nor git can tell you: pending operator work, open items and settled rulings.

## 1. Forge

Gitea (`git@git.mbm.one:evan/matrix-bot.git`) is primary; GitHub (`origin`) is a hand-updated mirror.

## 2. Pending before real use

- **Production cutover** (operator, user-gated): follow [the runbook](runbooks/postgres-foundation-cutover.md). First check Discord, Telegram and Email in a non-production setup, drain `webhook_outbox`, check for orphan `matrix_links`, rehearse on a production dump, and set `SECRETS_ENCRYPTION_KEY` and `EMBEDDING_MODEL` with the inference server ready.
- **Halo, in a real encrypted room** (every test used the SDK's mock homeserver): check that Halo on iOS and web shows an item and an expense the bot added, and that undo removes them.
- **Halo web** shows ledger amounts with two decimals, so ¥5,000 entered there is ¥500,000 elsewhere. Fix in Halo before yen or won are used.

## 3. Open items

**Bugs and risks**

- `evaluate_bill_cash_adequacy` (`domain/recurring_bills/due.rs`) adds amounts across currencies.
- AI tools (for example `llm/tools/finance.rs`) return `AppError::to_string()` to the model, leaking `database error:` text; `budgets::model_error` could be shared.
- `ProcessReceiptHandler` parses the OCR amount through `f64`, against the integer-money rule.
- `llm::MAX_PROMPT_LENGTH` is 16384 but HTTP caps the prompt at 4000 bytes, so CJK prompts are refused near 1,333 characters.
- Budgets: with both "Food" and "food", a `category_id` can attach to the wrong one (category uniqueness is case-sensitive, matching is not). The alert job formats live numbers and does not re-check `alerts_enabled`.
- Web budget modal: sends unchanged fields, leaves a failed delete unhandled, has no focus trap and hard-codes status colours.
- `ai_stream::tests::shutdown_cancels_a_running_turn` can fail on an overloaded machine.

**Debt**

- The open architecture decisions in [`architecture.md`](../architecture.md#open-decisions).
- `reqwest 0.11` in both crates (move to 0.12 in its own branch); axum, utoipa, tower-http and thiserror are a major version behind.
- Frontend types and e2e fakes outside the admin module are hand-written and drift from `openapi.json`; no frontend unit tests.

**Not built, if wanted:** subscription auto-discovery; todo projects, tag management, custom intervals and recurrence from completion.

## 4. Settled rulings

Format: `Ruling: <decision> — <why> — <cost if wrong>`. New rulings go here in the same commit as the work (AGENTS §4.1).

### Rulings (2026-10-10)

- *Ruling: CLI/SQL-only admin bootstrap (`matrix-bot admin grant|revoke <account_id>`) — eliminates first-user auto-promotion race conditions and requires an enrolled passkey before granting or using admin privileges — cost if wrong: operator runs one CLI command after first passkey enrollment.*
- *Ruling: `AdminSession` for admin `GET`s and `AdminUser` (5-minute step-up window) for admin writes and secret connectivity tests — prevents unnecessary WebAuthn prompts when browsing the Admin Console while gating all mutations and secret operations — cost if wrong: none, secret `GET` returns masked metadata only.*
- *Ruling: Keep only the 20 hot-reloadable settings in `SettingRegistry` and the 6 hot-reloadable secret providers in `SecretProvider` (`OpenAi`, `Anthropic`, `Tavily`, `Stt`, `Tts`, `Generic`), keeping restart-required settings and credentials (channels, `EMBEDDING_MODEL`, and S3) in `.env` — avoids misleading Admin UI settings/secrets that cannot hot-reload and keeps `domain/config/registry.rs` under the 500-line limit — cost if wrong: changing channel adapters, S3, or embedding model requires `.env` edit + restart, which is already required by their lifecycle.*

### Rulings (2026-10-12 — Adversarial Review Remediation)

- *Ruling: `AuthUser::never_presented_passkey()` (`last_verified_at <= UNIX_EPOCH`) decides which sessions `AdminSession` refuses — `create_unverified` stores the Unix epoch because `timestamptz` cannot hold `MIN_UTC`, so the old `== MIN_UTC` check let an admin's Matrix access-token session read admin endpoints — a future sentinel must stay at or below the epoch.*
- *Ruling: Passkey enrollment via `/api/v1/account/passkeys/register/*` requires `VerifiedUser` (5-minute step-up window) and rejects MCP/recovery-restricted sessions; recovery enrollment uses `/api/v1/auth/recovery/*` exclusively (`C2`), and Matrix login sessions carry `last_verified_at = NULL` (`H1`) — closes privilege escalation from unverified/MCP/recovery sessions and Matrix tokens — cost if wrong: enrolling an additional passkey from the web console prompts for existing passkey step-up.*
- *Ruling: Room/channel delivery targets (`authorize_delivery`, `H4`/`M12`/`M26`) allow only `web`, an account's cached Matrix room, or a conversation address (`discord:`, `telegram:`, `email:`) matching the account's linked `platform_identities`; synthetic origins (`mcp`, `agent:*`) resolve to the user's saved default room or `web` — prevents cross-user message injection via raw room IDs or foreign channel addresses — cost if wrong: rooms not yet in the user's room cache cannot be targeted by raw ID until synced.*
- *Ruling: All outbound HTTP clients for user-configurable or untrusted URLs (`llm/client.rs`, `web/metadata.rs`, `H2`/`H3`/`M14`) disable automatic redirect following or re-validate each redirect hop and pin validated DNS socket addresses via `reqwest::ClientBuilder::resolve_to_addrs` — prevents SSRF via open redirects, IPv4-mapped IPv6 (`::ffff:127.0.0.1`), and DNS rebinding — cost if wrong: none.*
- *Ruling: Minor-unit currency exponents (`domain::finance::money::exponent_for`, `H7`/`H8`/`H9`/`M5`/`M19`/`H11`/`H13`/`M23`) are enforced end-to-end across recurring bills, footprints, portfolio quotes/alerts, net worth (skipping unconvertible currencies rather than assuming 1.0 EUR), LLM tool inputs, and the SPA — eliminates 100× scaling bugs on zero-decimal (`JPY`) and three-decimal (`KWD`) currencies — cost if wrong: none.*

### Rulings (2026-10-13 — Optional Social Channels & Omnichannel Web Support)

- *Ruling: `MATRIX_USERNAME` and `MATRIX_PASSWORD` are optional at boot (`Config::matrix_enabled()`); `SyncHealth::mark_disabled()` marks `/health/ready`'s `matrix_sync` check vacuous (`ok: true`, `last_sync_at: None`) when Matrix is unconfigured — allows the server to run with 0, 1, or any combination of social channels (`Matrix`, `Telegram`, `Discord`, `Email`, or Web-only) without altering `ReadyResponse` in `openapi.json` — cost if wrong: partial Matrix config (`MATRIX_USERNAME` without `MATRIX_PASSWORD`) still fails closed in `Config::validate()`.*
- *Ruling: `RoomService::default_room`, `RoomService::resolve_target_room`, `GET /api/v1/rooms`, and job delivery handlers filter destinations by `Config::configured_channels()` (`Outbound::is_configured`) so linked identities on disabled channels fall back to `web` instead of deferring forever; `CheckAlertsHandler` checks per-owner readiness (at least one linked identity on a connected channel, or no linked identities on any configured channel) before marking alerts triggered; and browser notifications (`Notification` API) request permission only from user clicks in Settings and deduplicate across tabs via `tag` — ensures non-Matrix and Web-only accounts receive reminders, morning briefings, and price alerts without losing alerts during partial channel outages — cost if wrong: none, unowned or unconfigured cross-channel addresses resolve to `web`.*

### Rulings (2026-10-15 — Tech-Debt & Security/Config Hardening)

- *Ruling: Agent approval endpoint `POST /api/v1/agent/approvals/:id/approve` requires `VerifiedUser` and is registered in `SENSITIVE` — aligns the backend with the frontend's `useSensitiveAction` so sensitive AI actions cannot be approved by stale sessions or MCP tokens without a fresh passkey within 5 minutes — cost if wrong: approving an action prompts for passkey verification if the session was verified over 5 minutes ago.*
- *Ruling: `ScheduledAgentTask::allowed_tools()` defaults to `Some(Vec::new())` (fail-closed) — ensures custom or incomplete task plugins cannot execute unapproved tools in unattended background jobs, and `resume.rs` evaluates tool authorization before committing the started execution marker — cost if wrong: custom tasks must explicitly implement `allowed_tools` if they require tool access.*
- *Ruling: `ResolvedAiConfig::resolve_effective(...)` is the shared runtime entry point across chat, agent jobs, and API — ensures autonomous agents and UI reflect the admin console's active provider, model, and encrypted vault secrets rather than falling back strictly to environment variables — cost if wrong: none.*

### Rulings (2026-10-17 — Quote-Based AI Confirmation Hardening)

- *Ruling: `AiReplyTracker` verifies authentic AI replies via `(room_key, event_id, owner_id)` tuple and 1-hour TTL — guarantees quoting the bot's own AI prompts does not trigger untrusted input taint or trap users in infinite confirmation loops, while preventing cross-room replay, cross-owner privilege escalation, and untracked webhook alert steering — cost if wrong: quotes from restarts after > 1 hour fall back to requiring unquoted confirmation.*

### Rulings (2026-10-17 — Discord Channel Capabilities Expansion)

- *Ruling: Discord slash commands register subcommands (`/todo add`, `/todo done`, etc.) without a root-level `args` string option — Discord's interaction API strictly forbids combining root-level arguments and subcommands on the same command (HTTP 400 `50035`), while inbound parsing maintains backward-compatible `args` fallback — cost if wrong: users typing `/todo` without subcommands see Discord autocomplete guide them to subcommands.*
- *Ruling: Direct image ingestion over Discord is restricted strictly to direct messages (DMs) from linked accounts — attachments in guild channels or from unlinked senders fail closed with immediate return or `UNLINKED_REPLY` without downloading bytes or persisting storage — cost if wrong: guild members must DM the bot to scan receipts.*

### Rulings (2026-10-18 — Deep Procedural Agent Pipelines)

- *Ruling: Deterministic domain calculation engines (`portfolio::rebalance`, `finance::audit`, `recurring_bills::due`, `habits::consistency`) perform exact integer minor-unit math and rule evaluation prior to or during LLM synthesis — prevents floating-point inaccuracies, LLM hallucination in financial/streak math, and guarantees consistent analysis across all 5 built-in agent tasks — cost if wrong: none.*
- *Ruling: Multi-modal Kokoro TTS audio digest compilation extracts `<audio_script>...</audio_script>`, synthesizes Ogg Opus audio via `TtsClient`, attaches it as `AttachmentKind::Audio` to the delivered message, and strips the tag from plain/HTML text with fail-open graceful degradation — gives users audio podcast briefings in supported channels without breaking text delivery or aborting agent runs if TTS is unconfigured or unavailable — cost if wrong: none.*
- *Ruling: Non-execution trade safety invariant enforced across portfolio tools — `evaluate_portfolio_rebalance` calculates mathematical drift and recommended buy/sell rebalancing amounts, explicitly instructing the agent to explain adjustments without executing trades directly — prevents autonomous agent execution of destructive financial transactions without human-in-the-loop approval — cost if wrong: none.*

### Rulings (2026-10-18 — Web AI Streaming)

- *Ruling: keep `POST /ai/chat` unchanged beside the new `POST /ai/chat/stream`, both calling `run_turn` — `/ai/chat` is a public bearer-usable contract in `openapi.json` — cost if wrong: one extra thin handler.*
- *Ruling: Stop is closing the response body (client `AbortController`), with no stop endpoint or server-side turn registry; the turn runs on a tracked task and a drop guard cancels its token — ties the turn's lifetime to its one consumer without a registry — cost if wrong: a proxy that keeps the upstream open after the browser aborts delays the stop until the next failed send.*
- *Ruling: cancellation only at safe points (LLM call, top of each tool round, before the final summary), never inside a running tool round — a stop must not leave a half-done write — cost if wrong: Stop can take as long as the running tool round, and the UI says "Stopping…" until the stored history arrives; the only mid-tool drops are the timeout paths: the streaming endpoint's 180 s limit after its 5 s grace, and `/ai/chat`'s own timeout, which drops `run_turn` at any await.*
- *Ruling: at most 2 concurrent streaming turns per account (`429` before opening), no requests-per-window limit — nothing limited `/ai/chat` before and an in-process counter suffices for one instance — cost if wrong: one more limiter later; the count is per process.*
- *Ruling: nullable `ai_messages.tool_outcome` column written with each tool row, instead of parsing result text — keeps backend result formats out of the frontend — cost if wrong: rows from before migration `0012` carry no outcome and render as neutral steps.*
- *Ruling: the live turn outlives navigation (owner's decision): the stream reader, its `AbortController` and the parts live in a module-level store under `frontend/src/modules/ai/`; only Stop or closing the tab stops a turn, one live turn per tab — cost if wrong: a turn the user forgot about keeps running until it ends or hits 180 s.*
- *Ruling: while a live turn exists the AI view shows only the stored rows it had when the turn began (`LiveTurn.baseline`, empty for a new or different conversation), and the stored rows take over only when the store drops the turn, after `finish()` fetched them — the server stores the prompt, tool rows and tool-round preamble text (`turn.rs`) mid-turn, so neither a row count nor "an assistant row appeared" can tell the final reply has arrived — cost if wrong: a turn whose history was not loaded when it started hides that history until the turn ends.*

### Rulings (2026-10-18 — Todo tags, recurrence and steps)

- *Ruling: `PATCH /todos/:id` and `set_completed` share one locked completion path in `TodoService` (row `FOR UPDATE`, flip, spawn successor, publish the event in the same transaction, then commit) — a second path would double-spawn or skip the event on done→undo→done — cost if wrong: duplicate or missing recurring successors.*
- *Ruling: `todos.recurrence_anchor` stores the schedule's anchor date, set when recurrence turns on or `due_at` changes on a recurring todo and cleared on `none`; the successor is computed from it, strictly after now — late completion never drifts the schedule — cost if wrong: recurring todos drift to the completion date.*
- *Ruling: `next_todo_id` on the completed row is the spawn-once guard and is returned on the PATCH response; it names the successor, which itself arrives with the next list fetch or SSE refresh — cost if wrong: the web UI cannot jump straight to the successor without a list refresh.*
- *Ruling: the new `TodoItem` fields (`tags`, `recurrence`, `recurrence_anchor`, `next_todo_id`) carry `#[serde(default)]` — queued jobs, outbox events and clients serialized before `0013` must still deserialize — cost if wrong: in-flight payloads fail to parse across the deploy.*
- *Ruling: tag add/remove from chat goes through the locked `TodoService::edit_tags(owner, id, add, remove)`, never an interface-layer read-modify-write — AGENTS §4.3 outranks the spec's interface-layer wording, and concurrent edits across channels otherwise lose tags — cost if wrong: one extra service method.*
- *Ruling: chat `!todo ... due <duration>` is relative-only (`2d`, `3h`); absolute dates stay on REST/MCP/AI tools — the chat grammar stays unambiguous across time zones — cost if wrong: users must use the web UI for a fixed date.*
- *Ruling: a missing step and another owner's todo or step both return `AppError::NotFound` (404), never 400 or 403 — no ownership oracle — cost if wrong: HTTP clients see 400 for a missing step.*
- *Ruling: tags share one rule, `domain::tags::Tag` (Unicode letters/digits, `_`, `-`, at most 50 chars, lowercased), used by notes and todos and (de)serialized via `try_from`/`into` String so no stored or wire value bypasses `Tag::parse` — widening is backward compatible for existing note tags — cost if wrong: note and todo tag rules diverge.*

### Rulings (2026-10-18 — Finance budgets)

- *Ruling: inline budget feedback comes from `FinanceService::record_transaction` returning `RecordedTransaction { transaction, budgets }`; `create_transaction` and `create_transaction_in_tx` keep their signatures and drop the statuses — keeps recurring bills, portfolio cash, OCR and REST callers untouched — cost if wrong: a caller that later wants statuses switches to `record_transaction`.*
- *Ruling: account merge step 1b deletes `from`'s budgets whose remapped scope collides with one of `into`'s, then remaps the rest (`reconcile_colliding_owned_rows`, right after the transactions remap) — a single `UPDATE … NOT EXISTS` moved a colliding budget across still pointing at `from`'s duplicate category; the surviving account's budget wins either way — cost if wrong: none.*
- *Ruling: account merge step 1b also deletes `from`'s own budgets that would remap onto one `into` category (case-variant names such as "Food" and "food", same currency), keeping the lowest id — the remap otherwise violated `idx_finance_budgets_scope` and rolled the whole merge back — cost if wrong: the higher-id duplicate budget's limit is dropped.*
- *Ruling: the briefing builds `FinanceService::new(pool.clone())` and calls `budget_status` instead of reading repositories, so the status rule lives once — cost if wrong: none.*
- *Ruling: `Month` serialises as the string `"YYYY-MM"` everywhere (events, REST, job payload) — cost if wrong: none.*
- *Ruling: evaluation locks the matching budget rows `FOR UPDATE` (ordered by id; `lock_matching`) before summing month spend — under READ COMMITTED a second concurrent expense then re-reads after the first commits, so a crossing split across concurrent writes is never missed — cost if wrong: concurrent expenses in one owner and currency serialise for one transaction.*
- *Ruling: one `BudgetThresholdCrossed` event and one `finance.budget_alert` job per budget per write, carrying the highest newly inserted threshold — consistent with "only the 100 % alert is enqueued" when one write jumps past both — cost if wrong: an SSE listener never sees the 80 % event when a single write jumps past 100 %.*
- *Ruling: `alerts_enabled` is `Option<bool>` end to end (domain `NewBudget`, service, chat, REST, AI tools): `None` keeps the stored value on update and means `true` on create — `!budget set` must never silently re-enable alerts the user turned off — cost if wrong: a caller wanting "always set" passes `Some(true)`.*
- *Ruling: the web panel says "Limit reached" at exactly 100 % (state `exceeded` begins at the limit; `remaining_minor` is 0 there) — the alert fires at 100 % and spend has not yet gone past the limit — cost if wrong: wording only.*

### Rulings (2026-10-31 — Feature blueprints, Phase A)

- *Ruling: bookmark, footprint and journal deletes drop their `knowledge_embeddings` rows in the same transaction as the row delete; there is no sweep job for legacy orphans (retrieval already filters hits whose item is gone) — cost if wrong: pre-fix orphans linger until their owner re-indexes.*
- *Ruling: footprint create/update and day-log upsert enqueue `knowledge_embed_item_versioned` keyed by `updated_at`; `update_time_allocation` and bookmark edits do not (time allocation is not embedded; bookmark edits are outside the blueprint) — cost if wrong: an edited bookmark keeps stale embeddings until the hourly backfill.*
- *Ruling: `life_repo::delete_day_log` returns `Option<i64>` (the deleted id) so the service can purge embeddings — cost if wrong: none.*
- *Ruling: manual agent task trigger reuses `SystemEvent::AgentRunStarted` instead of the blueprint's new `AgentRunCreated`; only `AgentTaskUpdated` and `AgentTaskDeleted` are new — cost if wrong: none.*
- *Ruling: `set_scheduled_task_state` returns the updated row and takes `next_run_at: Option<_>` (`None` on pause keeps the schedule); resume passes `CronSchedule::next_after(now)` — cost if wrong: none.*
- *Ruling: a paused task can still be run by hand, and a manual run does not move `next_run_at`/`last_run_at` — cost if wrong: the card's "Last run" ignores manual runs.*
- *Ruling: `POST /agent/tasks/{id}/trigger` answers 200 like `POST /agent/runs`, not the blueprint's 201 — cost if wrong: clients expecting 201.*
- *Ruling: Edit & Resend truncates (user decision 2026-10-31): `POST /ai/conversations/{id}/truncate` deletes the edited message and everything after it, then the new prompt is sent; no `parent_message_id`/branching — cost if wrong: the replaced replies are gone, not kept as a branch.*
- *Ruling: a conversation's first reply sets a heuristic title (`title_from_prompt`, ≤ 50 characters at a word boundary) instead of the blueprint's LLM `ai.generate_title` job — no new job type or provider call; a user title is never overwritten — cost if wrong: titles are plain prompt prefixes.*
- *Ruling: conversation create, rename, auto-title and truncate publish the existing `AiConversationUpdated` rather than a new `AiConversationTitleUpdated` — cost if wrong: none.*
- *Ruling: no `effective_model_name` on `GET /account/ai-config`: `model_name` already resolves to the instance default when the user has none, so only the SPA's hardcoded `gpt-4o-mini` fallback went — cost if wrong: none.*
- *Ruling: web "New Chat" creates an empty conversation (a turn without an id resumes the room's latest one for an hour) and is a no-op while the active thread is empty; deleting a thread is a separate, confirmed button — cost if wrong: none.*

### Rulings (2026-10-31 — Feature blueprints, Phase B: receipt viewer)

- *Ruling: the receipt-key ownership rule (`receipt_key_belongs_to`: caller's own account, `receipts` category) is enforced in `FinanceService` for create and `link_receipt`, so chat, jobs and REST all get it; violations are 400 — a foreign key would otherwise let one account presign another's file — cost if wrong: none.*
- *Ruling: `detach_receipt` and `receipt-url` answer 404 both for another owner's transaction and for one without a receipt — no ownership oracle — cost if wrong: clients cannot tell the two apart.*
- *Ruling: `POST /finance/receipts/upload` decides the type from magic bytes (JPEG/PNG/WebP/PDF, 10 MiB), stores first and OCRs images best-effort; PDFs are stored without OCR; oversize is 400 (no 413 constructor) — a failed OCR must not lose the file — cost if wrong: PDF receipts need manual entry.*
- *Ruling: detaching leaves the stored file for the storage retention sweep; no `ReceiptAttached/Detached` events, `TransactionUpdated` carries the row — cost if wrong: orphan files linger until swept.*
- *Ruling: `/ocr/scan` is unchanged; the OCR call moved into shared `ocr::run_ocr` — cost if wrong: none.*

### Rulings (2026-10-31 — Feature blueprints, Phase B: email receipts)

- *Ruling: PDF receipts are rasterised inside `inference/` (`ocr/pdf.rs`, pure-Rust `hayro`, first 3 pages, longest side ≤ 2000 px, scale ≤ 4×, so a hostile `MediaBox` or page count costs the same as one receipt) and the page texts are joined; the backend only stopped skipping PDFs, the job and `OcrClient` are unchanged; an unreadable or encrypted PDF is a 400 → "could not be decoded" — cost if wrong: scanned-PDF quality depends on the rasteriser, and a new dependency tree in `inference/`.*
- *Ruling: an attachment's type comes from magic bytes (`domain::finance::receipt::sniff_receipt_type`, moved out of `interface/http` so both interfaces share it), never the declared MIME type — cost if wrong: none.*
- *Ruling: an email with any attachment part is a receipt submission; its body is the caption and is never dispatched to a module or the AI, and an empty body is accepted — otherwise a forwarded receipt would start an AI chat — cost if wrong: a command sent with an attachment is not run.*
- *Ruling: parts with a `Content-ID` (images embedded in the HTML body) are ignored silently; at most 5 receipts per message, 10 MiB each, 30 MiB total, so one email cannot fan out into hundreds of OCR jobs — cost if wrong: a sixth receipt in one email needs a resend.*
- *Ruling: job key is `email_receipt:{message_id}:{index}`; a fully duplicate message (IMAP re-fetch after a restart clears `RecentMessages`) stores an orphan object for the retention sweep but queues nothing and sends no second reply — cost if wrong: none.*
- *Ruling: no "Email" origin badge on the web ledger — `source_kind` models only recurring bills and portfolio cash, so a badge needs a new source kind, a migration and an OpenAPI change; the Blueprint 5 paperclip already opens the receipt — cost if wrong: emailed expenses are not visually distinguishable.*
- *Pre-existing, not changed: `ProcessReceiptHandler` parses the OCR amount through `f64` before converting to minor units, against the integer-money rule; it is shared with Matrix and Discord and wants its own fix.*

### Rulings (2026-10-31 — Feature blueprints, Phase B: calendar feed)

- *Ruling: bill UID is `bill-{id}@matrix-bot`, not the spec's `bill-{id}-{due_date}` — the entry carries an `RRULE`, and a UID that changes whenever `next_due_at` advances would leave every past cycle behind as a duplicate — cost if wrong: none.*
- *Ruling: `account_calendar_tokens` is keyed by `account_id` and listed in `ACCOUNT_ID_DISCARDED`, not `OWNED_TABLES` — `OWNED_TABLES` entries carry `owner_id`, and a merge should drop the absorbed account's link rather than move it — cost if wrong: none.*
- *Ruling: mint/revoke are ordinary `AuthUser` routes with no `SystemEvent` (same class as MCP tokens), listed in the step-up test's `ORDINARY` list so that stays deliberate — cost if wrong: a stolen session can mint a link that exposes the agenda, which it could already read through `/todos`.*
- *Ruling: `last_accessed_at` is touched in the resolving statement, at most hourly, instead of the spec's asynchronous update (a detached task is forbidden) — cost if wrong: coarser "last used" timestamp.*
- *Ruling: the token lookup is a hash equality in SQL, not `subtle` constant-time comparison — the token is 256 bits of entropy and only its SHA-256 is compared — cost if wrong: none.*
- *Ruling: the Settings UI lives in the former MCP tab, relabelled "Integrations", because a sixth tab overflows the dialog — cost if wrong: one extra click to find MCP.*
- *Ruling: recurring reminders get an `RRULE`; todos do not (a recurring todo's successor appears as its own row once the current one is completed) — cost if wrong: a recurring todo shows only its next due date.*

### Rulings (2026-10-31 — Feature blueprints, Phase B: audio ingress parity)

- *Ruling: parity with Matrix, not the spec's transcript routing — a caption starting `/note` or `!note` saves a note, anything else runs the AI turn with the user's tools; the spec's prefix-in-transcript and command-prefix matching were not built — cost if wrong: a user who wants a note must say so in the caption.*
- *Ruling: direct chats only (Discord already ignored guilds; Telegram groups are ignored because a voice note cannot mention the bot) — cost if wrong: group voice notes are silently ignored.*
- *Ruling: Matrix keeps its own `attachments.rs` flow (stage indicators make it a refactor with no user value here); only `capture_voice_note` gained a `source_channel` argument — cost if wrong: a small known duplication of the note-vs-turn branch.*
- *Ruling: rate limit reuses `interface::http::rate_limit::InMemoryRateLimiter` (fixed window, 5 per 60 s per account) — cost if wrong: a burst straddling a window boundary allows up to 10.*
- *Ruling: no frontend change and no Settings STT badge — `NoteCard` already shows `source_channel`, and voice notes carry the `voice` tag — cost if wrong: STT health is not visible in Settings.*
- *Ruling: `SttUnavailable`/`TranscriptionFailed` are not domain errors; `process_audio` already turns every `SttServiceError` into a reply — cost if wrong: none.*

### Rulings (2026-10-31 — Feature blueprints, Phase C: note wiki-links)

- *Ruling: migration is `0017_knowledge_note_links.sql` (the spec's 0018 was stale), with a unique index on `(source_note_id, LOWER(target_title))`; `knowledge_note_links` is in `OWNED_TABLES` — cost if wrong: none.*
- *Ruling: links are derived data, rewritten by `NoteService` (`application/knowledge/links.rs::sync_links`) in the same transaction as create, update and append; no new `SystemEvent` — `NoteCreated`/`NoteUpdated` already fire — cost if wrong: SSE listeners cannot tell a link change from another edit.*
- *Ruling: titles resolve case-insensitively within the owner; duplicate titles resolve to the lowest id; a link to the note itself (by id or own title) is dropped; dangling links keep `target_note_id NULL` and resolve when a note is created or renamed into that title (`resolve_dangling`), while renaming a target away re-resolves its inbound links (`re_resolve_stale`) — cost if wrong: with duplicate titles a link may bind to the older note.*
- *Ruling: deleting a target leaves inbound links dangling (`ON DELETE SET NULL`) and is not re-resolved to a same-titled duplicate — cost if wrong: such a link stays dangling until its source is next edited.*
- *Ruling: the parser (`domain/knowledge/links.rs`) is a hand-written line scanner, ignores fenced and inline code, caps at 50 distinct targets and 200-character titles — cost if wrong: exotic Markdown (indented code blocks) still yields links.*
- *Ruling: the graph returns non-archived notes only, newest 500, and edges between returned nodes; links from or to archived notes still exist in the table and show in `/notes/{id}/links` — cost if wrong: an archived note's backlinks panel lists notes the graph hides.*
- *Ruling: no new graph dependency; `frontend/src/modules/knowledge/graphLayout.ts` is a deterministic Fruchterman-Reingold layout drawn as SVG with zoom buttons and a title highlight filter (no pan/drag) — cost if wrong: dense graphs are less explorable than with d3.*
- *Ruling: the editor's links panel and `[[` rendering describe the saved note; opening another note from it replaces the draft without a prompt — cost if wrong: unsaved edits are lost on that click. Follow-up: guard on a dirty draft.*

### Rulings (2026-10-31 — Feature blueprints, Phase C: briefing podcast)

- *Ruling: the briefing is template-built, so the spoken script is built from the same data by `application/briefing/audio_script.rs` (Chinese, like the text), capped at 2,000 characters by `domain::briefing::BriefingAudioScript`; it rides on `BriefingPayload.audio_script` and is not in the REST payload or OpenAPI — cost if wrong: none, the contract is unchanged.*
- *Ruling: only the scheduled `briefing.send` job synthesizes; the on-demand trigger and `!briefing` stay text-only — cost if wrong: no audio for manual runs.*
- *Ruling: audio is fail-open end to end (`interface/jobs/briefing_audio.rs`): no TTS, a TTS error, a storage error or a failed row write each only drop the audio (or the record, deleting the unreferenced object); the text is sent and the day recorded as before — cost if wrong: a silent day without audio gives only a log warning.*
- *Ruling: the spec's "storage sweep" does not exist, so the owner's own daily briefing job deletes that owner's recordings older than 30 days (`BriefingService::prune_audio`); an owner whose briefing is switched off keeps old recordings — cost if wrong: unbounded files for owners who stop briefings; a general sweep would fix it.*
- *Ruling: a retried job (channel deferral) re-synthesizes; `record_audio` returns the replaced key and the job deletes that object — cost if wrong: extra TTS cost on retries.*
- *Ruling: `GET /api/v1/briefing/audio?date=` presigns for 3,600 seconds, returns 404 when there is no recording and re-checks that the key belongs to the caller; the dashboard `BriefingCard` hides itself on 404 and asks for today's date in the user's saved zone — cost if wrong: a briefing sent after midnight in that zone is looked up under the new day only when the job's local date matches.*
- *Ruling: the spec's waveform and archive list are not built (plain `<audio controls>`, speed buttons, download link) — cost if wrong: no past-episode browsing, though the endpoint accepts any date.*

### Rulings (2026-11-01 — Blueprint 9: command palette)

- *Ruling: instant search uses the existing `POST /knowledge/search` (200 ms debounce), not the blueprint's nonexistent `GET /api/v1/search/hybrid` — cost if wrong: none; the endpoint already spans notes, bookmarks, journal and footprints.*
- *Ruling: navigation entries reuse the Sidebar's exported `NAV_GROUPS`; quick actions reuse the existing autofocus jump (`onQuickNavigate`) rather than opening Add modals from outside their modules — cost if wrong: one extra click to submit.*
- *Ruling: the palette arms only when signed in; no unit-test runner was added, the pure matcher is covered by `e2e/command-palette-match.spec.ts` — cost if wrong: none.*

### Rulings (2026-11-01 — review fixes for Blueprints 6, 7 and 9)

- *Ruling: an account merge moves `briefing_audio` rows but not objects, so a moved row's key names the absorbed account; the audio endpoint now trusts the owner-scoped row instead of re-checking the key's account — cost if wrong: none while only server code writes the table.*
- *Ruling: a clashing recording dropped by a merge leaves its object in storage (merge holds no storage handle; a deletion job was judged speculative infrastructure) — cost if wrong: at most one small unreachable object per clashing day in the 30-day window.*
- Ruling: the briefing audio link lives 300 s (was 3600); the SPA's query goes stale after 3 min and refetches on an `<audio>` error.*
- *Ruling: a retried `briefing.send` reuses the day's stored recording instead of calling TTS again, and skips synthesis when there is no room or address; `record_audio` serializes per `(owner, day)` with an advisory lock.*
- *Ruling: `sync_links` and note deletion take a per-owner advisory lock; deleting a note re-points links to another note of the same title; migration 0019 indexes `(owner_id, LOWER(title))`.*
- *Ruling: the note editor asks before switching to another note over unsaved edits (inline banner, not a nested modal, whose Escape would also close the editor); the palette stops Escape propagation for the same reason.*
- *Ruling: graph pan is drag plus focus-to-view; no node cap beyond the server's 500, so the O(n²) layout stays on the main thread — cost if wrong: a ~50 ms first paint at the cap.*

### Rulings (Halo shared objects)

- Ruling: a Halo object message is dropped even if it mentions the bot — its text is generated fallback — cost if wrong: an assignment to the bot gets no answer.
- Ruling: only the two Halo keys that mark generated text (`interactive`, `badge.notify`) hide a message — matching every `one.mbm.halo.` key could silence ordinary messages — cost if wrong: a new kind of Halo notice reaches the AI until its key is added.
- Ruling: an AI turn posts its placeholder only after 5 seconds — a replaced placeholder makes the answer an edited message, which clients label — cost if wrong: a slow turn shows only the typing notice for 5 seconds.
- Ruling: what a Matrix turn creates is recorded against the person's own message, then linked to the reply and the placeholder — a quick answer has no placeholder — cost if wrong: none known.
- Ruling: whole numbers written as `1.0` or `1e2` are accepted — Swift's decoder and JavaScript's `Number.isInteger` both do — cost if wrong: one malformed entry counts here and not in Halo.
- Ruling: content size (16 KiB) is counted on compact JSON, as in Halo web; iOS counts each `/` as two bytes — cost if wrong: an object within a few bytes of the limit reads differently.
- Ruling: only version 1 of a list or ledger is read or indexed — nothing can be said about a format that does not exist yet — cost if wrong: a newer list is not found until the reader supports it, and its room is scanned again.
- Ruling: of two overlapping scans of a room, the one that started last is remembered, whichever ends last — an older scan could otherwise claim to cover a gap it did not see — cost if wrong: one extra scan after an hour.
- Ruling: who is in a room is asked from the server for every answer; the bot's own memory only rules rooms out — somebody who left must not keep reading — cost if wrong: one request per shared room for each question.
- Ruling: a chat with somebody invited is not private, even before they join — they can read along as soon as they do — cost if wrong: an answer covers one room instead of all.
- Ruling: a ledger with an unreadable entry shows no balances, only the entries it has — a wrong sum looks as sure as a right one — cost if wrong: one lost key hides the balances until a new ledger is started.
- Ruling: `get` finds a list only among the 10 newest — reading more would not fit in 20 seconds — cost if wrong: an older list is reported as not found, with the note that there are more.
- Ruling: a web answer about shared lists is limited by its thread's room, not by the room its tools deliver to — only the signed-in user reads it, but a group may read the thread later — cost if wrong: none known.
- Ruling: only the tool result is kept out of the stored conversation; the assistant's reply is stored — a conversation without its answers is of no use — cost if wrong: a list title the assistant repeated stays in the owner's history.
- Ruling: text that is only zero-width spaces is blank, as in Halo on iOS; the web app disagrees — cost if wrong: such an item shows in Halo web and not here.
- Ruling: changing a shared list or ledger publishes no `SystemEvent` — the room's own event is the change, every Halo client gets it, and no web page shows these objects — cost if wrong: a webhook or web view for them needs an event type first.
- Ruling: a list with unreadable changes can be added to, a ledger cannot — a list has no sums to get wrong, and one lost key would otherwise block it for good — cost if wrong: an item is ignored because the list was closed in a change the bot could not read; the answer says it is not certain.
- Ruling: an unread answer to a sent change is looked up in the room before anything is said — a second entry is worse than a late answer — cost if wrong: up to 10 more seconds after 15 s of trying.
- Ruling: undo passes over an entry that somebody already removed, after saying so once — it would otherwise block every older addition for a day — cost if wrong: none known.
- Ruling: the write log's fingerprint is a plain SHA-256 — it only has to match equal requests; somebody with the database can test guesses against it — cost if wrong: a guessed item text is confirmed to them.
- Ruling: shared-list tools are refused in every agent run, scheduled or `!agent run` — the owner approved AI access only when a person asks — cost if wrong: `!agent run` cannot use lists.
- Ruling: an AI tool that changes a shared list repeats only the request, and an unclear name is an error without the candidates — other people's words would taint the turn, and a question must not pass for a success — cost if wrong: one more tool call to show the candidates.
- Ruling: AI tools do not know which of a person's Matrix ids is writing — the turn carries the account only — cost if wrong: somebody with two linked ids in one room is asked who paid.
- Ruling: `!shared done` offers no undo and `!shared undo` passes over ticks — unticking is one tap in Halo, while an addition by the bot can only be removed by the bot or the list's owner — cost if wrong: a wrong tick is corrected by hand.
- Ruling: `POST /briefing/trigger` picks its delivery room once, before the text is written — a default room changed in between could otherwise be a group that receives a private briefing — cost if wrong: none.
- Ruling: `m.mentions` is ignored on replies — it cannot be told apart from the automatic reply mention — cost if wrong: a reply mentioning the bot by display name is missed.
