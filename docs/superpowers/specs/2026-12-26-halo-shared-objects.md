# Spec: Halo shared lists and expenses

**Status:** Implemented (2026-12-27), on `feat/halo-shared-rules`, not merged. Approved 2026-12-26, with AI access limited to when a person asks (§7).

Based on reading `matrix-bot` `master` at `ad70beb`, Halo `feat/never-lose-track` at `d0a86986` and the `matrix-sdk` 0.18.0 source. Nothing was built, run or sent to a homeserver. Follows [`reviews/2026-12-23-halo-integration-review.md`](../reviews/2026-12-23-halo-integration-review.md).

## 1. Problem

Halo keeps shared to-do lists (`organize.list`) and shared expenses (`manage.ledger`) as events in a chat room. The bot is a member of those rooms but cannot read them: "what's left on our list?" and "who owes what?" have no answer, and "add milk to our list" creates a personal todo nobody else sees.

Two smaller faults get in the way first: a Halo badge notice can start an AI turn, and every AI answer is an edited message, which Halo labels "(edited)".

## 2. Goals and non-goals

**Goals**

- Fix the two faults (slice 1).
- Read any shared list or ledger the asking person can already see, from chat commands and AI tools (slice 2).
- Add and tick list items, and add expenses, in objects people created; undo what the bot added (slice 3).
- Show items assigned to the person in their morning briefing (slice 4).
- Reach the same state as Halo from the same events, proven by Halo's own test cases.

**Non-goals**

- Creating lists or ledgers. The sender of the root owns the object, so people could not close it or manage the bot's items.
- Copying shared objects into personal todos or transactions, or the reverse. The room owns shared data; PostgreSQL owns personal data.
- Recording settlements. Halo accepts one only from the two people involved, so a settlement from the bot is ignored.
- Editing, assigning or re-dating items; closing lists; changing anything another person added.
- Bot buttons, cards or proposals in Halo (its bot screens were removed on 2026-12-23), a web page, REST endpoints, LifeShare, and Halo's cards, wheels, points and badges.

**Anti-goals**

- Showing one room's list or balances in another room.
- Presenting a balance as certain when part of the ledger could not be read.
- Recording an expense twice, or 100 times too large.

## 3. Decisions

| Decision | Choice | Why |
|---|---|---|
| Source of truth | The room's events, read from the homeserver on each request | A stored copy could drift from what Halo shows. Only event ids are indexed (§5) |
| Halo changes needed | None for any slice | Halo already draws lists and ledgers and accepts operations from any room member |
| Who may read | A person whose linked Matrix id is **joined to that room now** | The bot must never widen access. A cached membership is not enough |
| Where an answer may appear | In the object's own room, or in a private conversation with the person (§7) | Stops a list leaking into another group |
| Sender trust | Same rule as Halo: unproven events do not count (§6.3) | Otherwise the two apps show different balances |
| Unreadable events | The answer says it is incomplete; no balance or settle-up is given for an incomplete ledger | A wrong balance is worse than none |
| Bot as author | Operations are sent by the bot and carry an extra `via.requested_by` field | Halo ignores unknown fields (a test case pins this) and may show it later. It is the bot's claim, not proof |
| Retries | Every attempt reuses one `op_id`, also as the Matrix transaction id | Halo counts the first of each `op_id`, so a resend can never apply twice |
| Expense default | Paid by the person asking; split equally between joined members **except the bot** | Matches Halo's default, minus the bot. The reply always names payer and split |
| Expense in a turn with outside content | Needs the person's confirmation (`DEFAULT_SENSITIVE_TOOLS`) | A quoted message must not be able to make someone owe money |
| `SystemEvent` | None for shared operations | The state changed is in the room, and no web page subscribes. The write log is bookkeeping, like `bot_message_targets` |

## 4. Slice 1: Halo message fixes

**4.1 Badge notices.** Halo announces an award as `m.text` with `one.mbm.halo.badge.notify` and without `one.mbm.halo.interactive`, so `is_halo_object` (`interface/channels/matrix/inbound.rs`) misses it. In a direct chat the text becomes an AI prompt. Recognise both keys. Do not match the whole `one.mbm.halo.` prefix: Halo could one day add a harmless key to ordinary messages, and the bot would go silent. LifeShare is already ignored, because it uses its own `msgtype`.

Test: a badge fixture in `contracts/channels/` is recognised; an ordinary message with an unrelated `one.mbm.halo.*` key is not.

**4.2 "(edited)" on AI answers.** `handle_text` posts "🧠 Thinking..." at once and then edits it into the answer, so even a two-second answer is an edited message, and its notification says "Thinking".

Post the placeholder lazily: show only the typing notice (`TypingGuard`, already running) for the first **5 seconds**. If the answer arrives by then, send it as one normal message. Otherwise post the placeholder and stream into it as today. Longer answers keep the label, which is then true. Hiding the label through a marker in the message was rejected: any sender could use it to hide a real edit.

The placeholder's event id becomes known late, so `StageReporter` must read it from a shared cell, and creating the placeholder must be serialised against finishing the turn: exactly one of "placeholder then edit" or "single message" may happen. `AiReplyTracker` and the reaction targets record whichever ids exist. Attachments (`handle_attachment`) keep their immediate placeholder, since OCR and transcription are slow.

Tests with a paused clock: a fast turn sends one message and no edit; a slow turn sends one placeholder; a turn finishing exactly at the limit never sends both; a failed fast turn still sends an error.

## 5. Data model

Migration `NNNN_shared_objects.sql` (next free number, plain DDL):

| Table | Columns | Notes |
|---|---|---|
| `shared_objects` | `room_id`, `root_event_id`, `kind` (`list` or `ledger`), `created_ts`; key (`room_id`, `root_event_id`) | Index only: no title, item, amount or name. Belongs to a room, not an account |
| `shared_object_rooms` | `room_id` (key), `scanned_at`, `complete`, `gap_at` | Whether a scan is needed |
| `shared_object_writes` | `id`, `owner_id`, `room_id`, `root_event_id`, `op_id` (unique), `op`, `entry_id`, `fingerprint`, `status` (`pending`, `sent`, `failed`), `event_id`, `created_at`, `undone_at` | For undo and duplicate detection. Joins `OWNED_TABLES`. Purged after 30 days |

**Why an index.** In an encrypted room the server cannot filter by content, so finding lists would otherwise mean decrypting the history on every question.

**Filling it.** The message handler records each list or ledger root it receives, in any joined room, without answering. A scan fills gaps:

- It runs on a question about a room that was never scanned, has missed messages since its last scan, or whose last scan was incomplete and over an hour old.
- It walks back with `Room::messages` for at most 2,000 events or 15 seconds. If it stops early the answer says older objects may be missing.
- A sync response whose timeline for a room is `limited` sets `gap_at`, since messages were skipped. So does an event the bot cannot decrypt yet.

An index row is deleted when its root turns out to be redacted, and all rows of a room when the bot leaves it.

## 6. Reading

### 6.1 Placement

```text
!shared, AI tools, MCP, briefing
        │
application/shared_objects    SharedObjectService: scope, matching, limits, write log
        │            │
domain/shared_objects   SharedRoomPort (trait, owned by application)
  pure list and              │
  ledger rules        interface/channels/matrix/halo/
                        wire.rs   JSON ↔ domain operations
                        port.rs   matrix-sdk calls, sender trust
```

- **Domain** holds the reducer: ordering, `op_id` rules, permissions, splits, balances, settle-up. No JSON.
- **Wire** decoding stays in the Matrix adapter. An operation whose `data` is invalid must still reach the domain as *invalid*, because in Halo it uses up its `op_id`.
- **`SharedRoomPort`** exists because `application/` may not import `matrix-sdk`. It lists the rooms shared with given Matrix ids, scans for roots, reads one object, lists joined members and sends one operation. Implementations: the Matrix one over `MatrixHandle`, a test fake, and a default that answers "Matrix is not connected" (also used by the stdio MCP mode). `app.rs` must create `BotHandles` before `AppServices` to pass it in.

### 6.2 Rules to reproduce

Halo's `InteractiveReducer`, `ListModule` and `LedgerModule` are the reference. The easily missed points:

1. Keep operations with the same root, kind and version; drop redacted and unproven ones; sort by (`origin_server_ts`, event id bytewise); **then** keep the first of each `op_id`.
2. An edit (`m.replace`) is never a root or an operation. An edited root is read from its original content.
3. Limits count what a person sees as one character: 200 for texts, 64 for `op_id`. This needs `unicode-segmentation` in `domain/`, a pure crate already in `Cargo.lock`; amend the allowed list in `AGENTS.md` §3.1.
4. A list holds 100 items and a removed item's id is never reusable. A ledger holds 500 entries, voided ones included.
5. An equal split gives the remainder one unit at a time in user-id order. All sums are integers.

**Proof.** Copy Halo's `docs/conformance/interactive_v1.json` to `contracts/halo/`, noting the source commit. One test runs every list, ledger, envelope and origin case through wire and domain and compares the result; it must name any case it skips (wheels, cards, dice, points). A changed file then fails here instead of in someone's balance.

### 6.3 Sender trust

| Event | Counts? |
|---|---|
| Encrypted, from a device signed by its sender (`Verified`, or `Unverified(UnverifiedIdentity)`) | yes |
| Unsigned or unknown device, key from a backup, mismatched sender, changed verified identity | no |
| Sender's identity changed and nobody accepted it (`subscribe_to_identity_status_changes` reports a pin violation) | no |
| Unencrypted, in a room that is not encrypted | yes |
| Unencrypted, in an encrypted room, or when the encryption state is unknown | no |

If the root does not count, the object is listed only as "can't be verified", without its content.

### 6.4 What the bot cannot see

- **Objects from before it joined an encrypted room.** Halo does not share old keys on invite, so the bot cannot decrypt them. It says it can only see what was shared since it joined. Workaround: make a new list.
- **Objects from before a fresh bot login.** `restore_room_keys_from_backup` recovers the text, but the SDK cannot prove the sender of a message whose key came from a backup. An ordinary restart is unaffected, because the session and crypto store are reused. This belongs in the cutover runbook: losing `data/` loses access to all existing shared lists.

### 6.5 Limits

- One object: root plus `Room::relations` (`m.reference`), at most 20 pages of 100. The relation stays outside the ciphertext, so the server can select it. No event-type filter: in an encrypted room every event has type `m.room.encrypted`.
- Overview: the 10 newest objects in scope, 4 at a time, 20 seconds in total. Anything cut off is stated.
- An undecryptable related event or a page limit makes the object *incomplete*.

## 7. Who sees what

| Conversation | Objects in scope |
|---|---|
| Matrix room with other people | Only that room's objects |
| Matrix chat with exactly the bot and one linked id of the account | All rooms where that account is joined now |
| `web`, `mcp` | All rooms where that account is joined now |
| Discord, Telegram, email | As a private chat if the message arrived as direct; otherwise nothing |
| Any agent run, scheduled or started with `!agent run` | None: the tools are hidden and refused there |

- The rule follows the **conversation**, not the front door. The web assistant can run inside a Matrix room's conversation, whose AI history a later group turn would include, so that counts as the group. If the turn's room and the stored conversation's room differ, the narrower scope applies.
- `LlmTurnContext` has no direct-chat flag today. Add `is_direct`, default `false`, so a caller that forgets it exposes less, not more.
- Names and texts in these objects are written by other people. Read tools join `OUTSIDE_CONTENT_TOOLS`, and all output is escaped with `html_escape()`.
- With AI tools, list and ledger contents go to the configured AI provider, including text by people who do not use the bot. **Approved for use only when a person asks.** Code keeps shared content out of background runs, the briefing's audio and the system prompt. Within a chat turn the model picks its tools, so there the rule is an instruction in the tool descriptions, and each read is logged.
- `!shared` never uses AI.
- The result of a read tool is not stored in the AI history, only a placeholder. The assistant's answer is stored like any other, and later turns of the same conversation send it to the provider again.
- Logs carry room id, root id, operation and outcome; never titles, items, amounts or names.

## 8. Writing

### 8.1 Operations

| Request | Operation | Refused when |
|---|---|---|
| Add an item | `item.add`, optional due date | list closed or full; an open item with the same text exists |
| Tick or untick | `item.check` | item not found or ambiguous; list closed |
| Add an expense | `expense.add`, equal split or exact amounts | ledger full; a named person has not joined; currency not supported (§8.3) |
| Undo | `item.remove` or `expense.void`, only for entries this account asked the bot to add in the last 24 hours | already gone; list closed |

Halo lets the bot remove or void only its own entries (or any, as owner, which it never is), so undo cannot touch anyone else's.

### 8.2 One write

1. Resolve scope (§7), then the object by title. An ambiguous name gets the candidates back, never a guess.
2. In an encrypted room, check that the bot's own device is signed (`is_cross_signed_by_owner`). If not, refuse with the reason: Halo would silently ignore the operation.
3. Read the object and apply the new operation through the domain reducer. If nothing would change, refuse and say why.
4. In one transaction lock on (account, object) and look for the same `fingerprint` in the last 2 minutes. A `sent` match returns the earlier result, a `pending` one answers that it is already being recorded, and a `failed` one is ignored. Otherwise insert a `pending` row with a new `op_id`.
5. Send with `Room::send_raw("one.mbm.halo.interactive.update", …)`: at most 3 attempts in 15 seconds with the same `op_id` and transaction id. No database transaction is open while sending.
6. Mark `sent` with the event id and reply with what was recorded.

If all attempts fail, read the object once more and look for the `op_id`. If it is there, report success. If not, mark `failed` and say it was probably not saved and to check Halo. Nothing retries in the background, so an expense never appears hours later. A crash leaves a `pending` row, which the next write or undo resolves with the same check.

The fingerprint covers account, object, operation and normalised values. To record two identical coffees within 2 minutes, a person says so and the tool passes `allow_duplicate`.

### 8.3 Currency decimals

A ledger stores `amount_minor` and a currency code but **not the number of decimals**. Halo asks Apple's formatter; the bot uses its own table in `domain/finance/money.rs`. Measured with Foundation on this Mac over all 308 ISO codes, they disagree on 32, of which 12 are withdrawn currencies:

`AFN ALL CLF COP HUF IDR IQD IRR KPW LAK LBP MGA MMK PKR RSD SLL SOS SYP UYW YER`, and `ADP BYR ESP ITL LUF MGF MRO STD TMM TRL ZMK ZWD`

For example, 5,000 HUF is `5000` in Halo and `500000` in the bot's table. For these currencies the bot reads entries but shows no amounts, and refuses to write. All others work; a fixture in `contracts/halo/` pins the list.

None of the currencies Halo offers by default is on that list.

Halo's web app has its own fault: it reads and shows every amount with two decimals (`InteractiveCards.tsx`, `formatMinorAmount`). ¥5,000 entered there is stored as 500000, which iOS and the bot show as ¥500,000. The bot cannot detect this. It affects currencies without two decimals, including JPY and KRW, and needs a fix in Halo. The lasting fix is a decimals field in the ledger root. It is recommended to Halo and not required here.

## 9. Interfaces

**Chat:** a `SharedModule` (`interface/chat/shared.rs`), registered before `LlmModule`.

| Command | Does |
|---|---|
| `!shared` | Lists and ledgers in scope, with open items and balances |
| `!shared show <name>` | One object in full |
| `!shared add <list>: <item>` | Adds an item |
| `!shared done <list>: <item>` | Ticks an item |
| `!shared spent <ledger>: <amount> <what>` | Adds an expense with the default payer and split |
| `!shared undo` | Undoes the account's last addition |

**AI tools** (`llm/tools/shared.rs`, also exposed over MCP): `list_shared_objects`, `get_shared_object`, `add_shared_list_item`, `check_shared_list_item`, `add_shared_expense`, `undo_shared_change`. Tools take names, never room ids or an account. Write results repeat only what the person asked for, not other people's text. `add_shared_expense` and `undo_shared_change` join `DEFAULT_SENSITIVE_TOOLS`.

Tool descriptions and the system prompt must separate shared from personal: "our list", "the trip expenses" or a matching title means shared; "remind me" or "my todo" stays personal; if unclear, ask.

**Briefing (slice 4):** a section with open items assigned to one of the account's Matrix ids that are due today or overdue, and a count of other assigned items. Only when everybody who reads the briefing may see it: the job goes by its delivery room, `!briefing` by its own conversation, and the web page, which also sends the briefing to the default room, by that room too. 10-second limit; on failure the section is left out and logged. Not in the audio version.

## 10. Slices and tests

Each slice ships alone, with the gates in `AGENTS.md` §8.

| Slice | Contents | Proves |
|---|---|---|
| 1 | §4 | Badge notices ignored; fast answers unedited |
| 2a | Domain rules, wire decoding, conformance test | Same state as Halo; no database or network |
| 2b | Migration, index, scan, port, service, `!shared`, `!shared show`, read tools | Reading and §7 |
| 3 | Write log, sending, undo, write commands and tools | §8 |
| 4 | Briefing section | §9 |

Tests that must exist beyond the conformance file:

- **Isolation:** a person who left a room gets nothing from it; a group sees only its own objects; a web turn inside a group's conversation counts as the group; an unset `is_direct` exposes nothing.
- **Trust:** each row of §6.3, including a root whose key came from a backup.
- **Incomplete:** one undecryptable entry removes balances and settle-up.
- **Writes:** a timeout after the server accepted the event gives one entry; two concurrent identical requests give one entry; an unsigned bot device refuses; the encoded operation decodes in our own reader and matches a fixture of Halo's form.
- **Injection:** an item text with instructions cannot trigger a sensitive tool without confirmation.
- **Merge:** `shared_object_writes` follows an account merge.

Homeserver behaviour is tested against a local mock only. **Before it is used for real, the owner checks on staging** that Halo on iOS and web shows an item and an expense added by the bot in an encrypted room, and that undo removes them. No test here can prove that.

Docs to update with the code: `architecture.md` (the port), `database.md` (tables), `llm.md` (tools and scope), the cutover runbook (§6.4).

## 11. Settled and suggested

**Settled after approval**

- AI access to shared content: allowed, only when a person asks.
- Paging uses `next_batch_token`. Existing identity violations are reported on the first poll. Whole numbers written as `1.0` count, as in both Halo clients.

**Suggested to Halo, not required**

- Store the number of decimals in the ledger root (§8.3).
- The new-expense sheet preselects every room member, which appears to include the bot, so the bot would be charged a share. Preselecting the people in the ledger's previous expense would fix it without Halo having to know what a bot is.
- Show `via.requested_by` under an entry.
- Agree on blank text: iOS counts a zero-width space as blank and the web app does not; for a byte-order mark it is the other way round.
