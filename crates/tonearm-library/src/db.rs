//! Connection management: one writer, N readers (ARCHITECTURE.md §6).

use crate::error::Result;
use crate::migrate;
use rusqlite::{Connection, OpenFlags, Transaction};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

const READERS: usize = 3;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// The library database.
pub struct Database {
    location: String,
    writer: Mutex<Connection>,
    readers: Vec<Mutex<Connection>>,
    next_reader: AtomicUsize,
}

impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database")
            .field("location", &self.location)
            .finish_non_exhaustive()
    }
}

fn configure(conn: &Connection, writer: bool) -> Result<()> {
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    if writer {
        // Memory databases ignore WAL and report "memory"; that is fine.
        let _: String = conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
    }
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    Ok(())
}

impl Database {
    /// Opens (creating if needed) and migrates the database at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path: PathBuf = path.as_ref().to_owned();
        let mut writer = Connection::open(&path)?;
        configure(&writer, true)?;
        migrate::migrate(&mut writer)?;
        let mut readers = Vec::with_capacity(READERS);
        for _ in 0..READERS {
            let r = Connection::open_with_flags(
                &path,
                OpenFlags::SQLITE_OPEN_READ_ONLY
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX
                    | OpenFlags::SQLITE_OPEN_URI,
            )?;
            configure(&r, false)?;
            readers.push(Mutex::new(r));
        }
        Ok(Database {
            location: path.display().to_string(),
            writer: Mutex::new(writer),
            readers,
            next_reader: AtomicUsize::new(0),
        })
    }

    /// A private in-memory database (tests, previews). Readers share it through
    /// SQLite's shared cache.
    pub fn open_in_memory() -> Result<Self> {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let uri = format!(
            "file:tonearm-mem-{}-{}?mode=memory&cache=shared",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        );
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut writer = Connection::open_with_flags(&uri, flags)?;
        configure(&writer, true)?;
        migrate::migrate(&mut writer)?;
        let mut readers = Vec::with_capacity(READERS);
        for _ in 0..READERS {
            let r = Connection::open_with_flags(&uri, flags)?;
            configure(&r, false)?;
            r.pragma_update(None, "query_only", true)?;
            readers.push(Mutex::new(r));
        }
        Ok(Database {
            location: uri,
            writer: Mutex::new(writer),
            readers,
            next_reader: AtomicUsize::new(0),
        })
    }

    /// Runs `f` in a write transaction. Commits if `f` returns `Ok`.
    pub fn write<R>(&self, f: impl FnOnce(&Transaction<'_>) -> Result<R>) -> Result<R> {
        let mut conn = self.writer.lock().unwrap_or_else(|p| p.into_inner());
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let r = f(&tx)?;
        tx.commit()?;
        Ok(r)
    }

    /// Runs `f` on a read-only connection (a consistent snapshot per statement;
    /// use [`Database::read_tx`] for multi-statement consistency).
    pub fn read<R>(&self, f: impl FnOnce(&Connection) -> Result<R>) -> Result<R> {
        let conn = self.reader();
        f(&conn)
    }

    /// Runs `f` inside a read transaction, so every statement sees the same snapshot.
    pub fn read_tx<R>(&self, f: impl FnOnce(&Connection) -> Result<R>) -> Result<R> {
        let conn = self.reader();
        conn.execute_batch("BEGIN DEFERRED")?;
        let r = f(&conn);
        let _ = conn.execute_batch("COMMIT");
        r
    }

    fn reader(&self) -> MutexGuard<'_, Connection> {
        let start = self.next_reader.fetch_add(1, Ordering::Relaxed);
        for i in 0..self.readers.len() {
            if let Ok(g) = self.readers[(start + i) % self.readers.len()].try_lock() {
                return g;
            }
        }
        self.readers[start % self.readers.len()]
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// Schema version of the open database.
    pub fn schema_version(&self) -> Result<i64> {
        self.read(migrate::current_version)
    }

    /// `PRAGMA integrity_check` and `foreign_key_check`; returns problems found.
    pub fn check(&self) -> Result<Vec<String>> {
        let conn = self.writer.lock().unwrap_or_else(|p| p.into_inner());
        let mut problems = Vec::new();
        let mut s = conn.prepare("PRAGMA integrity_check")?;
        for r in s.query_map([], |r| r.get::<_, String>(0))? {
            let r = r?;
            if r != "ok" {
                problems.push(r);
            }
        }
        let mut s = conn.prepare("PRAGMA foreign_key_check")?;
        for r in s.query_map([], |r| r.get::<_, String>(0))? {
            problems.push(format!("foreign key violation in {}", r?));
        }
        Ok(problems)
    }
}
