//! Schema and forward-only migrations, versioned with `PRAGMA user_version`.
//!
//! Design notes that are load-bearing rather than taste:
//!
//! * Timestamps are server milliseconds, stored as INTEGER. Local clocks never
//!   touch them -- Phase 0 confirmed clock skew is real.
//! * Ordering is always `(create_at, id)`. `create_at` alone collides.
//! * `posts.update_at` is the staleness guard: an upsert with an older or equal
//!   `update_at` is ignored, which is what makes the websocket and REST paths
//!   delivering the same post harmless instead of a duplicate.
//! * A deleted post is a tombstone (`delete_at != 0`), never a row removal: a
//!   deleted thread root still has to render as a placeholder holding replies.
//! * Search is FTS5 over `posts`, because Phase 0 found this server runs the
//!   database search backend with no Elasticsearch -- for recent history a local
//!   index genuinely beats asking the server.

use rusqlite::Connection;

/// Per-thread read state, which channel-level unread cannot express.
///
/// Phase 3 proved the need with a measurement rather than an argument: with
/// collapsed threads on, a reply is never a row in the channel, so the
/// "New messages" divider -- built from `channel_members.last_viewed_at` -- had
/// nothing in the stream to mark, and `stream_has_newer` came back false on
/// every sample while one channel's newest reply sat 2.5 hours after its newest
/// root. The counts are the server's, not derived here: `unread_replies` and
/// `unread_mentions` come straight from the threads endpoint and its events.
const MIGRATION_4: &str = "
CREATE TABLE IF NOT EXISTS threads (
    root_id         TEXT PRIMARY KEY,
    channel_id      TEXT NOT NULL DEFAULT '',
    following       INTEGER NOT NULL DEFAULT 1,
    reply_count     INTEGER NOT NULL DEFAULT 0,
    last_reply_at   INTEGER NOT NULL DEFAULT 0,
    last_viewed_at  INTEGER NOT NULL DEFAULT 0,
    unread_replies  INTEGER NOT NULL DEFAULT 0,
    unread_mentions INTEGER NOT NULL DEFAULT 0,
    is_urgent       INTEGER NOT NULL DEFAULT 0,
    delete_at       INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS threads_channel ON threads(channel_id, last_reply_at DESC);
";

/// The sidebar as the reader arranged it, server-side.
///
/// Two tables rather than a JSON blob of channel ids: the order inside a
/// category is a column, so a category's channels come back ordered by SQL
/// rather than by whatever the JSON decoded into.
const MIGRATION_5: &str = "
CREATE TABLE IF NOT EXISTS sidebar_categories (
    id            TEXT PRIMARY KEY,
    team_id       TEXT NOT NULL DEFAULT '',
    category_type TEXT NOT NULL DEFAULT '',
    display_name  TEXT NOT NULL DEFAULT '',
    sort_order    INTEGER NOT NULL DEFAULT 0,
    sorting       TEXT NOT NULL DEFAULT '',
    muted         INTEGER NOT NULL DEFAULT 0,
    collapsed     INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS sidebar_category_channels (
    category_id TEXT NOT NULL,
    channel_id  TEXT NOT NULL,
    position    INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (category_id, channel_id)
);
CREATE INDEX IF NOT EXISTS sidebar_channel_lookup
    ON sidebar_category_channels(channel_id);
";

/// Which emoji names are custom, and their ids.
///
/// The negative answer is stored too -- an empty id means "asked, and it is a
/// standard emoji" -- because otherwise every `:tada:` in every channel would
/// ask the server again on every render.
const MIGRATION_6: &str = "
CREATE TABLE IF NOT EXISTS custom_emoji (
    name     TEXT PRIMARY KEY,
    emoji_id TEXT NOT NULL DEFAULT ''
);
";

// Migration 7 adds `posts.is_pinned`. A column rather than a table, so the
// repair check below looks at columns too: `ADD COLUMN` has no `IF NOT EXISTS`
// in SQLite, and it only ever runs when the column is genuinely absent.
const MIGRATION_7: &str = "
ALTER TABLE posts ADD COLUMN is_pinned INTEGER NOT NULL DEFAULT 0;
";

/// What each channel says about itself: its purpose and its header.
const MIGRATION_14: &str = "
CREATE TABLE IF NOT EXISTS channel_about (
    channel_id TEXT PRIMARY KEY,
    purpose    TEXT NOT NULL DEFAULT '',
    header     TEXT NOT NULL DEFAULT ''
);
";

/// Who took part in each followed thread, as the server lists them: the
/// Threads list shows their faces before any reply has been fetched.
const MIGRATION_15: &str = "
ALTER TABLE threads ADD COLUMN participants TEXT NOT NULL DEFAULT '';
";

/// Migration 16: histories marked as begun where they had not.
///
/// A thread and a catch-up were recorded as pages of their channel, so a
/// channel could be marked as read back to its first message, and its oldest
/// held post be an old thread's root with a hole after it. Nothing says which
/// rows that happened to, so each starts again from its newest post: paging
/// back from there fetches what is held again and fills what is not.
const MIGRATION_16: &str = "
UPDATE sync_state
   SET reached_beginning = 0, oldest_post_id = newest_post_id, synced_from = synced_to;
";

pub const TARGET_VERSION: i64 = 18;

// Migration 1 is frozen: the shell now keeps a real database with real history,
// so every change gets its own step from here.
//
// Migration 2 adds the index the thread-footer query needs. Measured before it
// existed: `thread_summaries` was 60% of a plan build (5.9 ms of 9.9 ms at 112
// rows), because grouping by `root_id` after filtering on `channel_id` had to
// build a temporary B-tree every time.
const MIGRATION_2: &str = r#"
CREATE INDEX posts_threads ON posts(channel_id, root_id) WHERE root_id != '';
"#;

const MIGRATION_1: &str = r#"
CREATE TABLE users (
    id                  TEXT PRIMARY KEY,
    username            TEXT NOT NULL DEFAULT '',
    first_name          TEXT NOT NULL DEFAULT '',
    last_name           TEXT NOT NULL DEFAULT '',
    nickname            TEXT NOT NULL DEFAULT '',
    email               TEXT NOT NULL DEFAULT '',
    last_picture_update INTEGER NOT NULL DEFAULT 0,
    notify_props        TEXT NOT NULL DEFAULT '{}',
    roles               TEXT NOT NULL DEFAULT ''
);

CREATE TABLE teams (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL DEFAULT '',
    display_name TEXT NOT NULL DEFAULT ''
);

CREATE TABLE channels (
    id                   TEXT PRIMARY KEY,
    team_id              TEXT NOT NULL DEFAULT '',
    channel_type         TEXT NOT NULL DEFAULT '',
    name                 TEXT NOT NULL DEFAULT '',
    display_name         TEXT NOT NULL DEFAULT '',
    total_msg_count      INTEGER NOT NULL DEFAULT 0,
    total_msg_count_root INTEGER NOT NULL DEFAULT 0,
    last_post_at         INTEGER NOT NULL DEFAULT 0,
    delete_at            INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX channels_by_activity ON channels(delete_at, last_post_at DESC);

-- Unread and mention counts are derived from this against channels, never
-- read from a flag.
CREATE TABLE channel_members (
    channel_id         TEXT NOT NULL,
    user_id            TEXT NOT NULL,
    last_viewed_at     INTEGER NOT NULL DEFAULT 0,
    msg_count          INTEGER NOT NULL DEFAULT 0,
    msg_count_root     INTEGER NOT NULL DEFAULT 0,
    mention_count      INTEGER NOT NULL DEFAULT 0,
    mention_count_root INTEGER NOT NULL DEFAULT 0,
    notify_props       TEXT NOT NULL DEFAULT '{}',
    PRIMARY KEY (channel_id, user_id)
);

CREATE TABLE posts (
    id              TEXT PRIMARY KEY,
    channel_id      TEXT NOT NULL,
    user_id         TEXT NOT NULL DEFAULT '',
    root_id         TEXT NOT NULL DEFAULT '',
    create_at       INTEGER NOT NULL DEFAULT 0,
    update_at       INTEGER NOT NULL DEFAULT 0,
    edit_at         INTEGER NOT NULL DEFAULT 0,
    delete_at       INTEGER NOT NULL DEFAULT 0,
    message         TEXT NOT NULL DEFAULT '',
    post_type       TEXT NOT NULL DEFAULT '',
    file_ids        TEXT NOT NULL DEFAULT '[]',
    props           TEXT NOT NULL DEFAULT 'null',
    metadata        TEXT NOT NULL DEFAULT '{}',
    pending_post_id TEXT NOT NULL DEFAULT ''
);
-- The channel stream query: newest first, tie-broken by id.
CREATE INDEX posts_by_channel ON posts(channel_id, create_at DESC, id DESC);
CREATE INDEX posts_by_root    ON posts(root_id) WHERE root_id != '';
CREATE INDEX posts_by_update  ON posts(update_at);

CREATE TABLE reactions (
    post_id    TEXT NOT NULL,
    user_id    TEXT NOT NULL,
    emoji_name TEXT NOT NULL,
    create_at  INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (post_id, user_id, emoji_name)
);

CREATE TABLE files (
    id        TEXT PRIMARY KEY,
    post_id   TEXT NOT NULL,
    name      TEXT NOT NULL DEFAULT '',
    extension TEXT NOT NULL DEFAULT '',
    size      INTEGER NOT NULL DEFAULT 0,
    mime_type TEXT NOT NULL DEFAULT '',
    width     INTEGER NOT NULL DEFAULT 0,
    height    INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX files_by_post ON files(post_id);

-- Per-channel contiguity. `synced_from`/`synced_to` bound the one stretch of
-- history known to have no holes; a jump-to-permalink outside it creates an
-- island, and the gap has to be recorded or it becomes a silent hole later.
CREATE TABLE sync_state (
    channel_id         TEXT PRIMARY KEY,
    synced_from        INTEGER NOT NULL DEFAULT 0,
    synced_to          INTEGER NOT NULL DEFAULT 0,
    oldest_post_id     TEXT NOT NULL DEFAULT '',
    newest_post_id     TEXT NOT NULL DEFAULT '',
    reached_beginning  INTEGER NOT NULL DEFAULT 0,
    last_reconciled_at INTEGER NOT NULL DEFAULT 0
);

-- Single row. Phase 0 proved this server refuses resume even after an RST, so
-- these are kept for diagnostics and for the day a server does honour them.
CREATE TABLE ws_state (
    id              INTEGER PRIMARY KEY CHECK (id = 1),
    connection_id   TEXT NOT NULL DEFAULT '',
    sequence_number INTEGER NOT NULL DEFAULT 0,
    updated_at      INTEGER NOT NULL DEFAULT 0
);
INSERT INTO ws_state (id) VALUES (1);

-- Server-side display and behaviour settings. `collapsed_reply_threads` here
-- overrides the server's CollapsedThreads, so this is not cosmetic.
CREATE TABLE preferences (
    user_id  TEXT NOT NULL,
    category TEXT NOT NULL,
    name     TEXT NOT NULL,
    value    TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (user_id, category, name)
);

CREATE VIRTUAL TABLE posts_fts USING fts5(
    message,
    content='posts',
    content_rowid='rowid',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER posts_fts_insert AFTER INSERT ON posts BEGIN
    INSERT INTO posts_fts(rowid, message) VALUES (new.rowid, new.message);
END;
CREATE TRIGGER posts_fts_delete AFTER DELETE ON posts BEGIN
    INSERT INTO posts_fts(posts_fts, rowid, message) VALUES('delete', old.rowid, old.message);
END;
CREATE TRIGGER posts_fts_update AFTER UPDATE ON posts BEGIN
    INSERT INTO posts_fts(posts_fts, rowid, message) VALUES('delete', old.rowid, old.message);
    INSERT INTO posts_fts(rowid, message) VALUES (new.rowid, new.message);
END;
"#;

// Migration 3 removes the render cache table. It held parsed markdown as JSON
// and did get 100% hits, but only cut a plan build from 98 ms to 68 ms: decoding
// a nested tree costs nearly what parsing the markdown did. An in-process
// `Arc<Vec<Node>>` cache removes the decode and the tree copy both, and the
// table's only remaining value was ~24 ms on the first render after a launch.
const MIGRATION_3: &str = r#"
DROP TABLE IF EXISTS post_render;
"#;

/// Tables the target schema requires that the database does not have.
///
/// Cheap (one query against `sqlite_master`) and only at startup, which is a
/// small price for never again trusting a version number over the thing it
/// describes.
/// Columns added after their table, checked the same way tables are: a version
/// number is a claim, and this is the evidence.
fn missing_columns(connection: &Connection) -> rusqlite::Result<Vec<String>> {
    const REQUIRED: [(&str, &str); 5] = [
        ("posts", "is_pinned"),
        ("drafts", "files"),
        ("users", "position"),
        ("threads", "participants"),
        ("users", "props"),
    ];
    let mut absent = Vec::new();
    for (table, column) in REQUIRED {
        let present: i64 = connection.query_row(
            &format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?1"),
            [column],
            |row| row.get(0),
        )?;
        if present == 0 {
            absent.push(format!("{table}.{column}"));
        }
    }
    Ok(absent)
}

fn missing_tables(connection: &Connection) -> rusqlite::Result<Vec<String>> {
    const REQUIRED: [&str; 17] = [
        "link_previews",
        "row_heights",
        "settings",
        "drafts",
        "left_off",
        "posts",
        "channels",
        "channel_members",
        "users",
        "teams",
        "preferences",
        "sync_state",
        "threads",
        "sidebar_categories",
        "sidebar_category_channels",
        "custom_emoji",
        "channel_about",
    ];
    let mut absent = Vec::new();
    for name in REQUIRED {
        let present: i64 = connection.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [name],
            |row| row.get(0),
        )?;
        if present == 0 {
            absent.push(name.to_string());
        }
    }
    Ok(absent)
}

/// Applies the pragmas every connection needs, then any outstanding migration.
pub fn prepare(connection: &Connection) -> rusqlite::Result<()> {
    // WAL lets readers run while a write is in flight; NORMAL is safe under WAL
    // and avoids an fsync per commit.
    connection.pragma_update(None, "journal_mode", "WAL")?;
    connection.pragma_update(None, "synchronous", "NORMAL")?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    connection.pragma_update(None, "busy_timeout", 5000)?;
    migrate(connection)
}

/// Where the reader left off, so the window opens there again.
///
/// Ours and not the server's, which took a measurement to establish. The
/// obvious place was a Mattermost preference, and the server does send a
/// `channel_open_time` for every conversation -- but counted against this
/// account it is written for direct and group messages only, and its newest
/// entry was four days stale while the window sat in a channel. It records
/// when a direct message was *opened*, for deciding when to hide a quiet one,
/// and it is not a record of where anybody was.
///
/// `channel_members.last_viewed_at` is no better: it is set to the newest post
/// in the channel rather than to the moment of reading -- deliberately, so it
/// can be compared against post times -- so the greatest of them is the
/// channel with the newest message anybody has read, which in a quiet
/// conversation is never the one just left.
///
/// So it is kept here. One row, because a window is in one place, and it holds
/// the reader it belongs to so that a store handed to somebody else answers
/// nothing rather than answering wrongly.
const MIGRATION_8: &str = "
CREATE TABLE IF NOT EXISTS left_off (
    id         INTEGER PRIMARY KEY CHECK (id = 1),
    user_id    TEXT NOT NULL DEFAULT '',
    channel_id TEXT NOT NULL DEFAULT '',
    -- Local milliseconds, and the only local clock in this database. Never
    -- compared against a post time; it is here so that somebody reading the
    -- file can see when the window last wrote it.
    at         INTEGER NOT NULL DEFAULT 0
);
";

/// What is half written and not yet said, per conversation.
///
/// Kept here rather than in the window, which is where it was: a draft that
/// lives in a `HashMap` is a draft that a restart throws away, and the window
/// is restarted by every update it installs. Somebody who has written three
/// paragraphs and gone to lunch should find them on the way back.
///
/// Keyed by conversation the way the window keys them, which is the channel
/// for a message and the thread's own name for a reply -- a half-written
/// reply and a half-written message in the channel behind it are two
/// different things and neither should overwrite the other.
///
/// The reader it belongs to is on the row, as `left_off` has it and for the
/// same reason: a store handed to somebody else should answer nothing rather
/// than answer wrongly.
const MIGRATION_9: &str = "
CREATE TABLE IF NOT EXISTS drafts (
    user_id      TEXT NOT NULL,
    conversation TEXT NOT NULL,
    message      TEXT NOT NULL,
    -- Local milliseconds, like `left_off`. What it is for is ordering the
    -- drafts when they are listed, newest first, which is the order anybody
    -- wants to be shown their unfinished business in.
    at           INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (user_id, conversation)
);
";

/// How tall each message was drawn, so a channel knows its own length before
/// it has measured anything.
///
/// Heights only, and that is the whole point: a shaped row carries its blocks
/// and a copy of the message's text, which is thirty bytes against several
/// hundred. What a conversation needs *before* it can draw honestly is how
/// far it scrolls, and that is a sum of heights -- the blocks are needed only
/// for the dozen rows actually on screen.
///
/// Keyed on the width and a fingerprint as well as the row. By the row
/// rather than the post, because a separator and a thread footer have heights
/// too and `key_of` already names every kind of row there is. A height is an
/// answer about a column width, a set of theme numbers and a font stack, and
/// the emoji face changing on 2026-09-22 moved the height of every row with
/// one in it. Anything the fingerprint does not cover is a wrong height
/// served confidently, which is worse than no cache at all.
const MIGRATION_12: &str = "
CREATE TABLE IF NOT EXISTS row_heights (
    row_key     TEXT NOT NULL,
    width       INTEGER NOT NULL,
    fingerprint TEXT NOT NULL,
    height      REAL NOT NULL,
    -- Local milliseconds, for throwing the oldest away.
    at          INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (row_key, width, fingerprint)
);
CREATE INDEX IF NOT EXISTS row_heights_by_age ON row_heights(at);
";

/// What was attached to a half-written message, kept with it.
///
/// The text survived a restart and what had been attached did not, so a
/// message begun with a screenshot in it came back without the screenshot --
/// and the reader had no way of knowing it was ever there.
///
/// The files themselves, as JSON, rather than their ids. An upload that no
/// message claims is on the server but in no table here, so ids alone would
/// come back as ids: nothing to name in the tray and nothing to draw. What is
/// kept is exactly what the window was handed when the upload finished.
const MIGRATION_11: &str = "
ALTER TABLE drafts ADD COLUMN files TEXT NOT NULL DEFAULT '[]';
";

/// What somebody does there, for the card a name opens.
///
/// On the column rather than the version, as for migration 11: a store can be
/// stamped with a version whose migration it never ran.
const MIGRATION_13: &str = "
ALTER TABLE users ADD COLUMN position TEXT NOT NULL DEFAULT '';
";

/// Whatever else the server keeps about somebody, as JSON: the status they set
/// beside their name lives there.
///
/// On the column, not the version, for the reason migration 7 gives.
const MIGRATION_17: &str = "
ALTER TABLE users ADD COLUMN props TEXT NOT NULL DEFAULT '{}';
";

/// What this install has been told to do, as opposed to what the server says.
///
/// Apart from `preferences`, which holds the reader's settings on the server
/// and is replaced from it on every sync -- anything local written there would
/// last until the next one. These are decisions about this copy of the program
/// on this machine: how text is drawn, and whatever else comes.
///
/// No reader on the row. A preference belongs to an account and follows it
/// between machines; this belongs to the machine, and the one thing in it so
/// far is about the panel the window is displayed on.
const MIGRATION_10: &str = "
CREATE TABLE IF NOT EXISTS settings (
    name  TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";

/// What a link the server left without a card turned out to be, looked up
/// here: a YouTube video's title and channel, or a linked picture's size.
/// `failed` keeps a link that could not be read from being asked again.
const MIGRATION_18: &str = "
CREATE TABLE IF NOT EXISTS link_previews (
    url     TEXT PRIMARY KEY,
    title   TEXT NOT NULL DEFAULT '',
    author  TEXT NOT NULL DEFAULT '',
    width   INTEGER NOT NULL DEFAULT 0,
    height  INTEGER NOT NULL DEFAULT 0,
    format  TEXT NOT NULL DEFAULT '',
    failed  INTEGER NOT NULL DEFAULT 0
);
";

fn migrate(connection: &Connection) -> rusqlite::Result<()> {
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;

    // The version is not trusted on its own. A build that carried
    // `TARGET_VERSION = 4` without yet running migration 4 stamped the database
    // as migrated and left it without a `threads` table -- after which the
    // version gate skipped the migration forever, and every thread query failed
    // with "no such table". Every migration is written to be idempotent
    // (`IF NOT EXISTS`), so the cheap fix is to also check that what a version
    // claims is actually there.
    let missing = missing_tables(connection)?;
    let absent_columns = missing_columns(connection)?;
    if version >= TARGET_VERSION && missing.is_empty() && absent_columns.is_empty() {
        return Ok(());
    }
    if !absent_columns.is_empty() {
        tracing::warn!(
            version,
            missing = absent_columns.join(","),
            "a column the schema version claims is absent; adding it"
        );
    }
    if !missing.is_empty() {
        tracing::warn!(
            version,
            missing = missing.join(","),
            "the schema version claims more than the database holds; repairing"
        );
    }
    if version < 1 {
        connection.execute_batch(MIGRATION_1)?;
    }
    if version < 2 {
        connection.execute_batch(MIGRATION_2)?;
    }
    if version < 3 {
        connection.execute_batch(MIGRATION_3)?;
    }
    if version < 4 || missing.iter().any(|name| name == "threads") {
        connection.execute_batch(MIGRATION_4)?;
    }
    if version < 5 || missing.iter().any(|name| name == "sidebar_categories") {
        connection.execute_batch(MIGRATION_5)?;
    }
    if version < 6 || missing.iter().any(|name| name == "custom_emoji") {
        connection.execute_batch(MIGRATION_6)?;
    }
    // Keyed on the column being absent rather than on the version: `ADD COLUMN`
    // is not idempotent, so asking first is the only safe form.
    if absent_columns.iter().any(|name| name == "posts.is_pinned") {
        connection.execute_batch(MIGRATION_7)?;
    }
    if version < 8 || missing.iter().any(|name| name == "left_off") {
        connection.execute_batch(MIGRATION_8)?;
    }
    if version < 9 || missing.iter().any(|name| name == "drafts") {
        connection.execute_batch(MIGRATION_9)?;
    }
    if version < 10 || missing.iter().any(|name| name == "settings") {
        connection.execute_batch(MIGRATION_10)?;
    }
    // On the column, not the version, for the reason migration 7 gives.
    if absent_columns.iter().any(|name| name == "drafts.files") {
        connection.execute_batch(MIGRATION_11)?;
    }
    if absent_columns.iter().any(|name| name == "users.position") {
        connection.execute_batch(MIGRATION_13)?;
    }
    if version < 12 || missing.iter().any(|name| name == "row_heights") {
        connection.execute_batch(MIGRATION_12)?;
    }
    if version < 14 || missing.iter().any(|name| name == "channel_about") {
        connection.execute_batch(MIGRATION_14)?;
    }
    // On the column, not the version, for the reason migration 7 gives.
    if absent_columns
        .iter()
        .any(|name| name == "threads.participants")
    {
        connection.execute_batch(MIGRATION_15)?;
    }
    if version < 16 {
        connection.execute_batch(MIGRATION_16)?;
    }
    if absent_columns.iter().any(|name| name == "users.props") {
        connection.execute_batch(MIGRATION_17)?;
    }
    if version < 18 || missing.iter().any(|name| name == "link_previews") {
        connection.execute_batch(MIGRATION_18)?;
    }
    connection.pragma_update(None, "user_version", TARGET_VERSION)?;
    tracing::info!(from = version, to = TARGET_VERSION, "store migrated");
    Ok(())
}
