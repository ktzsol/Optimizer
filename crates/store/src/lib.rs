//! SQLite persistence: what the app has seen before (to flag changes) and, for mutating
//! actions, an append-only journal written *before* the action is applied.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

pub use rusqlite::Error;
pub type Result<T> = std::result::Result<T, Error>;

/// Version of the on-disk schema, stored in `PRAGMA user_version`. Equals `MIGRATIONS.len()`.
pub const SCHEMA_VERSION: i32 = 1;

/// `MIGRATIONS[i]` upgrades a database from version `i` to `i + 1`. Append one entry per schema
/// change and bump `SCHEMA_VERSION`; never edit an entry that has shipped.
const MIGRATIONS: &[&str] = &[SCHEMA];

/// Why a database file could not be opened.
#[derive(Debug)]
pub enum OpenError {
    /// The file is not a usable SQLite database.
    Corrupt(String),
    /// The file was written by a newer version of the app; it must not be touched.
    NewerVersion { found: i32, supported: i32 },
    Other(Error),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Corrupt(m) => write!(f, "database is corrupt: {m}"),
            Self::NewerVersion { found, supported } => {
                write!(f, "database schema version {found} is newer than the supported version {supported}")
            }
            Self::Other(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for OpenError {}

impl From<Error> for OpenError {
    fn from(e: Error) -> Self {
        use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
        match &e {
            Error::SqliteFailure(f, _) if matches!(f.code, DatabaseCorrupt | NotADatabase) => Self::Corrupt(e.to_string()),
            _ => Self::Other(e),
        }
    }
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS startup_seen (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    cmd_hash   TEXT NOT NULL,
    first_seen INTEGER NOT NULL,
    last_seen  INTEGER NOT NULL,
    changed_at INTEGER,
    present    INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS journal (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    at          INTEGER NOT NULL,
    kind        TEXT NOT NULL,
    target_id   TEXT NOT NULL,
    detail      TEXT NOT NULL,
    status      TEXT NOT NULL,
    finished_at INTEGER,
    message     TEXT
);
CREATE TABLE IF NOT EXISTS vendor_cache(key TEXT PRIMARY KEY, fetched_at INTEGER NOT NULL, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS tweak_baseline(target TEXT PRIMARY KEY, tweak_id TEXT NOT NULL, original TEXT NOT NULL, captured_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS tweak_restored(target TEXT PRIMARY KEY, tweak_id TEXT NOT NULL, previous TEXT NOT NULL, restored_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS interrupt_baseline(device_id TEXT NOT NULL, field TEXT NOT NULL, original INTEGER, captured_at INTEGER NOT NULL, PRIMARY KEY(device_id, field));
";

const BASELINE_KEY: &str = "startup_baseline_at";

/// SQLite integers are signed 64-bit; timestamps never get near the limit.
fn sql_ts(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn baseline_from_row(r: &rusqlite::Row<'_>) -> Result<BaselineRow> {
    Ok(BaselineRow {
        target: r.get(0)?,
        tweak_id: r.get(1)?,
        original: r.get(2)?,
        captured_at: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
    })
}

fn restored_from_row(r: &rusqlite::Row<'_>) -> Result<RestoredRow> {
    Ok(RestoredRow {
        target: r.get(0)?,
        tweak_id: r.get(1)?,
        previous: r.get(2)?,
        restored_at: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
    })
}

/// One entry as observed in a scan.
#[derive(Debug, Clone)]
pub struct Observed {
    pub id: String,
    pub name: String,
    /// Hash of the registered command, to detect an existing entry being repointed.
    pub cmd_hash: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeenInfo {
    pub first_seen: u64,
    pub changed_at: Option<u64>,
    /// Absent at the previous scan and back now.
    pub reappeared: bool,
}

#[derive(Debug, Clone)]
pub struct StartupDiff {
    /// Seconds since the epoch of the very first scan, whose entries are the baseline.
    pub baseline_at: u64,
    /// True only for the scan that created the baseline.
    pub is_baseline: bool,
    pub seen: HashMap<String, SeenInfo>,
    /// Present at the previous scan, gone now.
    pub removed: u32,
}

/// A journal row. `status` moves `pending` -> `ok` | `failed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalRow {
    pub id: i64,
    pub at: u64,
    pub kind: String,
    pub target_id: String,
    pub detail: String,
    pub status: String,
    pub finished_at: Option<u64>,
    pub message: Option<String>,
}

/// The value a tweak's target had before this app first changed it (`original` is opaque JSON).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineRow {
    pub target: String,
    pub tweak_id: String,
    pub original: String,
    pub captured_at: u64,
}

/// What a target held, set outside this app, before "Restore Windows default" replaced it
/// (`previous` is opaque JSON). Apply puts it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredRow {
    pub target: String,
    pub tweak_id: String,
    pub previous: String,
    pub restored_at: u64,
}

/// The value of one interrupt setting before this app first changed it (`None` = it was not set).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrqBaselineRow {
    pub device_id: String,
    pub field: String,
    pub original: Option<u64>,
    pub captured_at: u64,
}

/// One database connection shared by every service that writes history or the journal.
pub type SharedStore = std::sync::Arc<std::sync::Mutex<Store>>;

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> std::result::Result<Self, OpenError> {
        if let Some(parent) = path.parent() {
            // A missing directory surfaces as an open error just below if this fails.
            let _ = std::fs::create_dir_all(parent);
        }
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?).map_err(|e| match e {
            OpenError::Other(e) => e,
            other => Error::InvalidParameterName(other.to_string()),
        })
    }

    fn init(mut conn: Connection) -> std::result::Result<Self, OpenError> {
        conn.execute_batch("PRAGMA busy_timeout = 5000; PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;")?;
        let check: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        if check != "ok" {
            return Err(OpenError::Corrupt(check));
        }
        let found: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if found > SCHEMA_VERSION {
            return Err(OpenError::NewerVersion { found, supported: SCHEMA_VERSION });
        }
        // Version 0 is either a brand-new file or one created before versioning (same tables).
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(usize::try_from(found).unwrap_or(0)) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", i32::try_from(i + 1).unwrap_or(SCHEMA_VERSION))?;
            tx.commit()?;
        }
        // Idempotent; restores any table that went missing.
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn })
    }

    /// A small named value from the `meta` table.
    pub fn meta_get(&self, key: &str) -> Result<Option<String>> {
        self.conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get::<_, String>(0)).optional()
    }

    /// Sets a named value in the `meta` table, replacing any previous one.
    pub fn meta_set(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Removes a named value from the `meta` table. Ok when it is absent.
    pub fn meta_remove(&self, key: &str) -> Result<()> {
        self.conn.execute("DELETE FROM meta WHERE key = ?1", [key])?;
        Ok(())
    }

    /// Records a startup scan and reports what changed versus history.
    pub fn record_startup_scan(&mut self, now: u64, entries: &[Observed]) -> Result<StartupDiff> {
        let tx = self.conn.transaction()?;
        let diff = Self::startup_scan_in(&tx, now, entries)?;
        tx.commit()?;
        Ok(diff)
    }

    /// The diff `record_startup_scan` would return right now, without saving anything.
    pub fn preview_startup_scan(&mut self, now: u64, entries: &[Observed]) -> Result<StartupDiff> {
        let tx = self.conn.transaction()?;
        let diff = Self::startup_scan_in(&tx, now, entries)?;
        tx.rollback()?;
        Ok(diff)
    }

    fn startup_scan_in(tx: &rusqlite::Transaction<'_>, now: u64, entries: &[Observed]) -> Result<StartupDiff> {
        let existing_baseline: Option<u64> = tx
            .query_row("SELECT value FROM meta WHERE key = ?1", [BASELINE_KEY], |r| r.get::<_, String>(0))
            .optional()?
            .and_then(|v| v.parse().ok());
        let is_baseline = existing_baseline.is_none();
        let baseline_at = existing_baseline.unwrap_or(now);
        if is_baseline {
            tx.execute("INSERT INTO meta (key, value) VALUES (?1, ?2)", params![BASELINE_KEY, baseline_at.to_string()])?;
        }

        let previously_present: HashSet<String> = {
            let mut stmt = tx.prepare("SELECT id FROM startup_seen WHERE present = 1")?;
            stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<Result<_>>()?
        };

        let mut seen = HashMap::with_capacity(entries.len());
        let mut current: HashSet<&str> = HashSet::with_capacity(entries.len());
        for entry in entries {
            current.insert(&entry.id);
            let row: Option<(String, i64, Option<i64>, i64)> = tx
                .query_row(
                    "SELECT cmd_hash, first_seen, changed_at, present FROM startup_seen WHERE id = ?1",
                    [&entry.id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;

            let info = match row {
                None => {
                    tx.execute(
                        "INSERT INTO startup_seen (id, name, cmd_hash, first_seen, last_seen) VALUES (?1, ?2, ?3, ?4, ?4)",
                        params![entry.id, entry.name, entry.cmd_hash, sql_ts(now)],
                    )?;
                    SeenInfo { first_seen: now, changed_at: None, reappeared: false }
                }
                Some((old_hash, first_seen, changed_at, present)) => {
                    let changed_at = if old_hash == entry.cmd_hash { changed_at } else { Some(sql_ts(now)) };
                    tx.execute(
                        "UPDATE startup_seen SET name = ?2, cmd_hash = ?3, last_seen = ?4, changed_at = ?5, present = 1 WHERE id = ?1",
                        params![entry.id, entry.name, entry.cmd_hash, sql_ts(now), changed_at],
                    )?;
                    SeenInfo {
                        first_seen: first_seen as u64,
                        changed_at: changed_at.map(|c| c as u64),
                        reappeared: present == 0,
                    }
                }
            };
            seen.insert(entry.id.clone(), info);
        }

        let gone: Vec<&String> = previously_present.iter().filter(|id| !current.contains(id.as_str())).collect();
        for id in &gone {
            tx.execute("UPDATE startup_seen SET present = 0 WHERE id = ?1", [id])?;
        }
        Ok(StartupDiff { baseline_at, is_baseline, seen, removed: gone.len() as u32 })
    }

    /// Appends a `pending` journal row and returns its id. Call before applying the action.
    pub fn journal_begin(&self, now: u64, kind: &str, target_id: &str, detail: &str) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO journal (at, kind, target_id, detail, status) VALUES (?1, ?2, ?3, ?4, 'pending')",
            params![sql_ts(now), kind, target_id, detail],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Marks a journal row `ok` or `failed`.
    pub fn journal_finish(&self, id: i64, now: u64, ok: bool, message: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE journal SET status = ?2, finished_at = ?3, message = ?4 WHERE id = ?1",
            params![id, if ok { "ok" } else { "failed" }, sql_ts(now), message],
        )?;
        Ok(())
    }

    /// Marks every row still `pending` as `interrupted`. Call once at startup: any pending row
    /// then belongs to a run that ended before finishing its action. Returns how many changed.
    pub fn journal_interrupt_pending(&self, now: u64) -> Result<usize> {
        self.conn.execute(
            "UPDATE journal SET status = 'interrupted', finished_at = ?1, \
             message = 'The app stopped before this change finished; check whether it was applied' \
             WHERE status = 'pending'",
            params![sql_ts(now)],
        )
    }

    /// Most recent journal rows whose kind starts with `kind_prefix` (e.g. `startup.`; an empty
    /// prefix matches everything), newest first.
    /// Cached vendor lookup as `(fetched_at, body)`.
    pub fn cache_get(&self, key: &str) -> Result<Option<(u64, String)>> {
        self.conn
            .query_row("SELECT fetched_at, body FROM vendor_cache WHERE key = ?1", [key], |r| {
                Ok((u64::try_from(r.get::<_, i64>(0)?).unwrap_or(0), r.get::<_, String>(1)?))
            })
            .optional()
    }

    /// Inserts or replaces a cached vendor lookup.
    pub fn cache_put(&self, key: &str, now: u64, body: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO vendor_cache (key, fetched_at, body) VALUES (?1, ?2, ?3) \
             ON CONFLICT(key) DO UPDATE SET fetched_at = excluded.fetched_at, body = excluded.body",
            params![key, sql_ts(now), body],
        )?;
        Ok(())
    }

    /// Reads one app setting.
    pub fn setting_get(&self, key: &str) -> Result<Option<String>> {
        self.conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get::<_, String>(0)).optional()
    }

    /// Inserts or overwrites one app setting.
    pub fn setting_set(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// The saved original for one tweak target, if the app has changed it.
    pub fn baseline_get(&self, target: &str) -> Result<Option<BaselineRow>> {
        self.conn
            .query_row(
                "SELECT target, tweak_id, original, captured_at FROM tweak_baseline WHERE target = ?1",
                [target],
                baseline_from_row,
            )
            .optional()
    }

    /// Saves an original unless one already exists (the first original always wins).
    /// Returns true when the row was inserted.
    pub fn baseline_insert_if_absent(&self, row: &BaselineRow) -> Result<bool> {
        let changed = self.conn.execute(
            "INSERT OR IGNORE INTO tweak_baseline (target, tweak_id, original, captured_at) VALUES (?1, ?2, ?3, ?4)",
            params![row.target, row.tweak_id, row.original, sql_ts(row.captured_at)],
        )?;
        Ok(changed > 0)
    }

    /// Overwrites the saved original of an existing row (its capture time and tweak stay).
    /// Returns true when a row changed.
    pub fn baseline_replace_original(&self, target: &str, original: &str) -> Result<bool> {
        let changed =
            self.conn.execute("UPDATE tweak_baseline SET original = ?2 WHERE target = ?1", params![target, original])?;
        Ok(changed > 0)
    }

    pub fn baseline_remove(&self, target: &str) -> Result<()> {
        self.conn.execute("DELETE FROM tweak_baseline WHERE target = ?1", [target])?;
        Ok(())
    }

    pub fn baseline_all(&self) -> Result<Vec<BaselineRow>> {
        let mut stmt =
            self.conn.prepare("SELECT target, tweak_id, original, captured_at FROM tweak_baseline ORDER BY target")?;
        let rows = stmt.query_map([], baseline_from_row)?;
        rows.collect()
    }

    /// Saves (or replaces) the value a "Restore Windows default" overwrote.
    pub fn restored_put(&self, row: &RestoredRow) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO tweak_restored (target, tweak_id, previous, restored_at) VALUES (?1, ?2, ?3, ?4)",
            params![row.target, row.tweak_id, row.previous, sql_ts(row.restored_at)],
        )?;
        Ok(())
    }

    pub fn restored_get(&self, target: &str) -> Result<Option<RestoredRow>> {
        self.conn
            .query_row(
                "SELECT target, tweak_id, previous, restored_at FROM tweak_restored WHERE target = ?1",
                [target],
                restored_from_row,
            )
            .optional()
    }

    pub fn restored_remove(&self, target: &str) -> Result<()> {
        self.conn.execute("DELETE FROM tweak_restored WHERE target = ?1", [target])?;
        Ok(())
    }

    pub fn restored_all(&self) -> Result<Vec<RestoredRow>> {
        let mut stmt =
            self.conn.prepare("SELECT target, tweak_id, previous, restored_at FROM tweak_restored ORDER BY target")?;
        let rows = stmt.query_map([], restored_from_row)?;
        rows.collect()
    }

    /// Saves an interrupt original unless one already exists (the first original always wins).
    /// Returns true when the row was inserted.
    pub fn irq_baseline_insert_if_absent(&self, row: &IrqBaselineRow) -> Result<bool> {
        let changed = self.conn.execute(
            "INSERT OR IGNORE INTO interrupt_baseline (device_id, field, original, captured_at) VALUES (?1, ?2, ?3, ?4)",
            params![row.device_id, row.field, row.original.map(u64::cast_signed),sql_ts(row.captured_at)],
        )?;
        Ok(changed > 0)
    }

    pub fn irq_baseline_all(&self) -> Result<Vec<IrqBaselineRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT device_id, field, original, captured_at FROM interrupt_baseline ORDER BY device_id, field",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(IrqBaselineRow {
                device_id: r.get(0)?,
                field: r.get(1)?,
                original: r.get::<_, Option<i64>>(2)?.map(i64::cast_unsigned),
                captured_at: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
            })
        })?;
        rows.collect()
    }

    pub fn irq_baseline_delete(&self, device_id: &str, field: &str) -> Result<()> {
        self.conn.execute("DELETE FROM interrupt_baseline WHERE device_id = ?1 AND field = ?2", params![device_id, field])?;
        Ok(())
    }

    pub fn journal_get(&self, id: i64) -> Result<Option<JournalRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, at, kind, target_id, detail, status, finished_at, message FROM journal WHERE id = ?1",
        )?;
        let mut rows = stmt.query_map(params![id], |r| {
            Ok(JournalRow {
                id: r.get(0)?,
                at: r.get::<_, i64>(1)? as u64,
                kind: r.get(2)?,
                target_id: r.get(3)?,
                detail: r.get(4)?,
                status: r.get(5)?,
                finished_at: r.get::<_, Option<i64>>(6)?.map(|v| v as u64),
                message: r.get(7)?,
            })
        })?;
        rows.next().transpose()
    }

    pub fn journal_recent(&self, kind_prefix: &str, limit: u32) -> Result<Vec<JournalRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, at, kind, target_id, detail, status, finished_at, message FROM journal \
             WHERE substr(kind, 1, length(?1)) = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![kind_prefix, limit], |r| {
            Ok(JournalRow {
                id: r.get(0)?,
                at: r.get::<_, i64>(1)? as u64,
                kind: r.get(2)?,
                target_id: r.get(3)?,
                detail: r.get(4)?,
                status: r.get(5)?,
                finished_at: r.get::<_, Option<i64>>(6)?.map(|v| v as u64),
                message: r.get(7)?,
            })
        })?;
        rows.collect()
    }
}

/// Copies the old data folder into the new (admin-only) one, once. Never fails startup: errors are logged.
///
/// Only runs when `new_dir` has no database yet and `old_dir` has one. The old database is
/// consolidated with `VACUUM INTO` (folds in the WAL), its `backups` are copied without
/// overwriting, and the old file is renamed `optimizer.db.migrated` (its -wal/-shm are left).
pub fn migrate_legacy(old_dir: &Path, new_dir: &Path) {
    let old_db = old_dir.join("optimizer.db");
    let new_db = new_dir.join("optimizer.db");
    if new_db.exists() || !old_db.is_file() {
        return;
    }
    if let Err(e) = migrate_inner(old_dir, new_dir, &old_db, &new_db) {
        eprintln!("could not migrate the old data folder, starting fresh: {e}");
    }
}

fn migrate_inner(old_dir: &Path, new_dir: &Path, old_db: &Path, new_db: &Path) -> std::result::Result<(), String> {
    std::fs::create_dir_all(new_dir).map_err(|e| e.to_string())?;
    let copy = || -> Result<()> {
        let conn = Connection::open_with_flags(old_db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.execute("VACUUM INTO ?1", [new_db.to_string_lossy().as_ref()])?;
        Ok(())
    };
    if let Err(e) = copy() {
        // Never leave a half-written database that would be taken for the real one.
        let _ = std::fs::remove_file(new_db);
        return Err(e.to_string());
    }
    if let Err(e) = copy_missing(&old_dir.join("backups"), &new_dir.join("backups")) {
        eprintln!("could not copy old backups: {e}");
    }
    let mut renamed = old_db.as_os_str().to_owned();
    renamed.push(".migrated");
    std::fs::rename(old_db, renamed).map_err(|e| format!("copied, but could not rename the old database: {e}"))
}

/// Recursively copies `from` into `to`, skipping files that already exist.
fn copy_missing(from: &Path, to: &Path) -> std::io::Result<()> {
    if !from.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_missing(&entry.path(), &target)?;
        } else if kind.is_file() && !target.exists() {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_remove_deletes_a_value_and_accepts_an_absent_key() {
        let s = Store::open_in_memory().unwrap();
        s.meta_set("k", "v").unwrap();
        assert_eq!(s.meta_get("k").unwrap().as_deref(), Some("v"));
        s.meta_remove("k").unwrap();
        assert_eq!(s.meta_get("k").unwrap(), None);
        s.meta_remove("k").unwrap();
        s.meta_remove("never-set").unwrap();
    }

    #[test]
    fn migration_moves_the_database_and_copies_backups_once() {
        let root = tempfile_dir("migrate");
        let (old, new) = (root.join("old"), root.join("new"));
        std::fs::create_dir_all(old.join("backups")).unwrap();
        std::fs::write(old.join("backups").join("a.reg"), "old").unwrap();
        {
            let conn = Connection::open(old.join("optimizer.db")).unwrap();
            conn.execute_batch("CREATE TABLE t(x); INSERT INTO t VALUES (42);").unwrap();
        }
        migrate_legacy(&old, &new);

        let conn = Connection::open(new.join("optimizer.db")).unwrap();
        assert_eq!(conn.query_row("SELECT x FROM t", [], |r| r.get::<_, i64>(0)).unwrap(), 42);
        assert_eq!(std::fs::read_to_string(new.join("backups").join("a.reg")).unwrap(), "old");
        assert!(!old.join("optimizer.db").exists());
        assert!(old.join("optimizer.db.migrated").exists());

        // An existing new database means nothing is migrated again.
        std::fs::write(old.join("optimizer.db"), "stray").unwrap();
        migrate_legacy(&old, &new);
        assert!(old.join("optimizer.db").exists());
    }

    #[test]
    fn schema_version_matches_migrations() {
        assert_eq!(usize::try_from(SCHEMA_VERSION).unwrap(), MIGRATIONS.len());
    }

    fn user_version(path: &Path) -> i32 {
        Connection::open(path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn fresh_file_is_versioned_and_reopening_is_idempotent() {
        let dir = tempfile_dir("fresh");
        let path = dir.join("o.db");
        drop(Store::open(&path).unwrap());
        assert_eq!(user_version(&path), SCHEMA_VERSION);
        drop(Store::open(&path).unwrap());
        assert_eq!(user_version(&path), SCHEMA_VERSION);
    }

    #[test]
    fn newer_version_is_refused() {
        let dir = tempfile_dir("newer");
        let path = dir.join("o.db");
        Connection::open(&path).unwrap().pragma_update(None, "user_version", 99).unwrap();
        assert!(matches!(Store::open(&path), Err(OpenError::NewerVersion { found: 99, .. })));
        assert_eq!(user_version(&path), 99, "file left untouched");
    }

    #[test]
    fn garbage_file_is_corrupt() {
        let dir = tempfile_dir("garbage");
        let path = dir.join("o.db");
        std::fs::write(&path, vec![0xAB_u8; 8192]).unwrap();
        assert!(matches!(Store::open(&path), Err(OpenError::Corrupt(_))));
    }

    fn tempfile_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("optimizer-store-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn obs(id: &str, hash: &str) -> Observed {
        Observed { id: id.to_owned(), name: format!("name-{id}"), cmd_hash: hash.to_owned() }
    }

    #[test]
    fn first_scan_is_a_baseline() {
        let mut s = Store::open_in_memory().unwrap();
        let d = s.record_startup_scan(1_000, &[obs("a", "h1"), obs("b", "h2")]).unwrap();
        assert!(d.is_baseline);
        assert_eq!(d.baseline_at, 1_000);
        assert_eq!(d.removed, 0);
        assert_eq!(d.seen["a"].first_seen, 1_000);
    }

    #[test]
    fn later_scan_finds_new_entries_after_the_baseline() {
        let mut s = Store::open_in_memory().unwrap();
        s.record_startup_scan(1_000, &[obs("a", "h1")]).unwrap();
        let d = s.record_startup_scan(2_000, &[obs("a", "h1"), obs("b", "h2")]).unwrap();
        assert!(!d.is_baseline);
        assert_eq!(d.baseline_at, 1_000);
        assert_eq!(d.seen["a"].first_seen, 1_000);
        assert_eq!(d.seen["b"].first_seen, 2_000);
        assert!(d.seen["b"].first_seen > d.baseline_at);
    }

    #[test]
    fn a_preview_returns_the_diff_but_saves_nothing() {
        let mut s = Store::open_in_memory().unwrap();
        s.record_startup_scan(1_000, &[obs("a", "h1")]).unwrap();
        let p = s.preview_startup_scan(2_000, &[obs("a", "h1"), obs("b", "h2")]).unwrap();
        assert!(!p.is_baseline);
        assert_eq!(p.baseline_at, 1_000);
        assert_eq!(p.seen["b"].first_seen, 2_000);
        assert_eq!(p.removed, 0);
        // Nothing was stored: b is still unseen, so a record at 3_000 is the first to see it.
        let d = s.record_startup_scan(3_000, &[obs("a", "h1"), obs("b", "h2")]).unwrap();
        assert_eq!(d.seen["b"].first_seen, 3_000);
        assert_eq!(d.baseline_at, 1_000);
    }

    #[test]
    fn a_preview_on_an_empty_store_does_not_set_the_baseline() {
        let mut s = Store::open_in_memory().unwrap();
        let p = s.preview_startup_scan(1_000, &[obs("a", "h1")]).unwrap();
        assert!(p.is_baseline);
        let d = s.record_startup_scan(2_000, &[obs("a", "h1")]).unwrap();
        assert!(d.is_baseline);
        assert_eq!(d.baseline_at, 2_000);
    }

    #[test]
    fn new_status_persists_across_rescans() {
        let mut s = Store::open_in_memory().unwrap();
        s.record_startup_scan(1_000, &[obs("a", "h1")]).unwrap();
        s.record_startup_scan(2_000, &[obs("a", "h1"), obs("b", "h2")]).unwrap();
        let d = s.record_startup_scan(3_000, &[obs("a", "h1"), obs("b", "h2")]).unwrap();
        assert_eq!(d.seen["b"].first_seen, 2_000, "first_seen must not move on rescans");
    }

    #[test]
    fn repointed_command_is_marked_changed() {
        let mut s = Store::open_in_memory().unwrap();
        s.record_startup_scan(1_000, &[obs("a", "h1")]).unwrap();
        let d = s.record_startup_scan(2_000, &[obs("a", "h-evil")]).unwrap();
        assert_eq!(d.seen["a"].changed_at, Some(2_000));
        let again = s.record_startup_scan(3_000, &[obs("a", "h-evil")]).unwrap();
        assert_eq!(again.seen["a"].changed_at, Some(2_000), "change time is remembered");
    }

    #[test]
    fn removed_and_reappeared_entries_are_tracked() {
        let mut s = Store::open_in_memory().unwrap();
        s.record_startup_scan(1_000, &[obs("a", "h1"), obs("b", "h2")]).unwrap();
        let d = s.record_startup_scan(2_000, &[obs("a", "h1")]).unwrap();
        assert_eq!(d.removed, 1);
        let back = s.record_startup_scan(3_000, &[obs("a", "h1"), obs("b", "h2")]).unwrap();
        assert!(back.seen["b"].reappeared);
        assert!(!back.seen["a"].reappeared);
        assert_eq!(back.removed, 0);
    }

    #[test]
    fn journal_rows_move_from_pending_to_finished() {
        let s = Store::open_in_memory().unwrap();
        let id = s.journal_begin(10, "startup.toggle", "abc", "enabled -> disabled; prev=02000000").unwrap();
        let rows = s.journal_recent("", 5).unwrap();
        assert_eq!(rows[0].status, "pending");
        s.journal_finish(id, 11, true, "done").unwrap();
        let rows = s.journal_recent("", 5).unwrap();
        assert_eq!((rows[0].status.as_str(), rows[0].finished_at), ("ok", Some(11)));
        assert_eq!(rows[0].message.as_deref(), Some("done"));
    }

    #[test]
    fn journal_can_be_filtered_by_kind_prefix() {
        let s = Store::open_in_memory().unwrap();
        s.journal_begin(1, "startup.toggle", "a", "x").unwrap();
        s.journal_begin(2, "cleanup.run", "b", "y").unwrap();
        s.journal_begin(3, "cleanup.category", "c", "z").unwrap();
        let cleanup = s.journal_recent("cleanup.", 10).unwrap();
        assert_eq!(cleanup.iter().map(|r| r.target_id.as_str()).collect::<Vec<_>>(), ["c", "b"]);
        assert_eq!(s.journal_recent("startup.", 10).unwrap().len(), 1);
        assert_eq!(s.journal_recent("", 10).unwrap().len(), 3);
        // LIKE wildcards in a prefix are plain characters.
        assert!(s.journal_recent("%", 10).unwrap().is_empty());
    }

    #[test]
    fn pending_rows_from_a_dead_run_become_interrupted() {
        let s = Store::open_in_memory().unwrap();
        let stuck = s.journal_begin(10, "startup.toggle", "a", "x").unwrap();
        let done = s.journal_begin(11, "startup.toggle", "b", "y").unwrap();
        s.journal_finish(done, 12, true, "done").unwrap();

        assert_eq!(s.journal_interrupt_pending(100).unwrap(), 1);
        let rows = s.journal_recent("", 5).unwrap();
        let stuck_row = rows.iter().find(|r| r.id == stuck).unwrap();
        assert_eq!(stuck_row.status, "interrupted");
        assert!(stuck_row.message.as_deref().unwrap().contains("check whether"));
        assert_eq!(rows.iter().find(|r| r.id == done).unwrap().status, "ok", "finished rows are untouched");
        assert_eq!(s.journal_interrupt_pending(200).unwrap(), 0);
    }

    #[test]
    fn vendor_cache_roundtrip_and_overwrite() {
        let st = Store::open_in_memory().unwrap();
        assert_eq!(st.cache_get("k").unwrap(), None);
        st.cache_put("k", 100, "one").unwrap();
        assert_eq!(st.cache_get("k").unwrap(), Some((100, "one".to_owned())));
        st.cache_put("k", 200, "two").unwrap();
        assert_eq!(st.cache_get("k").unwrap(), Some((200, "two".to_owned())));
        assert_eq!(st.cache_get("other").unwrap(), None);
    }

    #[test]
    fn settings_round_trip_and_overwrite() {
        let st = Store::open_in_memory().unwrap();
        assert_eq!(st.setting_get("a").unwrap(), None);
        st.setting_set("a", "1").unwrap();
        assert_eq!(st.setting_get("a").unwrap(), Some("1".to_owned()));
        st.setting_set("a", "0").unwrap();
        assert_eq!(st.setting_get("a").unwrap(), Some("0".to_owned()));
        assert_eq!(st.setting_get("b").unwrap(), None);
    }

    #[test]
    fn restored_rows_put_replace_and_remove() {
        let s = Store::open_in_memory().unwrap();
        assert_eq!(s.restored_get("reg:x").unwrap(), None);
        let first = RestoredRow { target: "reg:x".into(), tweak_id: "t.a".into(), previous: "one".into(), restored_at: 5 };
        s.restored_put(&first).unwrap();
        assert_eq!(s.restored_get("reg:x").unwrap(), Some(first.clone()));
        let second = RestoredRow { previous: "two".into(), restored_at: 9, ..first.clone() };
        s.restored_put(&second).unwrap();
        assert_eq!(s.restored_get("reg:x").unwrap(), Some(second.clone()));
        assert_eq!(s.restored_all().unwrap(), vec![second]);
        s.restored_remove("reg:x").unwrap();
        s.restored_remove("reg:missing").unwrap();
        assert_eq!(s.restored_get("reg:x").unwrap(), None);
    }

    #[test]
    fn baseline_keeps_the_first_original() {
        let s = Store::open_in_memory().unwrap();
        assert_eq!(s.baseline_get("reg:x").unwrap(), None);
        let first = BaselineRow { target: "reg:x".into(), tweak_id: "t.a".into(), original: "one".into(), captured_at: 5 };
        assert!(s.baseline_insert_if_absent(&first).unwrap());
        let second = BaselineRow { original: "two".into(), captured_at: 9, ..first.clone() };
        assert!(!s.baseline_insert_if_absent(&second).unwrap());
        assert_eq!(s.baseline_get("reg:x").unwrap(), Some(first.clone()));
        let other = BaselineRow { target: "svc:y".into(), ..first.clone() };
        assert!(s.baseline_insert_if_absent(&other).unwrap());
        assert_eq!(s.baseline_all().unwrap().len(), 2);
        assert!(s.baseline_replace_original("reg:x", "three").unwrap());
        let replaced = s.baseline_get("reg:x").unwrap().unwrap();
        assert_eq!((replaced.original.as_str(), replaced.captured_at, replaced.tweak_id.as_str()), ("three", 5, "t.a"));
        assert!(!s.baseline_replace_original("reg:missing", "x").unwrap());
        assert_eq!(s.baseline_get("reg:missing").unwrap(), None, "replace never inserts");
        s.baseline_remove("reg:x").unwrap();
        assert_eq!(s.baseline_get("reg:x").unwrap(), None);
        s.baseline_remove("reg:missing").unwrap();
        assert_eq!(s.baseline_all().unwrap(), vec![other]);
    }

    #[test]
    fn irq_baseline_keeps_first_original_and_round_trips_null() {
        let s = Store::open_in_memory().unwrap();
        let first = IrqBaselineRow { device_id: "PCI-B".into(), field: "msiSupported".into(), original: None, captured_at: 5 };
        assert!(s.irq_baseline_insert_if_absent(&first).unwrap());
        let second = IrqBaselineRow { original: Some(1), captured_at: 9, ..first.clone() };
        assert!(!s.irq_baseline_insert_if_absent(&second).unwrap());
        let a = IrqBaselineRow { device_id: "PCI-A".into(), field: "devicePriority".into(), original: Some(2), captured_at: 6 };
        let a2 = IrqBaselineRow { field: "messageNumberLimit".into(), ..a.clone() };
        assert!(s.irq_baseline_insert_if_absent(&a).unwrap());
        assert!(s.irq_baseline_insert_if_absent(&a2).unwrap());
        // ordered by device_id, then field
        assert_eq!(s.irq_baseline_all().unwrap(), vec![a.clone(), a2.clone(), first.clone()]);
        s.irq_baseline_delete("PCI-A", "devicePriority").unwrap();
        assert_eq!(s.irq_baseline_all().unwrap(), vec![a2, first]);
        s.irq_baseline_delete("PCI-missing", "x").unwrap();
        for (n, v) in [u64::MAX, 1 << 63].into_iter().enumerate() {
            let big = IrqBaselineRow { device_id: format!("PCI-big{n}"), field: "affinity".into(), original: Some(v), captured_at: 7 };
            assert!(s.irq_baseline_insert_if_absent(&big).unwrap());
            assert!(s.irq_baseline_all().unwrap().contains(&big));
        }
    }

    #[test]
    fn file_database_persists_between_opens() {
        let dir = std::env::temp_dir().join(format!("optimizer-store-test-{}", std::process::id()));
        let path = dir.join("t.db");
        {
            let mut s = Store::open(&path).unwrap();
            s.record_startup_scan(1_000, &[obs("a", "h1")]).unwrap();
        }
        let mut s = Store::open(&path).unwrap();
        let d = s.record_startup_scan(2_000, &[obs("a", "h1")]).unwrap();
        assert!(!d.is_baseline);
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
