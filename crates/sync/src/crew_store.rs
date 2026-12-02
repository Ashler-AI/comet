//! Crew: opening a `docs.sqlite3` that Crew 0.2.x wrote, so an existing Crew
//! install upgrades in place (docs/crew/zgx-upgrade-plan.md, A.1).
//!
//! Crew and upstream share their first six migrations, then numbered on
//! differently:
//! - Crew's 7–10: `crew_commands`, `legacy_crew_records`, `crew_directory_state`,
//!   `processed_commands.outcome`.
//! - Upstream's 7–12: `chat_inbox`, `held_sends`, `snapshot_deltas` and two of
//!   its columns, `row_deltas`.
//!
//! Both record migrations by number in `schema_migrations` and skip up to the
//! highest. So a Crew store at 10 skipped upstream's 7–10 here and failed at 11
//! (a column on a table it never made): the engine didn't start.
//!
//! - A store Crew numbered gets upstream's since the fork, once ([`reconcile`]).
//!   They re-run safely (upstream's own pre-release builds used these slots in
//!   another order), and its numbers then mean both.
//! - Crew's schema stays on every store ([`ensure_crew_schema`]). A rolled-back
//!   Crew 0.2.x finds numbers past its own and runs none of its migrations, so
//!   its tables must already be there.

use rusqlite::{Connection, params};

use super::{MIGRATIONS, StoreError, apply_migration, now_ms};

/// Upstream's migrations after the six it shares with Crew, by number. Each
/// re-runs safely (`IF NOT EXISTS`, `ADD COLUMN IF MISSING`).
const UPSTREAM_SINCE_FORK: std::ops::RangeInclusive<i64> = 7..=12;

/// Crew 0.2.x's schema after the shared six (Crew's `crates/sync/src/store.rs`,
/// migrations 7–10), in forms that re-run safely.
const CREW_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS crew_commands (
        command_id TEXT PRIMARY KEY,
        request BLOB NOT NULL,
        outcome BLOB
    ) STRICT;",
    "CREATE TABLE IF NOT EXISTS legacy_crew_records (
        doc_id TEXT NOT NULL,
        container TEXT NOT NULL,
        record_id TEXT NOT NULL,
        value BLOB NOT NULL,
        PRIMARY KEY(doc_id,container,record_id)
    ) STRICT;",
    "CREATE TABLE IF NOT EXISTS crew_directory_state (
        doc_id TEXT PRIMARY KEY,
        state TEXT NOT NULL
    ) STRICT;",
    "ADD COLUMN IF MISSING processed_commands outcome BLOB",
];

fn table_exists(conn: &Connection, table: &str) -> Result<bool, rusqlite::Error> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [table],
        |row| row.get(0),
    )
}

fn column_exists(conn: &Connection, table: &str, column: &str) -> Result<bool, rusqlite::Error> {
    Ok(conn
        .prepare(&format!("PRAGMA table_info(\"{table}\")"))?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?
        .iter()
        .any(|name| name == column))
}

/// Whether Crew numbered this store's migrations past the shared six: one of
/// its own is there, and upstream's last isn't.
fn crew_numbered(conn: &Connection) -> Result<bool, rusqlite::Error> {
    let crew = table_exists(conn, "crew_commands")?
        || table_exists(conn, "legacy_crew_records")?
        || table_exists(conn, "crew_directory_state")?
        || (table_exists(conn, "processed_commands")?
            && column_exists(conn, "processed_commands", "outcome")?);
    Ok(crew && !table_exists(conn, "row_deltas")?)
}

/// Before upstream's migrations run: a store Crew numbered gets upstream's
/// since the fork, keeping Crew's schema, in one transaction. The loop that
/// follows then runs only what's newer.
pub(super) fn reconcile(conn: &mut Connection) -> Result<(), StoreError> {
    if !crew_numbered(conn)? {
        return Ok(());
    }
    let tx = conn.transaction()?;
    for version in UPSTREAM_SINCE_FORK {
        apply_migration(&tx, MIGRATIONS[(version - 1) as usize])?;
        tx.execute(
            "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            params![version, now_ms()],
        )?;
    }
    for sql in CREW_SCHEMA {
        apply_migration(&tx, sql)?;
    }
    tx.commit()?;
    tracing::info!("docs store: written by Crew 0.2; upstream's migrations since the fork applied, Crew's schema kept");
    Ok(())
}

/// After upstream's migrations, on every store: Crew 0.2.x's schema, for a
/// rollback (see the module's notes).
pub(super) fn ensure_crew_schema(conn: &mut Connection) -> Result<(), StoreError> {
    let tx = conn.transaction()?;
    for sql in CREW_SCHEMA {
        apply_migration(&tx, sql)?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::DocsStore;
    use super::*;

    /// Crew 0.2.160's migrations 7–10 exactly as it ran them (Crew main
    /// `b5621e7af`, `crates/sync/src/store.rs`). Its 1–6 are this build's.
    const CREW_0_2_160: &[&str] = &[
        "CREATE TABLE crew_commands (
        command_id TEXT PRIMARY KEY,
        request BLOB NOT NULL,
        outcome BLOB
    ) STRICT;",
        "CREATE TABLE legacy_crew_records (
        doc_id TEXT NOT NULL,
        container TEXT NOT NULL,
        record_id TEXT NOT NULL,
        value BLOB NOT NULL,
        PRIMARY KEY(doc_id,container,record_id)
    ) STRICT;",
        "CREATE TABLE crew_directory_state (
        doc_id TEXT PRIMARY KEY,
        state TEXT NOT NULL
    ) STRICT;",
        "ALTER TABLE processed_commands ADD COLUMN outcome BLOB;",
    ];

    fn crew_migrations() -> Vec<&'static str> {
        MIGRATIONS[..6].iter().copied().chain(CREW_0_2_160.iter().copied()).collect()
    }

    /// A `docs.sqlite3` as Crew 0.2.x leaves it after `applied` of its ten
    /// migrations, with a row in each table it has.
    fn crew_store(dir: &Path, applied: usize) {
        let conn = Connection::open(dir.join("docs.sqlite3")).unwrap();
        conn.execute_batch(
            "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL) STRICT",
        )
        .unwrap();
        for (index, sql) in crew_migrations().into_iter().take(applied).enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.execute("INSERT INTO schema_migrations VALUES (?1, 0)", [index as i64 + 1]).unwrap();
        }
        conn.execute("INSERT INTO snapshots (doc_id, bytes, saved_at) VALUES ('chat-a', x'01', 1)", [])
            .unwrap();
        if applied >= 7 {
            conn.execute("INSERT INTO crew_commands VALUES ('scaffold-create-a', x'02', NULL)", []).unwrap();
        }
        if applied >= 8 {
            conn.execute("INSERT INTO legacy_crew_records VALUES ('chat-a', 'annotations', 'note-a', x'03')", [])
                .unwrap();
        }
        if applied >= 9 {
            conn.execute("INSERT INTO crew_directory_state VALUES ('chat-a', 'published')", []).unwrap();
        }
        if applied >= 10 {
            conn.execute("INSERT INTO processed_commands VALUES ('relay-a', 5, x'04')", []).unwrap();
        }
    }

    fn open(dir: &Path) -> Connection {
        Connection::open(dir.join("docs.sqlite3")).unwrap()
    }

    fn max_version(conn: &Connection) -> i64 {
        conn.query_row("SELECT MAX(version) FROM schema_migrations", [], |row| row.get(0)).unwrap()
    }

    /// Both lines' tables and columns, after anything this build opened.
    fn assert_both_schemas(conn: &Connection) {
        for table in [
            "chat_inbox", "held_sends", "snapshot_deltas", "row_deltas",
            "crew_commands", "legacy_crew_records", "crew_directory_state",
        ] {
            assert!(table_exists(conn, table).unwrap(), "{table} missing");
        }
        for (table, column) in [
            ("snapshot_deltas", "base_saved_at"), ("snapshot_deltas", "seq"), ("processed_commands", "outcome"),
        ] {
            assert!(column_exists(conn, table, column).unwrap(), "{table}.{column} missing");
        }
    }

    #[test]
    fn a_store_crew_0_2_160_left_opens_with_nothing_lost() {
        let dir = tempfile::tempdir().unwrap();
        crew_store(dir.path(), 10);
        drop(DocsStore::open(dir.path()).unwrap());
        let conn = open(dir.path());
        assert_both_schemas(&conn);
        assert_eq!(max_version(&conn), MIGRATIONS.len() as i64);
        let blob = |sql: &str| conn.query_row(sql, [], |row| row.get::<_, Vec<u8>>(0)).unwrap();
        assert_eq!(blob("SELECT bytes FROM snapshots WHERE doc_id = 'chat-a'"), [1]);
        assert_eq!(blob("SELECT request FROM crew_commands WHERE command_id = 'scaffold-create-a'"), [2]);
        assert_eq!(blob("SELECT value FROM legacy_crew_records WHERE record_id = 'note-a'"), [3]);
        assert_eq!(blob("SELECT outcome FROM processed_commands WHERE command_id = 'relay-a'"), [4]);
        let state: String = conn
            .query_row("SELECT state FROM crew_directory_state WHERE doc_id = 'chat-a'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(state, "published");
        // Opened again: nothing to do, nothing changes.
        drop(conn);
        drop(DocsStore::open(dir.path()).unwrap());
        assert_eq!(max_version(&open(dir.path())), MIGRATIONS.len() as i64);
    }

    /// Stores from older Crews, part way through Crew's migrations, and from
    /// before them (only the shared six).
    #[test]
    fn a_store_from_any_earlier_crew_opens_with_both_schemas() {
        for applied in 6..=10 {
            let dir = tempfile::tempdir().unwrap();
            crew_store(dir.path(), applied);
            drop(DocsStore::open(dir.path()).unwrap_or_else(|error| panic!("{applied}: {error}")));
            let conn = open(dir.path());
            assert_both_schemas(&conn);
            assert_eq!(max_version(&conn), MIGRATIONS.len() as i64, "{applied}");
        }
    }

    /// A rollback: Crew 0.2.160 runs its migrations as `migrate` does (skip
    /// up to the highest), then reads and writes its own tables.
    #[test]
    fn crew_0_2_160_opens_the_store_again_after_the_upgrade() {
        for upgraded_from in [Some(10), Some(6), None] {
            let dir = tempfile::tempdir().unwrap();
            if let Some(applied) = upgraded_from {
                crew_store(dir.path(), applied);
            }
            drop(DocsStore::open(dir.path()).unwrap());
            let mut conn = open(dir.path());
            let current = max_version(&conn);
            for (index, sql) in crew_migrations().into_iter().enumerate() {
                if index as i64 + 1 > current {
                    let tx = conn.transaction().unwrap();
                    tx.execute_batch(sql).unwrap();
                    tx.commit().unwrap();
                }
            }
            conn.execute("INSERT INTO crew_commands VALUES ('after-rollback', x'05', NULL)", []).unwrap();
            conn.execute("INSERT INTO legacy_crew_records VALUES ('chat-b', 'c', 'r', x'06')", []).unwrap();
            conn.execute("INSERT INTO crew_directory_state VALUES ('chat-b', 'pending')", []).unwrap();
            conn.execute("INSERT INTO processed_commands VALUES ('relay-b', 6, x'07')", []).unwrap();
        }
    }

    /// If upstream rewrites one of these, reconciling a Crew store could
    /// fail or skip it: this says so first.
    #[test]
    fn upstream_s_migrations_since_the_fork_re_run_safely() {
        assert!(MIGRATIONS.len() as i64 >= *UPSTREAM_SINCE_FORK.end());
        for version in UPSTREAM_SINCE_FORK {
            let sql = MIGRATIONS[(version - 1) as usize];
            let rerunnable = sql.starts_with("ADD COLUMN IF MISSING ")
                || sql.matches("CREATE ").count() == sql.matches(" IF NOT EXISTS ").count();
            assert!(rerunnable, "migration {version} doesn't re-run safely:\n{sql}");
        }
        // And twice over a store that has them all.
        let dir = tempfile::tempdir().unwrap();
        drop(DocsStore::open(dir.path()).unwrap());
        let mut conn = open(dir.path());
        for _ in 0..2 {
            let tx = conn.transaction().unwrap();
            for version in UPSTREAM_SINCE_FORK {
                apply_migration(&tx, MIGRATIONS[(version - 1) as usize]).unwrap();
            }
            tx.commit().unwrap();
        }
    }
}
