use rusqlite::{Connection, params};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub struct HistoryEntry {
    pub id: i64,
    pub created_unix: i64,
    pub transcript: String,
    pub raw_transcript: String,
    pub audio_ms: i64,
    pub infer_ms: i64,
    pub target_app: String,
    pub method: String,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HistoryStats {
    pub total_dictations: usize,
    pub total_words: usize,
    pub today_words: usize,
    pub total_audio_ms: i64,
    pub avg_wpm: u32,
    pub avg_infer_ms: i64,
}

pub struct HistoryStore {
    conn: Connection,
}

impl HistoryStore {
    pub fn open(path: &Path, retention_days: u32) -> rusqlite::Result<Self> {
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
                 raw_transcript TEXT NOT NULL DEFAULT '',
                 audio_ms INTEGER NOT NULL,
                 infer_ms INTEGER NOT NULL,
                 target_app TEXT NOT NULL,
                 method TEXT NOT NULL,
                 error TEXT
             );
             CREATE INDEX IF NOT EXISTS idx_dictations_created ON dictations(created_unix DESC);",
        )?;
        // Non-destructive migration for pre-2.2 databases
        let _ = conn.execute(
            "ALTER TABLE dictations ADD COLUMN raw_transcript TEXT NOT NULL DEFAULT ''",
            [],
        );
        let store = Self { conn };
        let _ = store.prune_expired(retention_days);
        Ok(store)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &self,
        transcript: &str,
        raw_transcript: &str,
        audio_ms: u64,
        infer_ms: u64,
        target_app: &str,
        method: &str,
        error: Option<&str>,
    ) -> rusqlite::Result<()> {
        let now = unix_now();
        self.conn.execute(
            "INSERT INTO dictations (created_unix, transcript, raw_transcript, audio_ms, infer_ms, target_app, method, error)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                now,
                transcript,
                raw_transcript,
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
            "SELECT id, created_unix, transcript, raw_transcript, audio_ms, infer_ms, target_app, method, error
             FROM dictations
             ORDER BY id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok(HistoryEntry {
                id: row.get(0)?,
                created_unix: row.get(1)?,
                transcript: row.get(2)?,
                raw_transcript: row.get(3)?,
                audio_ms: row.get(4)?,
                infer_ms: row.get(5)?,
                target_app: row.get(6)?,
                method: row.get(7)?,
                error: row.get(8)?,
            })
        })?;
        rows.collect()
    }

    pub fn stats(&self) -> rusqlite::Result<HistoryStats> {
        let mut stmt = self.conn.prepare(
            "SELECT created_unix, transcript, audio_ms, infer_ms
             FROM dictations",
        )?;
        let day_cutoff = unix_now() - 24 * 60 * 60;
        let mut out = HistoryStats::default();
        let mut infer_sum: i64 = 0;
        let mut infer_count: i64 = 0;
        let mut speech_audio_ms: i64 = 0;

        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let ts: i64 = row.get(0)?;
            let transcript: String = row.get(1)?;
            let audio_ms: i64 = row.get(2)?;
            let infer_ms: i64 = row.get(3)?;

            let words = count_words(&transcript);
            if words > 0 {
                out.total_dictations += 1;
                out.total_words += words;
                if ts >= day_cutoff {
                    out.today_words += words;
                }
                if audio_ms > 0 {
                    speech_audio_ms += audio_ms;
                }
            }
            if audio_ms > 0 {
                out.total_audio_ms += audio_ms;
            }
            if infer_ms > 0 {
                infer_sum += infer_ms;
                infer_count += 1;
            }
        }

        if speech_audio_ms > 0 && out.total_words > 0 {
            let mins = speech_audio_ms as f64 / 60_000.0;
            out.avg_wpm = (out.total_words as f64 / mins).round() as u32;
        }
        if infer_count > 0 {
            out.avg_infer_ms = infer_sum / infer_count;
        }
        Ok(out)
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

    pub fn prune_expired(&self, retention_days: u32) -> rusqlite::Result<()> {
        if retention_days == 0 {
            return Ok(());
        }
        let cutoff = unix_now() - (retention_days as i64) * 24 * 60 * 60;
        self.conn
            .execute("DELETE FROM dictations WHERE created_unix < ?1", params![cutoff])?;
        Ok(())
    }
}

pub fn count_words(text: &str) -> usize {
    text.split_whitespace().count()
}

pub fn format_relative_time(created_unix: i64) -> String {
    let diff = (unix_now() - created_unix).max(0);
    if diff < 60 {
        "just now".to_string()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86_400 {
        format!("{}h ago", diff / 3600)
    } else {
        format!("{}d ago", diff / 86_400)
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
    fn round_trips_history_entries_and_stats() {
        let path = std::env::temp_dir().join(format!("flowlocal_hist_{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let store = HistoryStore::open(&path, 30).unwrap();
        store
            .record(
                "Hello world from FlowLocal.",
                "hello world from flow local",
                2000,
                180,
                "notepad.exe",
                "paste",
                None,
            )
            .unwrap();
        let rows = store.recent(10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].transcript, "Hello world from FlowLocal.");
        assert_eq!(rows[0].raw_transcript, "hello world from flow local");
        assert_eq!(rows[0].infer_ms, 180);

        let stats = store.stats().unwrap();
        assert_eq!(stats.total_dictations, 1);
        assert_eq!(stats.total_words, 4);
        assert_eq!(stats.today_words, 4);
        assert_eq!(stats.avg_wpm, 120);
        assert_eq!(stats.avg_infer_ms, 180);

        assert_eq!(
            store.latest_transcript().unwrap().as_deref(),
            Some("Hello world from FlowLocal.")
        );
        store.delete(rows[0].id).unwrap();
        assert!(store.recent(10).unwrap().is_empty());
        drop(store);
        let _ = std::fs::remove_file(&path);
    }
}
