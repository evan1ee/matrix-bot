# API

The endpoint list and shapes are `backend/openapi.json` (served at `GET /api-docs/openapi.json`). This document holds the contract's conventions and what the schema cannot express.

## Conventions

- Application endpoints live under `/api/v1`. Health probes and the two webhook receivers are mounted at the router root.
- Errors are `ApiError` (`{ "error": "...", "code": 400 }`). `Database` and `External` failures become an opaque 500.
- Payload strings are capped at 500 characters. Never put a `///` comment on a DTO that had none: utoipa copies it into the schema.
- The owner always comes from the authenticated context. New unauthenticated or expensive endpoints get a rate limiter.
- A sensitive route needs `VerifiedUser` **and** an entry in `SENSITIVE` (`interface/http/mod.rs`). That list is hand-written: a route missing from it is never tested.
- REST, OpenAPI, chat commands, MCP and the schema are public contracts; a break is a deliberate decision.

```bash
cargo run --bin generate-openapi && git diff --exit-code backend/openapi.json
npm --prefix frontend run generate-api
```

## Health probes

`/health/live` touches nothing and drives restarts. `/health/ready` checks the database and recent Matrix sync and drives routing. They differ on purpose: a restart cannot fix a downstream outage.

## Events (SSE)

`GET /api/v1/events` sends unnamed messages `{type, payload}`, with `type` the variant name verbatim. Every mutation from every interface publishes one inside its transaction; every variant has a meaningful `owner_id()`, so deletion variants carry it explicitly. A reconnecting client refetches state: the stream has no history.

## Streaming AI chat

`POST /api/v1/ai/chat/stream` is the same turn as `POST /ai/chat`, which stays unchanged because it is a bearer-usable contract.

- Errors before the stream opens are ordinary JSON `ApiError`s. The prompt cap is 4000 **bytes**; at most 2 streaming turns per account (429).
- `started` carries the conversation id and comes first, unless the turn fails before resolving one.
- `segment_retracted` discards the current text segment.
- **A stream can end with neither `done` nor `error`** (shutdown, panic, network, Stop). Treat that as unknown outcome: wait for `AiConversationUpdated` and refetch.
- **Stop is closing the response body**, not an endpoint. It takes effect at the next safe point (see [`llm.md`](llm.md#progress-streaming-and-stopping)), after which history ends with `_(stopped)_`.

## Authentication

Passkeys are the only way to start a browser session; there is no password or JWT, and `bcrypt` only hashes recovery codes. Sign-in is discoverable, so there is no username and no user enumeration. `register/start` writes no row, so an abandoned ceremony leaves nothing.

- Only the SHA-256 of a session token is stored, and timeouts are checked on read.
- CSRF is `SameSite=Strict` plus an `Origin` check on cookie-authenticated mutations; a missing `Origin` is refused, a `Bearer` credential is exempt.
- `VerifiedUser` requires a recent passkey assertion. A recovery-restricted session fails it.
- **Native clients** exchange a Matrix access token at `POST /api/v1/auth/matrix/login`; the backend proves it with `whoami` and returns a bearer session.
- **MCP tokens** (`mb_mcp_`) never satisfy step-up.
- `WEBAUTHN_ORIGIN` is the browsing origin, port included (the Vite dev server differs); `WEBAUTHN_RP_ID` is a bare host. Passkeys registered on localhost never work in production.

### Linking, recovery and the Matrix ceiling

Linking is chat-initiated (`!link` / `/link` in a direct conversation) and claimed on the web with a passkey; see [`architecture.md`](architecture.md#identity-and-linking). Self-signup from a link is only for identities on the deployment's allowlist, and creates the account, passkey and binding in one transaction.

Recovery codes sign you in. `!recover` is fenced because linking needs a passkey and passkey recovery needs only Matrix: it is announced, waits 24 h, any live session can cancel it, and then grants a session restricted for 72 h. Cancelling deliberately needs no step-up.

Matrix cannot prompt for a passkey, so it gets no privileged action (`WEB_ONLY`). `!passkey add` enrolls only an account's **first** passkey, checked both when minting and redeeming the link: otherwise the Matrix account alone could add one and pass step-up, which is the circle the delay closes. `!unlink` is web-only so Matrix cannot disarm the warning channels.

There is no financial export feature; `!export` and `FinancialDataExported` only reserve the name so it is built behind `VerifiedUser`.

## Webhooks

`POST /api/v1/webhooks/:token` takes JSON (`message|text`, `title`, `level|severity`, `room_id`, `format`) or plain text. `/bot<token>/sendMessage` at the root emulates the Telegram Bot API for existing monitoring tools. The token is shown once and stored hashed; 60 requests per minute. `202` means the alert is in the outbox, not yet delivered.

### Telegram update webhook (`POST /api/webhooks/telegram`)

Not in OpenAPI. The secret header is checked in constant time **before** the body is read; neither is logged. `200` once queued, `503` if the queue is full, `404` when Telegram is off or polling.

## Calendar feed

`GET /api/v1/calendar/feed.ics?token=` is read-only iCalendar. Unknown, revoked and missing tokens are one identical 404. UIDs are stable so clients update entries instead of duplicating them; a reminder tied to a todo or bill is left out.

## Notes, import and export

- `expected_content_hash` gives optimistic concurrency (409); omit it for last-writer-wins.
- Export and import need step-up. Import never trusts an `id` across accounts: a foreign id creates a new note. Entry names are labels only.
- Import caps: zip 20 MB, 5,000 entries, 1 MB per entry, 100 MB unpacked (measured from decompressed bytes); export holds at most 10,000 notes.
- Search reports `X-Search-Mode: lexical` when the embedder was unavailable.

## Agent approvals

Approving a held call needs step-up. Cancelling a run does not interrupt an approved call already executing.

## Administration

Admin reads need an admin session with a passkey; writes and secret tests also need step-up. The admin role is granted only by `matrix-bot admin grant <account_id>` or SQL. Secrets are never returned.

## Testing passkeys locally

In `.env` set `WEBAUTHN_RP_ID=localhost` and `WEBAUTHN_ORIGIN` to the origin you browse. In Chrome DevTools → WebAuthn, add a virtual authenticator (ctap2, internal, resident keys and user verification on). To shortcut waits:

```bash
psql "$DATABASE_URL" -c "UPDATE sessions SET last_verified_at = NOW() - INTERVAL '10 minutes';"
psql "$DATABASE_URL" -c "UPDATE recovery_requests SET valid_after = NOW() - INTERVAL '1 minute';"
```

After resetting a dev database, delete the virtual credentials too.
