-- What the bot added to Halo's lists and ledgers, and for whom: enough to undo
-- it and to notice a repeated request. The room holds the content; no title,
-- item, description, amount or name is stored here.
CREATE TABLE shared_object_writes (
    id            BIGSERIAL   PRIMARY KEY,
    owner_id      UUID        NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    room_id       TEXT        NOT NULL,
    root_event_id TEXT        NOT NULL,
    op_id         TEXT        NOT NULL UNIQUE, -- also the Matrix transaction id
    op            TEXT        NOT NULL,        -- Halo's name for it, such as item.add
    entry_id      TEXT        NOT NULL,        -- the item or expense it is about
    fingerprint   TEXT        NOT NULL,        -- a hash; equal for equal requests
    status        TEXT        NOT NULL CHECK (status IN ('pending', 'sent', 'failed')),
    event_id      TEXT,                        -- set once sent
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    undone_at     TIMESTAMPTZ
);
CREATE INDEX idx_shared_object_writes_recent ON shared_object_writes (owner_id, created_at DESC);
