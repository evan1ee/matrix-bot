-- Which rooms hold Halo lists and ledgers. An index only: the room's events
-- are the source of truth, so no title, item, amount or name is stored. Both
-- tables describe rooms, not accounts, and therefore have no owner.
CREATE TABLE shared_objects (
    room_id       TEXT   NOT NULL,
    root_event_id TEXT   NOT NULL,
    kind          TEXT   NOT NULL CHECK (kind IN ('list', 'ledger')),
    created_ts    BIGINT NOT NULL, -- the root's origin_server_ts, in milliseconds
    PRIMARY KEY (room_id, root_event_id)
);
CREATE INDEX idx_shared_objects_recent ON shared_objects (room_id, created_ts DESC);

-- Whether a room's history must be read again to find its lists and ledgers.
CREATE TABLE shared_object_rooms (
    room_id    TEXT PRIMARY KEY,
    scanned_at TIMESTAMPTZ,                    -- when the last scan started
    complete   BOOLEAN NOT NULL DEFAULT FALSE, -- whether that scan reached the room's start
    gap_at     TIMESTAMPTZ                     -- when messages were last missed
);
