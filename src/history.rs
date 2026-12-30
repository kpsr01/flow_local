use rusqlite::{Connection, params};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const RETENTION_SECONDS: i64 = 30 * 24 * 60 * 60;

#[derive(Clone, Debug)]
pub struct HistoryEntry {
    pub id: i64,
    pub created_unix: i64,
    pub transcript: String,
    pub audio_ms: i64,
    pub infer_ms: i64,
    pub target_app: String,
    pub method: String,
    pub error: Option<String>,
}

pub struct HistoryStore {
    conn: Connection,
}

impl HistoryStore {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS dictations (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 created_unix INTEGER NOT NULL,
                 transcript TEXT NOT NULL,
                 audio_ms INTEGER NOT NULL,
                 infer_ms INTEGER NOT NULL,
                 target_app TEXT NOT NULL,
                 method TEXT NOT NULL,
                 error TEXT
             );
             CREATE INDEX IF NOT EXISTS idx_dictations_created ON dictations(created_unix DESC);",
        )?;
        let store = Self { conn };
        let _ = store.prune_expired();
        Ok(store)
    }

    pub fn record(
        &self,
        transcript: &str,
        audio_ms: u64,
        infer_ms: u64,
        target_app: &str,
        method: &str,
        error: Option<&str>,
    ) -> rusqlite::Result<()> {
        let now = unix_now();
        self.conn.execute(
            "INSERT INTO dictations (created_unix, transcript, audio_ms, infer_ms, target_app, method, error)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                now,
                transcript,
                audio_ms as i64,
                infer_ms as i64,
                target_app,
                method,
                error
            ],
        )?;
        Ok(())
    }

    pub fn recent(&self, limit: usize) -> rusqlite::Result<Vec<HistoryEntry>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, created_unix, transcript, audio_ms, infer_ms, target_app, method, error
             FROM dictations
             ORDER BY id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok(HistoryEntry {
                id: row.get(0)?,
                created_unix: row.get(1)?,
                transcript: row.get(2)?,
                audio_ms: row.get(3)?,
                infer_ms: row.get(4)?,
                target_app: row.get(5)?,
                method: row.get(6)?,
                error: row.get(7)?,
            })
        })?;
        rows.collect()
    }

    pub fn latest_transcript(&self) -> rusqlite::Result<Option<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT transcript FROM dictations WHERE length(trim(transcript)) > 0 ORDER BY id DESC LIMIT 1",
        )?;
        let mut rows = stmt.query([])?;
        if let Some(row) = rows.next()? {
            Ok(Some(row.get(0)?))
        } else {
            Ok(None)
        }
    }

    pub fn delete(&self, id: i64) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM dictations WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn clear(&self) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM dictations", [])?;
        Ok(())
    }

    fn prune_expired(&self) -> rusqlite::Result<()> {
        let cutoff = unix_now() - RETENTION_SECONDS;
        self.conn
            .execute("DELETE FROM dictations WHERE created_unix < ?1", params![cutoff])?;
        Ok(())
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_history_entries() {
        let path = std::env::temp_dir().join(format!("flowlocal_hist_{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let store = HistoryStore::open(&path).unwrap();
        store
            .record("Hello world.", 1200, 180, "notepad.exe", "paste", None)
            .unwrap();
        let rows = store.recent(10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].transcript, "Hello world.");
        assert_eq!(rows[0].infer_ms, 180);
        assert_eq!(
            store.latest_transcript().unwrap().as_deref(),
            Some("Hello world.")
        );
        store.delete(rows[0].id).unwrap();
        assert!(store.recent(10).unwrap().is_empty());
        drop(store);
        let _ = std::fs::remove_file(&path);
    }
}
