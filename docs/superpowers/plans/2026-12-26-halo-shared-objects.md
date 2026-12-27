# Halo shared lists and expenses: implementation plan

Execute task by task, in order. Each task starts with a failing test and ends with one commit. Checkboxes track progress.

**Spec:** [`specs/2026-12-26-halo-shared-objects.md`](../specs/2026-12-26-halo-shared-objects.md) (Approved 2026-12-26). Where this plan and the spec differ, the rulings below win and the spec already says the same.

**Goal:** fix two Halo message faults, then let the bot read, and later add to, the shared lists and ledgers people keep in Halo rooms.

**Shape:** the room's events are the only source of truth. Pure rules live in `domain/shared_objects`. `application/shared_objects` decides who may see what and talks to Matrix through one port, implemented in `interface/channels/matrix/halo/`. PostgreSQL holds event ids and a write log, never list or ledger contents.

## Slices

Each slice is one branch that can ship without the next.

| Slice | Branch | Tasks | Ships |
|---|---|---|---|
| 1 | `fix/halo-messages` | 1–3 | Badge notices ignored; quick AI answers arrive unedited |
| 2a | `feat/halo-shared-rules` | 4–7 | Rules proven against Halo's cases; nothing visible |
| 2b | `feat/halo-shared-rules` | 8–13 | `!shared`, `!shared show`, AI read tools |
| 3 | `feat/halo-shared-rules` | 14–18 | Adding, ticking, expenses, undo |
| 4 | `feat/halo-shared-briefing` | 19 | Assigned items in the morning briefing |

## Constraints for every task

- Work in a separate worktree. Never touch the main checkout's `.env` or `data/`, never run the bot binary (only `cargo run --bin generate-openapi`), never contact a homeserver or LLM provider from a test.
- Halo is a separate, proprietary repository: read it for behaviour, copy only its conformance file.
- Money is `i64` minor units. No floating point.
- Nothing logs a title, item, description, amount or display name. Room id, root id, operation, outcome and duration are fine.
- All output with someone else's text goes through `html_escape()`.
- Every Matrix call has a timeout and a page or event limit.
- No production file over 500 lines. No `#[allow]` without a reason.
- New SQL uses compile-checked macros; run `cargo sqlx prepare` and commit `.sqlx/` with it.
- Conventional Commits ending with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`. No push, merge or PR without the owner's word.

**Gate** (run at the end of every slice, results go in the report): the commands in `AGENTS.md` §8, including the live PostgreSQL tests. `backend/openapi.json` must not change in any slice, and no frontend file changes.

## Rulings made while planning

Copy these to `HANDOFF.md` with the slice that implements them.

- Ruling: shared-object tools are refused in every agent run, scheduled or `!agent run` — a user goal has no tool whitelist (`tool_policy` returns `None`), so the spec's "not on any allowlist" did not cover it, and the owner approved AI access only when asked — cost if wrong: `!agent run` cannot use lists.
- Ruling: what the audience of an answer is follows **both** the turn's room and the stored conversation's room, and the narrower one wins — a web turn can continue a conversation that belongs to a group, whose history a later group turn sends to the model — cost if wrong: a web user must start a new thread to see everything.
- Ruling: the result of a shared read tool is not stored in the AI history; a fixed placeholder is — `add_tool_message` stores every tool result, which would copy other people's texts into PostgreSQL. The assistant's own answer is stored like any other — cost if wrong: the web thread shows no detail for that step.
- Ruling: whether a Matrix chat is private is checked live by the port (exactly the bot and one linked id joined), not taken from the caller's `is_direct` — one rule for chat, web and briefing — cost if wrong: one more member lookup per request.
- Ruling: `message_ref()` of a text turn is the person's own message id, not the placeholder's — a quick answer has no placeholder, and reaction targets recorded under a missing id would be lost — cost if wrong: none; targets are copied to the reply and the placeholder.
- Ruling: whole numbers written as `1.0` or `1e2` are accepted — measured: Swift's decoder accepts both, and JavaScript's `Number.isInteger` does too — cost if wrong: one malformed entry counts here and not in Halo.
- Ruling: content size is counted on compact JSON, as Halo web does; iOS counts each `/` as two bytes — cost if wrong: an object within a few bytes of 16 KiB reads differently.
- Ruling: text that is only zero-width spaces is blank when reading (as on iOS); when writing, text that either Halo client calls blank is refused — cost if wrong: none in practice.
- Ruling: currencies are refused by an explicit list of the 32 where Apple's decimals differ from `exponent_for`, pinned by a fixture — cost if wrong: a new difference in a later iOS version goes unnoticed until the fixture is measured again.

## Settled SDK questions (spec §11)

- **Paging:** pass `Relations::next_batch_token` back as `RelationsOptions::from`; no token means the last page. The SDK's own thread paginator (`paginators/thread.rs`) does this. Its doc comment naming `prev_batch_token` is misleading.
- **Changed identities:** `subscribe_to_identity_status_changes()` builds its state from the room's members and yields existing violations before its first await. Pin the stream and poll once with `next().now_or_never()`: `None` means there are none. Task 10 pins this with a test.

## Look here first in review

1. A person who left a room, or was never in it, gets the same answer as for an unknown list. (Tasks 9, 10)
2. A web thread that belongs to a group cannot show another room's list. (Task 13)
3. One undecryptable entry hides balances and settle-up. (Task 9)
4. The server accepts an expense but the response is lost: one entry, one success message. (Task 15)
5. "$20" typed for a EUR ledger is refused. `money::parse_amount` strips the symbol silently. (Task 14)
6. A placeholder and an answer racing at the 5-second mark never both appear as new messages. (Task 2)

---

## Slice 1: Halo message fixes

### Task 1: Ignore badge notices

**Files:** `interface/channels/matrix/inbound.rs`; new `contracts/channels/matrix_halo_badge_notice.json`.

- [x] Fixture: an `m.text` event with `m.mentions` and `"one.mbm.halo.badge.notify": {"award": …}`, without the interactive key. Use made-up ids.
- [x] Failing tests: the fixture is a Halo object; an ordinary message with `"one.mbm.halo.theme": {}` is not.
- [x] Replace `HALO_INTERACTIVE_KEY` in `is_halo_object` with a two-entry `HALO_OBJECT_KEYS`.
- [x] Commit `fix: ignore Halo badge notices`.

### Task 2: Post the placeholder only for slow answers

**Files:** split `interface/channels/matrix/stage.rs` (477 lines) into `stage/{mod,typing,task}.rs`; `inbound.rs`.

One task owns the message, so "placeholder then edit" and "single message" cannot both happen, and no lock is held across an await.

```rust
/// How long an answer may take before the placeholder is posted.
pub const PLACEHOLDER_DELAY: Duration = Duration::from_secs(5);

/// Sends new messages and edits. `Room` in production, a recorder in tests.
#[async_trait]
pub(crate) trait StageSink: Send + Sync + 'static {
    async fn post(&self, text: &StageText) -> Option<OwnedEventId>;
    async fn edit(&self, target: &EventId, text: &StageText) -> Option<OwnedEventId>;
}

pub struct Finished { pub sent: Option<OwnedEventId>, pub placeholder: Option<OwnedEventId> }

impl StageIndicator {
    /// `asked_in` is the person's message; reaction targets are recorded against it.
    pub fn start_after(room: &Room, asked_in: &EventId, delay: Duration, plain: &str, html: &str) -> Self;
    pub fn start(room: &Room, asked_in: &EventId, plain: &str, html: &str) -> Self; // posts at once
    pub async fn finish_with_reply(self, plain: &str, html: &str) -> Finished;
}
```

The task selects over: finish (a `oneshot`), the delay (only while nothing is posted), and a `watch` holding the latest progress text (edits only once posted). A finish that arrives while the placeholder is being posted waits for that send, then edits. Dropping the indicator ends the task.

- [x] Failing tests with `tokio::time::pause()` and the recorder: a turn finishing after 2 s gives one post and no edit; after 20 s, one post and a final edit; progress during the first 5 s posts nothing, and the placeholder then shows the newest progress; a finish during a slow placeholder send gives exactly one post; an error before 5 s is one new message; a dropped indicator posts nothing later; a failed placeholder send still delivers the answer as a new message.
- [x] Implement; `handle_text` uses `start_after(…, PLACEHOLDER_DELAY, …)`. Attachments keep `start`.
- [x] Keep the existing throttler tests passing: streaming still edits at most every 800 ms.
- [x] Commit `fix: send quick AI answers as one message`.

### Task 3: Keep reactions working without a placeholder

**Files:** `stage/mod.rs`, `inbound.rs`, `reaction_targets.rs`.

Today a todo created by an AI turn is recorded under the placeholder's id and copied from there to the reply. Without a placeholder it would be recorded nowhere, and a ✅ on the answer would do nothing.

- [x] Failing test (database): targets recorded under the person's event id are found from the reply id, with and without a placeholder.
- [x] The reporter from `handle_text` carries the person's event id and returns it from `message_ref()`. `link_turn_targets` copies from the person's event to the reply and the placeholder, and still copies a target recorded on the reply back to the person's event.
- [x] Tests for `!todo` (target recorded on the reply) and attachments stay green unchanged.
- [x] Committed together with Task 2: on its own, Task 2 would have broken reactions. Run the gate. Update `HANDOFF.md`.

---

## Slice 2a: The rules

### Task 4: Fixtures, people and texts

**Files:** new `contracts/halo/interactive_v1.json` (exact copy) and `contracts/halo/README.md` (source path, Halo commit, how to refresh); new `domain/shared_objects/{mod,text}.rs`; `backend/Cargo.toml`; `AGENTS.md` §3.1.

- [x] Add `unicode-segmentation = "1"` (already locked at 1.13.3) and add it to the domain allowlist sentence in `AGENTS.md`.
- [x] `Person`: validated Matrix id. Starts with `@`, at most 255 bytes, no whitespace, and text on both sides of the first `:`. `Ord` is by bytes. `PlatformUserId` is not reused because it accepts more than Halo does.
- [x] `is_readable_text(&str)`: not blank, at most 200 graphemes, kept as written. `is_entry_id`: 1–16 of `[a-z0-9]`. `is_due_date`: `YYYY-MM-DD`, digits only, month 1–12, day 1–31, so `2027-02-31` is valid as in Halo.
- [x] Tests: 200 and 201 family emoji, a zero-width-space text, `2027--01-01`, `+027-01-01`.
- [x] Commit `feat: add shared object text and id rules`.

### Task 5: List rules

**Files:** new `domain/shared_objects/{operation,list}.rs`.

```rust
pub struct Operation<A> {
    pub event_id: String, pub sender: Person, pub timestamp: i64, pub op_id: String,
    /// False when the sender can't be proven or the event is redacted.
    pub counts: bool,
    /// None when Halo could not read it. It still uses up its `op_id`.
    pub action: Option<A>,
}
/// Drops what does not count, sorts by (timestamp, event id), keeps the first of each `op_id`.
pub fn in_order<A>(ops: Vec<Operation<A>>) -> Vec<Operation<A>>;

pub enum ListAction { Add(NewItem), Check { item: String, checked: bool }, Edit {…}, Remove {…}, Assign {…}, Due {…}, Close, Reopen }
pub fn reduce_list(root: ListRoot, creator: Person, ops: Vec<Operation<ListAction>>) -> ListState;
/// Whether Halo would accept `action`. Ticking a ticked item is accepted, so the
/// write path must look for that itself before sending.
pub fn check_list(state: &ListState, sender: &Person, action: &ListAction) -> Result<(), ListRefusal>;
```

`reduce_list` applies an action only if `check_list` allows it, so reading and writing share one rule.

- [x] Tests before code: the order of filter, sort and de-duplication (an unproven copy of an `op_id` must not displace the real one); a removed item's id cannot return; the 101st item; who may edit, remove, assign and re-date; assigning yourself and giving back your own; a closed list ignores item changes; only the creator closes and reopens; repeating a check still records who checked it, as in Halo.
- [x] Commit `feat: add shared list rules`.

### Task 6: Ledger rules

**Files:** new `domain/shared_objects/{ledger,balance}.rs`.

```rust
pub enum Split { Equal(Vec<Person>), Amounts(BTreeMap<Person, i64>) }
pub fn shares(amount_minor: i64, split: &Split) -> Option<BTreeMap<Person, i64>>;
pub fn settle_up(balances: &BTreeMap<Person, i64>) -> Vec<Transfer>;
pub fn reduce_ledger(root: LedgerRoot, creator: Person, ops: Vec<Operation<LedgerAction>>) -> LedgerState;
pub fn check_ledger(state: &LedgerState, sender: &Person, action: &LedgerAction) -> Result<(), LedgerRefusal>;
```

- [x] Tests before code: remainder by id order; shares that do not add up; 0 and 51 people; a duplicate member; amounts 0, 10^12 and 10^12 + 1; expense and settlement ids are separate; an id is used once even after a void; a void by a third person; a void twice; a settlement by someone not involved; the 501st entry; balances always sum to zero; settle-up ties.
- [x] Commit `feat: add shared ledger rules`.

### Task 7: Read Halo's format, and prove it

**Files:** new `interface/channels/matrix/halo/{mod,wire,conformance}.rs` (`conformance` is test-only); `is_halo_object` and its keys move here.

```rust
pub struct RawEvent<'a> { pub event_id: &'a str, pub event_type: &'a str, pub sender: &'a str,
    pub timestamp: i64, pub content: &'a serde_json::Value, pub redacted: bool, pub counts: bool }
pub enum Decoded { ListRoot(ListRoot), LedgerRoot(LedgerRoot),
    ListOperation { root: String, operation: Operation<ListAction> },
    LedgerOperation { root: String, operation: Operation<LedgerAction> } }
pub fn decode(event: &RawEvent<'_>) -> Option<Decoded>;
/// The object `root` created, after what `events` did to it. `SharedObject` is a domain type.
pub fn read_object(root: &RawEvent<'_>, events: &[RawEvent<'_>]) -> Option<SharedObject>;
/// The kind only, for the index. Never needs a trusted sender.
pub fn root_kind(event_json: &str) -> Option<ObjectKind>;
```

Header rules, from `InteractiveCodec`: content at most 16 KiB; never an `m.replace`; `v` a whole number of at least 1; `op` or `op_id` of the wrong type makes the event malformed, `null` means absent; a root has no `op`, no `m.reference` and `msgtype` `m.text` or `m.notice`; a reference to something that is no event id counts as no reference; an operation needs `op` and an `op_id` of 1–64 graphemes. Numbers, booleans and strings are never converted into each other.

- [x] `conformance.rs` runs the file through `decode` and the reducers and compares title, mode, closed, items, entries, balances and transfers. Kinds outside this project (`wheel`, `card`, `dice`, `coinNotice`) are asserted to give **no** list or ledger. The test fails if the file holds a case it neither compares nor expects to give nothing.
- [x] A void names its entry under either key (`expense` or `settlement`); the operation says which kind it is. The file has a case for this.
- [x] Extra tests for what the file lacks: `amount_minor: 90.0` counts, `true` does not.
- [x] Repeat Halo's general format rules with a list and a ledger: its file mostly tests them with dice, which give nothing here whether the rule works or not.
- [x] Commit `feat: read Halo lists and ledgers`. Run the gate.

---

## Slice 2b: Reading

### Task 8: Index tables

**Files:** `backend/migrations/NNNN_shared_objects.sql` (`0020`); new `infrastructure/postgres/repositories/shared_objects.rs`; new `domain/shared_objects/index.rs` (`IndexedRoot`, `ScanState::needs_scan`); `docs/database.md`.

```sql
CREATE TABLE shared_objects (
    room_id       TEXT   NOT NULL,
    root_event_id TEXT   NOT NULL,
    kind          TEXT   NOT NULL CHECK (kind IN ('list', 'ledger')),
    created_ts    BIGINT NOT NULL,
    PRIMARY KEY (room_id, root_event_id)
);
CREATE INDEX idx_shared_objects_recent ON shared_objects (room_id, created_ts DESC);

CREATE TABLE shared_object_rooms (
    room_id    TEXT PRIMARY KEY,
    scanned_at TIMESTAMPTZ,              -- when the last scan started
    complete   BOOLEAN NOT NULL DEFAULT FALSE,
    gap_at     TIMESTAMPTZ               -- when messages were last missed
);
```

A room needs a scan if it was never scanned, if `gap_at >= scanned_at`, or if the last scan was incomplete and over an hour old. Storing the scan's *start* means a gap that opens during a scan is not lost. Neither table has an owner column: they describe rooms, so `OWNED_TABLES` does not apply.

- [x] Repository: `record_root`, `roots(rooms, limit)`, `forget_root`, `forget_room`, `scan_state`, `finish_scan`, `mark_gap`. Tests include recording a root twice and a gap during a scan.
- [x] Commit `feat: index shared objects by room`.

### Task 9: Service, audience and port

**Files:** new `application/shared_objects/{mod,port,audience,read,matching}.rs`; `application/mod.rs`.

```rust
/// Where an answer will be seen. The default shows nothing.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub enum Audience { #[default] Nobody, Private, MatrixRoom(String) }
impl Audience {
    /// `web` and `mcp` are private; `!…` is a Matrix room; other channels are private only when `direct`.
    pub fn of(storage_room: &str, direct: bool) -> Self;
    /// Nobody wins; a room beats private; two different rooms give nobody.
    pub fn narrowest(self, other: Self) -> Self;
}

#[async_trait]
pub trait SharedRoomPort: Send + Sync {
    /// Rooms the bot and at least one of `people` are joined to now.
    async fn shared_rooms(&self, people: &[Person]) -> Result<Vec<SharedRoom>, PortError>;
    /// One room under the same rule. `only_us` is true for exactly the bot and one of `people`.
    async fn shared_room(&self, room: &str, people: &[Person]) -> Result<Option<SharedRoom>, PortError>;
    async fn scan(&self, room: &str) -> Result<RootScan, PortError>;
    async fn read(&self, room: &str, root: &str) -> Result<ObjectEvents, PortError>;
    async fn members(&self, room: &str) -> Result<Vec<Member>, PortError>;
}

pub enum LedgerReading { Complete(LedgerState), Partial { title: String, currency: String, entries: Vec<Entry> } }
```

`Partial` has no balances, so no interface can show them by accident.

- [x] `SharedObjectService::{overview, find}` take the account and an `Audience`. `AppServices::with_shared_rooms(Arc<dyn SharedRoomPort>)`, default `NoSharedRooms`, which answers "Matrix is not connected".
- [x] Limits: 10 newest objects, 4 at a time, 20 s in total. Whatever was cut off is part of the result, so every interface must say it.
- [x] Matching: case-insensitive whole name, then a unique start, then a unique part. Several matches return the candidates.
- [x] Tests with a fake port: every row of spec §7; a person who left gets the unknown-name answer; two rooms in one audience give nothing; a private chat of the bot with someone else is not private for this account; one undecryptable entry gives `Partial`; a root nobody can prove is listed without content; a redacted root leaves the index; the time limit returns what was read, with a notice.
- [x] Commit `feat: add the shared object service`.

### Task 10: Reading from Matrix

**Files:** new `interface/channels/matrix/halo/{port,trust}.rs`; `interface/channels/matrix/rooms.rs` (share `is_joined_member`); `backend/Cargo.toml` dev-dependency `matrix-sdk` with `testing`.

- [x] `trust.rs`: a pure function from (encryption info, room encryption state, senders in violation) to `counts`. One test per row of spec §6.3, plus "unknown encryption state".
- [x] `read`: `Room::event` for the root, then `Room::relations` with `IncludeRelations::RelationsOfType(Reference)`, `limit` 100, at most 20 pages, following `next_batch_token`. Count undecryptable events. Ask the server afresh for member state rather than trusting a cached join.
- [x] `scan`: `Room::messages` backwards, at most 2,000 events or 15 s. Any undecryptable event makes the scan incomplete.
- [x] Tests with `MatrixMockServer`, all on localhost: two pages are joined; the page limit marks the object incomplete; a left member is not a member; an existing pin violation is seen by the one-time poll and a clean room does not block; a disconnected `MatrixHandle` gives `PortError::NotConnected`.
- [x] If `testing` cannot build next to the release features, stop and report. Do not test against a real server.
- [x] Commit `feat: read shared objects from Matrix`.

### Task 11: Fill the index and wire it up

**Files:** `handler.rs`, `sync_loop.rs`, `app.rs`; `docs/architecture.md`.

- [x] In the message handler, before dispatch, record a root found by `root_kind` for `m.text` and `m.notice`. A database error is logged and never stops the message.
- [x] Mark a gap when a sync response's timeline for a joined room is `limited`, and when an event arrives still encrypted (its key may come later). Forget a room when the bot leaves it.
- [x] In `app.rs`, create `BotHandles` before `AppServices` and pass the Matrix port through `with_shared_rooms`. The command-line and stdio MCP modes in `main.rs` keep the default.
- [x] Tests: a root is recorded without a reply; a badge notice is not recorded; a limited timeline marks only its own room.
- [x] Commit `feat: index shared objects as they arrive`.

### Task 12: `!shared`

**Files:** new `interface/chat/shared.rs`; `interface/channels/matrix/modules.rs` (before TTS and the AI; the count test becomes 21); `README.md` command list.

- [x] `!shared` and `!shared show <name>`, at most 500 characters. Audience: `Audience::of(&ctx.room_key(), ctx.is_direct)`.
- [x] Every notice from the service is printed: incomplete, older ones may be missing, more not shown, cannot be verified. For an unsupported currency, entries show without amounts.
- [x] Tests: HTML in a title is escaped; a partial ledger says why there are no balances; `!shared` never builds an LLM request.
- [x] Commit `feat: show shared lists and ledgers in chat`.

### Task 13: AI read tools

**Files:** new `llm/tools/shared.rs`; `definitions.rs`, `executor.rs`, `tools/mod.rs`, `guard.rs`, `context.rs`, `turn.rs`, `tool_round.rs`, `prompt.rs`; `llm/agent/{sandbox,engine}.rs`; `interface/mcp/adapter.rs`; `interface/http/{ai,ai_stream/mod}.rs`; `interface/chat/{llm,voice,ocr}`; `application/rooms`; `docs/llm.md`.

"Only when asked" is enforced in code where it can be: no background run, briefing text or system prompt ever feeds shared content to the model. Within a chat turn the model chooses its tools, so there the rule is an instruction, and every read is logged by tool name and room id for checking.

- [x] `executor::execute` gains an `&Audience`. MCP passes `Private`; the agent engine passes `Nobody`; a chat turn passes the narrower of its own room and the stored conversation's room.
- [x] `LlmTurnContext` gains `is_direct` (default `false`) with a builder. Chat, voice and OCR set it from the message. For web turns, a room counts as direct only if it is one of the account's own destinations (`RoomService::non_matrix_destinations`).
- [x] `list_shared_objects` and `get_shared_object(name)`. The descriptions say: use only when the person asks about a list or expenses shared with others; never look on your own initiative; "my todo" and "remind me" are personal; ask if unclear. One matching line goes in the system prompt.
- [x] Both join `OUTSIDE_CONTENT_TOOLS`. `turn.rs` stores `{"shared_content":"not stored"}` instead of their result.
- [x] `sandbox::CHAT_ONLY_TOOLS`: removed from the definitions an agent run sees, and refused by `is_tool_allowed` even with no whitelist.
- [x] Tests: a user goal can neither see nor call them; a web turn on a group's thread sees only that group; a turn with no flag set sees nothing outside Matrix; the stored history holds no list text; a sensitive tool after a read needs confirmation; the tool count goes from 61 to 63.
- [x] Commit `feat: let the assistant read shared lists when asked`. Update `HANDOFF.md`.
- [x] Run the gate.

**Built differently (Tasks 9 to 13)**

- The port returns a decoded `ObjectReading`, not raw events: the application layer may not parse Halo's JSON.
- `shared_room` returns the members with the room, so there is no separate `members()` call.
- `scan` takes the time it may use. All rooms of one answer share 12 s of the 20 s, so reading the known objects always gets its turn.
- `domain/shared_objects/currency.rs` and its fixture came forward from Task 14, because showing an amount needs them.
- The index is told about gaps and left rooms from the sync response, not from an event handler: it holds every room of a sync at once.
- `!shared` stops at about 12 kB of HTML and says how much is left out: a full list or ledger does not fit in one Matrix event.
- A web turn's audience is the thread's room alone. The web app names the private chat as the room even for a group's thread, so "the narrower of both" would have shown nothing there.
- `ocr::process_image` takes `is_direct` but has no caller today: a photo goes through the receipt importer.

---

## Slice 3: Adding

### Task 14: Amounts and people

**Files:** `application/shared_objects/people.rs` (exists, for names); an amount parser next to it. `domain/shared_objects/currency.rs` and `contracts/halo/currency_decimals.json` exist since Task 9.

- [x] (Task 9) Fixture: currency code to Apple's decimals, measured on macOS with `NumberFormatter` over `Locale.Currency.isoCurrencies`; the script goes in `contracts/halo/README.md`.
- [x] (Task 9) `decimals(code) -> Option<u32>`: `None` for `ADP AFN ALL BYR CLF COP ESP HUF IDR IQD IRR ITL KPW LAK LBP LUF MGA MGF MMK MRO PKR RSD SLL SOS STD SYP TMM TRL UYW YER ZMK ZWD`, else `exponent_for`. A test walks the fixture: agree or be refused.
- [x] `parse_ledger_amount(text, currency)`: a currency code or symbol that does not fit the ledger is refused **before** `parse_amount`, which would strip it. `$` fits only currencies written with it. A comma that is not a thousands separator (`20,50`) is refused too: `parse_amount` drops commas and would read 2,050.
- [x] People are matched by id, then display name, then the part before `:`, among joined members. Two matches are an error. "Me" is the sender's id if joined, else the account's only linked id in the room, else a question.
- [x] Tests: `$20` for EUR and `20,50` are refused; `20 EUR`, `€20` and `1,234.50` work; `1.234` for JPY is refused; two members with the same name, an account with two linked ids in the room.
- [x] Commit `feat: add ledger amounts and people matching`.

### Task 15: Write log and the write path

**Files:** `backend/migrations/0021_shared_object_writes.sql`; `repositories/shared_object_writes.rs`; `application/shared_objects/{write,undo}.rs`; `domain/accounts/mod.rs` (`OWNED_TABLES`); `events/purge.rs`; `docs/database.md`.

```sql
CREATE TABLE shared_object_writes (
    id            BIGSERIAL PRIMARY KEY,
    owner_id      UUID NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    room_id       TEXT NOT NULL,
    root_event_id TEXT NOT NULL,
    op_id         TEXT NOT NULL UNIQUE,
    op            TEXT NOT NULL,
    entry_id      TEXT NOT NULL,
    fingerprint   TEXT NOT NULL,
    status        TEXT NOT NULL CHECK (status IN ('pending', 'sent', 'failed')),
    event_id      TEXT,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    undone_at     TIMESTAMPTZ
);
CREATE INDEX idx_shared_object_writes_recent ON shared_object_writes (owner_id, created_at DESC);
```

Port additions: `can_write(room)` (Halo will count the bot's operations there) and `send(room, OutgoingOperation) -> event id`.

- [x] Order, as in spec §8.2: resolve; `can_write`; read; refuse a `Partial` or unproven object; `check_list` / `check_ledger` as the bot; in one transaction take `pg_advisory_xact_lock` on (account, object), look for the fingerprint in the last 2 minutes and insert `pending`; commit; send at most 3 times in 15 s with the same `op_id`; mark the result.
- [x] If sending fails, read again and look for the `op_id` before saying it failed.
- [x] A `pending` row older than 60 s is resolved the same way by the next write or undo. A younger one answers "already being recorded". Undone and failed rows are not duplicates.
- [x] Undo takes the account's newest `item.add` or `expense.add` from the last 24 hours **within the current audience**, sends `item.remove` or `expense.void`, and sets `undone_at`.
- [x] Rows older than 30 days are purged in the hourly purge.
- [x] Tests with the fake port: response lost after acceptance; two identical requests at once; `allow_duplicate`; the same text again after an undo; a crash between commit and send; an unsigned device; closed list; full list and ledger; an undo in a group does not touch another room; account merge moves the rows; the row holds no text or amount.
- [x] Commit `feat: add to shared objects safely`.

### Task 16: Sending through Matrix

**Files:** `halo/{wire,port}.rs`; new `contracts/halo/bot_operations.json`.

- [x] `encode` builds `m.relates_to` (`m.reference`) and the envelope with `kind`, `v`, `op`, `op_id`, `data` and `via.requested_by`. The event type is `one.mbm.halo.interactive.update`.
- [x] `send_raw(…).with_transaction_id(op_id)`. `can_write` is true in an unencrypted room, else only if the bot's own device `is_cross_signed_by_owner()`. Unknown encryption state is false.
- [x] Tests: every encoded operation decodes with our own reader, changes the state as intended and matches the fixture; the fixture also passes through the conformance runner; the mock server sees the same transaction id on a retry; content over 16 KiB is refused.
- [x] Commit `feat: send shared object operations`.

**Built differently (Tasks 14 to 16)**

- The amount parser is in `domain/shared_objects/currency.rs`, not next to `people.rs`: it is a pure rule and needs the currency table there.
- Besides `20,50`, it refuses `1,234` for a currency with three decimals, where the comma could mean either, and a space inside a number.
- `domain/shared_objects/write.rs` holds what the bot may do (`Write`) and when a request changes nothing. `delivery.rs` logs and sends; `write.rs` and `undo.rs` build on it.
- The port says `writes_as(room)` instead of `can_write`: the bot's own id if Halo counts it there. It also has `find_operation`, which looks for an `op_id` in the room.
- An equal request within 2 minutes is not a repeat when the entry was removed since, or when it ticks an item: the item was read a moment ago and shows whether the tick is needed.
- A name that is already ticked is not taken for another item. "milk" asked twice must not tick "Oat milk".
- An undo is logged like any other change, so a lost answer or a crash while undoing is settled the same way. An entry somebody else removed is reported once; the next undo is about the addition before it.
- If even the check after a failed send fails, the answer is "I don't know", not "probably not saved", and the row stays `pending`.
- A list with unreadable changes can still be added to; the receipt says it is not certain. A ledger cannot.
- Undo does not call an addition removed just because it cannot find it in a partly unreadable list: it may be among the changes it cannot read.

### Task 17: Write commands

**Files:** `interface/chat/shared.rs` (split into a directory if it nears 500 lines); `README.md`.

- [ ] `!shared add <list>: <item>`, `done`, `spent <ledger>: <amount> <what>`, `undo`. The first `:` separates; a name containing one can be quoted.
- [ ] `spent` uses the default payer (the sender) and split (joined members except the bot). The reply names the amount, payer and every person in the split, and mentions `!shared undo`.
- [ ] Tests for each refusal's wording, and that a failure never starts with ✅.
- [ ] Commit `feat: add to shared lists from chat`.

### Task 18: AI write tools

**Files:** `llm/tools/shared.rs`, `guard.rs`, `sandbox.rs`, `stage` labels; `docs/llm.md`.

- [ ] `add_shared_list_item(list, text, due?)`, `check_shared_list_item(list, item, checked)`, `add_shared_expense(ledger, amount, currency?, description, payer?, split?, allow_duplicate?)`, `undo_shared_change()`. `amount` is a string. The two money and undo tools join `DEFAULT_SENSITIVE_TOOLS`; all four join `CHAT_ONLY_TOOLS`.
- [ ] Results repeat only the request. An ambiguous name says how many matched and to call `get_shared_object`, which marks the turn as holding outside content.
- [ ] Tests: malformed arguments; an item text with instructions cannot add an expense without confirmation; a repeated call gives one entry; the tool count is 67.
- [ ] Commit `feat: let the assistant add to shared lists`. Run the gate. Update `HANDOFF.md` and the cutover runbook (losing `data/` makes existing lists unverifiable).

**Before real use, the owner checks on staging** that Halo on iOS and on the web shows an item and an expense added by the bot in an encrypted room, and that undo removes them.

---

## Slice 4: Briefing

### Task 19: Assigned items

**Files:** `application/briefing/{generator,mod,models}.rs` (new `shared.rs`); callers in `interface/{jobs,http,chat}`.

- [ ] `generate_briefing` gains an `Audience`. The job uses its delivery room, `!briefing` its own conversation. The web trigger both shows the briefing and sends it to the default room, so it uses the narrower of the two.
- [ ] The section appears only for a private audience: open items assigned to one of the account's Matrix ids that are due today or overdue, and a count of the others. 10 s limit; on failure it is left out and logged.
- [ ] Not in the audio script. The stored summary and `MorningBriefingSent` get no item text.
- [ ] Tests: a group default room has no section; web trigger with a group default room has none; Matrix down still gives a briefing; "today" follows the person's time zone.
- [ ] Commit `feat: show assigned shared items in the briefing`. Run the gate. Mark the spec implemented and remove this plan, as `docs/README.md` asks.

---

## Not in this plan

For Halo, not required by any task. **Worth fixing before slice 2b is used with yen or won:** the web app stores and shows every ledger amount with two decimals, so ¥5,000 entered there becomes ¥500,000 on iOS and in the bot. Smaller suggestions: store the number of decimals in the ledger; the new-expense sheet preselects the bot; the two clients disagree on zero-width spaces and byte-order marks as blank text.
