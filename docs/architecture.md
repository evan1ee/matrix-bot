# Architecture

Why the system is shaped the way it is. The code is the specification: this document records only what reading it would not tell you. Rules are in [`AGENTS.md`](../AGENTS.md); the layer rules are enforced by `backend/tests/architecture.rs`; settled choices are in [`superpowers/HANDOFF.md`](superpowers/HANDOFF.md).

## One capability, many interfaces

A modular monolith. Every business capability is implemented once, in `application/` over `domain/`, and chat, REST, MCP, AI tools and the web UI all call it. If two interfaces disagree about a capability, one of them holds business logic that belongs in the service.

`AppServices` is built once per process by a composition root and passed to adapters. No adapter constructs a service.

## Single process

`app::run` starts the API server, each configured chat adapter, the job runtime and the events runtime.

- **Order.** The API listener is bound before anything else starts, so a bind failure stops boot instead of leaving a bot with no health probes. The job runtime starts only when nothing fallible remains: an orphaned runtime would leave claimed jobs locked until the reaper found them.
- **Supervision.** Any front door or runtime that ends before shutdown was requested stops the process; the orchestrator restarts it.
- **Shutdown** is one `CancellationToken` tree bounded by `SHUTDOWN_GRACE`. SSE responses never end on their own, so they end on the same token. Every long Matrix await sits inside a `select!` against it, because awaiting the sync loop in a branch body once made Ctrl-C unreachable. Tasks still running at the deadline are aborted, not detached, so drop guards run. The runtime is dropped with `shutdown_background()` because an ordinary drop waits without limit for blocking work. The job runtime stops first: releasing jobs needs the pool.
- **Sync health** is recorded from `sync_with_callback`, the only hook that fires once per completed response. With Matrix unconfigured it is marked disabled, so readiness passes without changing the `/health/ready` contract.

## Events and the outbox

Every `SystemEvent` is stored before anything reads it. A service writes its state change and calls `outbox::publish(&mut tx, …)` in the same transaction: an event cannot exist without its change, and a rollback leaves neither. Only `application/` publishes. A cross-service follow-up commits its own events separately.

- **Hub.** Subscriptions are keyed by the authenticating account, so ownership is structural. A full subscriber is dropped, never awaited.
- **Replay.** Event ids commit out of order, and a NOTIFY sent while the listener was down is gone. After every reconnect (including the silent ones sqlx performs, hence `try_recv`) the listener replays a window below the last seen id. Duplicates are harmless: the frontend treats each event as a cache invalidation.
- **Delivery** is leased: a claim moves `available_at` ahead, so a crashed claim reappears by itself. The send timeout is shorter than the lease and every mark is fenced by the claimed `attempts`, so a claim that outlived its lease changes nothing.
- **Idempotency.** The Matrix transaction id is `outbox-<delivery id>`, so a resend is deduplicated by the homeserver within one crypto-store lifetime; across a store reset delivery is at least once.
- **Outage.** With no adapter connected the dispatcher claims nothing, so an outage burns no attempts. A pending delivery is never purged.
- **Never joins.** An alert may reach a room the bot is already in but must never make it join one.

## Background jobs

Reminders, briefings and portfolio work are durable PostgreSQL jobs, not loops owned by a Matrix sync session: they survive restarts, retries are bounded and visible, and a tick that runs twice enqueues once. Webhook delivery is not a job; it goes through the outbox.

- **Delivery is at least once.** A crash between send and commit repeats a message. The dedupe key stops double enqueues, and every handler re-checks current state before acting. The subject account comes from the job row, never the payload. A reminder whose job ended `failed` without being marked is marked by the next `enqueue_due`, or the dedupe key would block it forever.
- **Leadership.** The scheduler holds an advisory lock on a connection detached from the pool: a session lock returned to the pool would stay held by the next borrower.
- **Errors.** `Unavailable` waits without spending an attempt, so a channel outage delays deliveries and never fails them. A target on a channel this deployment has not configured falls back to `web` instead of deferring forever.
- **Price alerts** are marked triggered per owner only when that owner is reachable, so a partial outage does not burn a one-shot alert.

## Chat channels

`ChannelAdapter` is the one trait-object boundary (four real implementations). Each transport crate is confined to its adapter's directory by architecture tests, and `llm/` and `application/` import no channel SDK.

A conversation address has two spellings: the storage form in `room_id` columns (`web`, a bare Matrix room id, `discord:<id>` …) so rows written before other channels needed no rewrite, and the destination form on outbox deliveries, always `<channel>:<id>`, so a sink routes on the prefix.

- **Pipeline order matters.** `link` is answered before identity resolution, or resolving would provision an empty account for the identity being linked and turn every first link into a merge.
- **Provisioning.** Matrix auto-provisions an unknown sender so the bot works without web signup. Other channels do not: an unlinked identity gets only `start`, `help` and `link`.
- **Module order matters.** TTS registers before the AI module's direct-message catch-all.
- **Privacy.** A private reply is never posted publicly: Discord defers guild commands ephemeral, Telegram refuses in groups, and `link` is refused outside a direct conversation everywhere.
- **Telegram** webhook requests are checked by secret before the body is read; neither is logged.
- **Email** that lacks a DMARC pass is dropped silently, because a bounce would be backscatter.
- **Reactions** on an untracked message match a todo or reminder by text only for the bot's own messages, and only when exactly one item matches.
- A message carrying a Halo interactive object is never dispatched: its text is fallback for other clients.

### Identity and linking

Linking proves two things separately: the direct conversation that asked proves ownership of the chat identity, and the passkey session that claims proves ownership of the account. A claim binds, or merges and then binds, in one row-locked transaction; a failure leaves the token usable and nothing changed. A claimed account's identity is never taken. Unlinking keeps all data and refuses to remove the last way into an account with no passkey.

## Matrix session and crypto store

`data/matrix_session.json` and `data/bot_store/` are one unit, reused only when session restore and a live `whoami` both succeed. Otherwise the store is archived, not deleted (it may hold the only copy of room keys that never reached backup), and the bot logs in fresh.

Never keep the crypto store across a fresh login: its Olm account belongs to the dead device, and every message then shows as "Encrypted by an unknown or deleted device". Never pin a device ID: reusing one rotated its keys under the same ID on every restore failure, and peers kept encrypting to the old keys with nothing to tell them to rebuild. A fresh device ID is the well-tested "new device, verify me" path; the old device is then deleted.

## Verification

A session is *Verified* only when the account's self-signing key has signed the device on the homeserver. A password login mints unsigned keys, so signing must follow. `MATRIX_RECOVERY_KEY` unlocks two separate things: cross-signing (verification) and the megolm backup (history).

- Self-verification runs on every boot, outside the recovery success branch: a restored store already holds the signing key.
- **Never treat `recover()` returning `Ok` as verified.** On a fresh login the device keys may still be uploading, and signing silently finds nothing to do.
- Success is `Device::verify()` returning `Ok`. A local re-read stays false for a while after upload, so the bot re-signs on most boots; that is intended.
- These were measured on matrix-sdk 0.7 and not reconfirmed on 0.18; see the [cutover runbook](superpowers/runbooks/postgres-foundation-cutover.md).
- The bot also asks allowlisted users to verify it, because a client that refuses unverified sessions would block the `!verify` that starts the flow. `data/verified_users.json` is the only durable record of a completed SAS; `UserIdentity::is_verified()` reports only our signature over them.

## Accounts

`accounts` is the only thing that owns a row, and `owner_id` holds an `accounts.id` and nothing else. Ownership is carried, never derived: an earlier design derived it from the MXID or web username, so one person using both saw two datasets. If you find yourself computing an owner from a subject, that is the bug.

An unknown MXID gets an unclaimed account: real data, no credential. `UNIQUE (platform, platform_user_id)` enforces one chat identity per account in the schema, so concurrent links cannot race it. A merge rewrites exactly the tables in `OWNED_TABLES`; a missing table is a silent data leak. Sessions do not follow a merge.

`AccountService` is the only writer of `security_events`, so a handler and a service cannot audit twice.

## Settings and time

A user has no settings row until they change something; the default is a domain rule. `get_or_default` swallows database errors: a settings lookup must never be why a reply is lost. Values are validated on write, because an unknown zone would silently render as UTC forever after. In the web UI every instant is formatted in the saved zone explicitly, and naive picker input applies the offset twice so a daylight-saving boundary cannot shift it.

## Voice replies (`!say`)

Output is Ogg Opus, because that makes a client draw a voice bubble rather than a file card. Duration comes from the container when a provider sends no header. A saved voice is validated only for shape: the bot cannot know a provider's voices, and `"0"` is a real one, hence `Option`. Kokoro loads once (hundreds of megabytes); the small STT model is rebuilt per call.

`inference/` is a separate crate so the bot needs neither `cmake` (vendored libopus) nor any sherpa library.

## External services

Every inference call degrades one feature only; the bot boots without them. STT asks for `response_format=json`, the one format every compatible model accepts, so duration usually comes from the Matrix event. The inference server downloads models in the background and answers 503 per route until ready. Wire formats both crates use are fixtures in `contracts/`, because the types are separate by design.

## Object storage and media decoupling

Binary media lives in object storage and PostgreSQL keeps the key. `StorageKey` is a validated value (`accounts/{account_id}/{category}/{uuid}.{ext}`), so traversal is rejected before any driver sees it. Downloads need a session matching the account prefix or an unexpired signature.

## Money, portfolio and budgets

Money and quantities are integer minor units; portfolio arithmetic is `i128` because a large quantity times a large price approaches `i64`. Currencies are never summed without a rate. Cash is a hard precondition for buying (check, debit and holding write in one transaction) and never for selling, which credits gross proceeds. A budget alert's idempotency key is the unique (budget, month, threshold) row, inserted inside the expense's own transaction.

## Runtime configuration and secrets

Only settings that hot-reload are in `SettingRegistry`; restart-bound parameters stay in `.env`, so the admin UI never shows a setting that does nothing. Precedence is user config > runtime snapshot > environment > default. Without `SECRETS_ENCRYPTION_KEY` secret operations fail closed and everything else works. Secrets are bound to `{provider}:{name}:{key_version}` as AAD and are never returned, only masked. Admin is granted only by CLI or SQL, never by registration.

## Open decisions

Proposed, not accepted:

- **AI conversations belong to `LlmService`.** `llm/turn.rs` calls the LLM repository directly, so config precedence and history rules can drift.
- **Net worth belongs in a service over a pure domain function.** `read_models/net_worth.rs` fetches FX rates over HTTP from inside a PostgreSQL read model, and its test reaches the network.
- `llm/retrospective.rs` also reads repositories directly, skipping whatever rules the services apply.
