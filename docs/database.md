# Database

PostgreSQL 18 is the only application database; matrix-sdk's own crypto store under `data/` stays SQLite. The schema is `backend/migrations/`, the queries are `infrastructure/postgres/`, and this document holds only what neither says.

## Rules

- A repository takes `impl sqlx::PgExecutor`, so a service passes the pool or a transaction; rows never leave it. A service method is the unit of transaction.
- Never put a value into SQL text. `AssertSqlSafe` is allowed only in `merge.rs`, where table names come from an allow-list.
- Change column types one at a time against the field that reads them: blanket `INTEGER`→`BIGINT` and `TIMESTAMP`→`TIMESTAMPTZ` sweeps caused three rounds of defects. `REAL` is `float4`.
- `TIMESTAMPTZ` holds microseconds and `DateTime<Utc>` nanoseconds, so tests use `utils::time::now_at_storage_precision`.
- Constraints that matter live in the schema, not only in code.

## Account ids and ownership

Ids are native `UUID`, shown as `acct_<32 hex>`, so the HTTP contract and the portfolio audit-hash chain did not change when the column type did.

A new owner-keyed table goes into `OWNED_TABLES`; an omission compiles and leaks data on the next merge. Tables keyed by `account_id` are classified in `ACCOUNT_ID_FOLLOWS`, `ACCOUNT_ID_DISCARDED` or `ACCOUNT_ID_UNTOUCHED`. Instance-wide tables (settings, secrets, config audit) are not owned; a merge remaps their actor columns and keeps the admin role if either account had it.

## Job queue

Claiming is `FOR UPDATE SKIP LOCKED`. Every later transition is guarded by `locked_by` and `status = 'running'`, so a worker whose job was reaped cannot overwrite the new owner. The `NOTIFY` trigger fires only for rows really inserted and is delivered at commit. `JOB_WORKERS`, one listener and HTTP handlers must fit within `DATABASE_MAX_CONNECTIONS`.

## Outbox

A pending delivery is never purged, however old, so an outage cannot silently discard an alert. Webhook logs are read from these rows and so cover the retention window only. Migration `0004` drops `webhook_outbox` without copying it: drain it before releasing.

## Derived data

- **Notes.** `content` is authoritative; search text, excerpt, hash and embeddings are derived by the service. Deleting every embedding and clearing `indexed_content_hash` loses nothing: the backfill rebuilds them. The trigram index covers `title || ' ' || search_text`, and a query must use that exact expression.
- **Halo index** (`shared_objects`). An index, never a copy: rooms are the truth and no title or amount is stored. It has no owner, so callers must pass only rooms the asker is in now. Emptying both tables is safe; emptying only `shared_objects` is not, because rooms still count as scanned.
- **Halo write log.** Holds no content, but its fingerprint is not secret: a reader of the table can test a guess. A row is committed as `pending` before sending and no transaction is open while sending; a stale one is looked up in the room by `op_id`.

## Migrations

Forward-only; a committed migration is never edited, comments included, because sqlx checksums the bytes (hence LF in `.gitattributes`). Some comments cite design documents that were since removed; git history has them.

`0001_baseline.sql` adopts the schema the old hand-rolled runner built, so **a live database must have run the last pre-baseline release once before upgrading**. Every later migration is plain forward DDL.

A data- or type-rewriting migration starts with a guard naming offending rows, stays apart from plain DDL, and is rehearsed on a production copy.

### Adding a migration

```bash
createdb -h localhost -U postgres sqlx_prepare
sqlx migrate run --source backend/migrations --database-url postgres://postgres:bot@localhost:5432/sqlx_prepare
DATABASE_URL=postgres://postgres:bot@localhost:5432/sqlx_prepare \
  cargo sqlx prepare --workspace -- -p matrix-bot --all-targets
cargo sqlx prepare --workspace --check -- -p matrix-bot --all-targets   # what CI runs
```

Take the next free number, commit `.sqlx/`, and update `OWNED_TABLES` if owner-keyed.

## Rehearsing against a production copy

Never point this at production; the test mutates whatever it is given.

```bash
pg_dump -Fc "$PROD_URL" > prod.dump
createdb -h localhost -U postgres rehearsal
pg_restore -h localhost -U postgres -d rehearsal --no-owner prod.dump
MIGRATE_TEST_DATABASE_URL=postgres://postgres:bot@localhost:5432/rehearsal \
PG_TEST_URL=postgres://postgres:bot@localhost:5432/postgres \
  cargo test -p matrix-bot migrates_a_real_database -- --ignored --nocapture
```

The cutover procedure is in [the runbook](superpowers/runbooks/postgres-foundation-cutover.md).

## Test databases

Tests need a throwaway server, never a real one:

```bash
docker run -d --name pg18-test --shm-size 1g -p 55433:5432 -e POSTGRES_PASSWORD=bot pgvector/pgvector:pg18
export TEST_DATABASE_URL=postgres://postgres:bot@127.0.0.1:55433/postgres
export PG_TEST_URL=$TEST_DATABASE_URL
```

- Keep `--shm-size`: Docker's 64 MB default fails hundreds of tests with `could not resize shared memory segment`.
- Use `127.0.0.1`. On Windows, `localhost` can resolve to `::1`, and connections are reset under load.
- On a fresh server create the `vector` and `pg_trgm` extensions once in `public` before parallel tests run.
- Each test gets its own schema, kept after failure for inspection; the next test process reaps schemas whose owner is gone (`db::test_schemas`).

| Symptom | Fix |
|---|---|
| `TEST_DATABASE_URL must point at a PostgreSQL server` | export it and check the container is up |
| `PoolTimedOut` or a very slow suite | old leftover schemas: run any test once, or drop `t<pid>_<n>` schemas |
| `no cached data for this query` | `.sqlx/` is stale: regenerate it |
| `migration … was previously applied but has been modified` | a migration file changed, often CRLF |
