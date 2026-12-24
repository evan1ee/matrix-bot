# Halo ↔ matrix-bot integration review (2026-12-23)

Reviewed: `matrix-bot` `master` at `1e256a8` (GitHub mirror) and `../halo` `refactor/deep-review` at `23c69710`.
Method: reading code only. Nothing was built, run or sent to a homeserver.
Status: findings 1–4 fixed on `fix/halo-inbound`; the text below describes the code before that.

## Summary

The bot has no knowledge of Halo's protocol. Halo's Interactive Message Protocol (IMP) puts shared to-dos
(`organize.list`) and shared expenses (`manage.ledger`) in room events. The bot keeps its own personal todos and
transactions in PostgreSQL. The two never meet, and some Halo messages reach the bot as ordinary text.

## Halo's protocol as implemented

| Event | Wire form | Bot today |
|---|---|---|
| New object (list, ledger, wheel, dice, effect) | `m.room.message`/`m.text` with `one.mbm.halo.interactive` | reads only `body` |
| Silent operation (tick, add item, add expense) | `one.mbm.halo.interactive.update` + `m.reference` | ignored |
| Operation that notifies (assignment, card steps) | `m.text` + `m.reference` + `m.mentions` | reads only `body` |

State is the root plus its operations, ordered by `(origin_server_ts, event_id)`, first `op_id` wins.

## Findings, most severe first

### 1. Halo objects are sent to the AI in direct chats
`parse_or_dm_prompt` (`interface/channels/matrix/dispatcher.rs:98`) turns any non-command text in a DM into an `ai`
command. Creating a list or ledger in a DM with the bot, or assigning an item there, therefore starts an LLM turn on
the fallback text. The LLM has todo and expense tools, so it may also create duplicate records (not tested).

Fix: a message carrying `one.mbm.halo.interactive` is never an implicit prompt. This needs the raw event content,
because the typed `OriginalSyncRoomMessageEvent` handler does not expose the extra field.

### 2. A reaction can delete an unrelated todo or reminder (not Halo-specific)
`resolve_untracked_target` (`interface/channels/matrix/reaction_targets.rs`) matches any untracked message containing
`task`, `todo`, `待办`, `reminder` or `提醒`, whoever sent it. If nothing matches by text and exactly one open todo
(or pending reminder) exists in the room, it takes that one. 👎 on such a message then deletes it.

Fix: resolve only the bot's own messages and drop the "only one open" guess.

### 3. Mentions from `m.mentions` are ignored
The parser looks for the bot's MXID or `@localpart` in the text. A Halo mention whose text is a display name is
missed. Read `m.mentions` as well. (How Halo's composer writes mention text was not checked.)

### 4. Without `HaloBotRendering`, replies lose structure
Halo will show `body`, which is `strip_html(html)` (`utils/html.rs`). It only turns `<br>` and `</p>` into newlines:
- `<ul><li>a</li><li>b</li></ul>` becomes `ab` (notes, footprints, MCP token lists).
- `<pre>`, headings and blockquotes run into the surrounding text.
- `<a href>` URLs disappear when the link text is not the URL (bookmarks).
- AI answers lose their Markdown structure.

Fix: a block-aware plain renderer that keeps link URLs. The web client already appears to use only `body`
(no `formatted_body` use found in `web/src`). Keep sending HTML for other Matrix clients.

### 5. iOS and web can disagree on the same list or ledger (Halo)
Text limits of 200 are counted as grapheme clusters, untrimmed, in Swift (`ListModule.isValidText`) but as UTF-16
units, trimmed, in TypeScript (`list.ts`, `ledger.ts`). 150 emoji are accepted on iOS and rejected on web, so
balances or items can differ between clients. Fallback text also differs ("Shared expenses" vs "Expense Ledger").

Fix: define the unit and trimming in a protocol spec, and add shared test vectors that the bot can also use.

### 6. Models do not line up
| | Halo | Bot |
|---|---|---|
| Todo | shared, per room; due is a date; assignee | personal; due is a time; priority, tags, recurrence, steps, reminders |
| Money | shared IOU ledger with splits; no date or category | personal income/expense with category and date |
| IDs | 6-character strings | `i64` |

A two-way sync would lose data and create two owners of the same fact. Do not build one.

### 7. A bot-created object belongs to the bot
In IMP the root's sender is the owner. In a list the bot creates for a user, that user cannot edit or remove the
bot's items or close the list, and in a ledger cannot void the bot's entries.

## Recommended direction

One rule: **room events own shared objects; PostgreSQL owns personal data.** The bot joins shared objects as a
participant and shows personal data as snapshots. Nothing is mirrored both ways.

### Proposed protocol, in order of value

1. **Bot reply metadata** (`one.mbm.halo.bot` on the bot's messages): `entities` (`{type, id}`) and `actions`
   (`{label, command}`). Halo draws buttons; pressing one sends the normal command text. Replaces the English-string
   scraping in `parse_entity_from_reply`. The bot already has `Action`, which Matrix currently drops.
2. **Typed snapshots** in the same object: `view: {type: "todos" | "transactions" | "reminders", items: […]}`, so
   Halo renders native cards instead of HTML. Immutable; `body` stays the readable form.
3. **Proposals** (`assist.proposal`): the AI proposes a write ("Add ¥35 lunch?"), Halo shows Confirm / Edit /
   Reject, and only the requester's answer counts. Destructive and money actions get explicit confirmation.
4. **IMP participation**: the bot reads lists and ledgers on request ("who owes what?") and adds items or expenses.
   Needs a Rust reducer checked against Halo's test vectors.
5. **`owner` field on roots** so the bot can create a list for a user. Additive, but older clients will still treat
   the bot as owner.
6. **Command manifest** for composer autocomplete and forms. A state event is cleartext and needs power level, which
   is acceptable for command names only.

Snapshots carry personal data into room history, so send `Visibility::Private` replies as snapshots only where the
same text would be sent today.

## Suggested order

1. Findings 1–3 (bot only, small).
2. Finding 4 (needed before `HaloBotRendering` is removed).
3. A written protocol spec with test vectors, covering finding 5 and proposals 1–2.
4. Proposals 3–6, one at a time.

## Not reviewed

Cards, Coin, Badge and LifeShare; Halo's UI code; the bot's handling of encrypted history for objects created
before it joined (likely a limit on proposal 4).
