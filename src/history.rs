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

#[derive(Clone, Debug)]
pub struct ScratchpadNote {
    pub id: i64,
    pub created_unix: i64,
    pub content: String,
    pub source_app: String,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct LearnedWord {
    pub id: i64,
    pub term: String,
    pub from_word: String,
    pub hits: i64,
    pub updated_unix: i64,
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
             CREATE INDEX IF NOT EXISTS idx_dictations_created ON dictations(created_unix DESC);
             CREATE TABLE IF NOT EXISTS scratchpad_notes (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 created_unix INTEGER NOT NULL,
                 content TEXT NOT NULL,
                 source_app TEXT NOT NULL DEFAULT ''
             );
             CREATE INDEX IF NOT EXISTS idx_notes_created ON scratchpad_notes(created_unix DESC);
             CREATE TABLE IF NOT EXISTS learned_words (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 term TEXT NOT NULL UNIQUE,
                 from_word TEXT NOT NULL DEFAULT '',
                 hits INTEGER NOT NULL DEFAULT 1,
                 updated_unix INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_learned_updated ON learned_words(updated_unix DESC);",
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
    ) -> rusqlite::Result<i64> {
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
        Ok(self.conn.last_insert_rowid())
    }

    pub fn update_transcript(&self, id: i64, transcript: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE dictations SET transcript = ?1 WHERE id = ?2",
            params![transcript, id],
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

    // --- Scratchpad Notes ---

    pub fn add_note(&self, content: &str, source_app: &str) -> rusqlite::Result<i64> {
        let now = unix_now();
        self.conn.execute(
            "INSERT INTO scratchpad_notes (created_unix, content, source_app) VALUES (?1, ?2, ?3)",
            params![now, content, source_app],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn recent_notes(&self, limit: usize) -> rusqlite::Result<Vec<ScratchpadNote>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, created_unix, content, source_app
             FROM scratchpad_notes
             ORDER BY id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok(ScratchpadNote {
                id: row.get(0)?,
                created_unix: row.get(1)?,
                content: row.get(2)?,
                source_app: row.get(3)?,
            })
        })?;
        rows.collect()
    }

    pub fn delete_note(&self, id: i64) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM scratchpad_notes WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn clear_notes(&self) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM scratchpad_notes", [])?;
        Ok(())
    }

    // --- Self-Learned Hotwords ---

    pub fn upsert_learned_word(&self, term: &str, from_word: &str) -> rusqlite::Result<()> {
        let clean = term.trim();
        if clean.is_empty() {
            return Ok(());
        }
        let now = unix_now();
        self.conn.execute(
            "INSERT INTO learned_words (term, from_word, hits, updated_unix)
             VALUES (?1, ?2, 1, ?3)
             ON CONFLICT(term) DO UPDATE SET
                 from_word = CASE WHEN length(?2) > 0 THEN ?2 ELSE from_word END,
                 hits = hits + 1,
                 updated_unix = ?3",
            params![clean, from_word.trim(), now],
        )?;
        Ok(())
    }

    pub fn learned_words(&self, limit: usize) -> rusqlite::Result<Vec<LearnedWord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, term, from_word, hits, updated_unix
             FROM learned_words
             ORDER BY hits DESC, updated_unix DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok(LearnedWord {
                id: row.get(0)?,
                term: row.get(1)?,
                from_word: row.get(2)?,
                hits: row.get(3)?,
                updated_unix: row.get(4)?,
            })
        })?;
        rows.collect()
    }

    pub fn clear_learned_words(&self) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM learned_words", [])?;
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
    fn round_trips_history_notes_and_learned_words() {
        let path = std::env::temp_dir().join(format!("flowlocal_hist_v3_{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let store = HistoryStore::open(&path, 30).unwrap();
        let id = store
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
        store.update_transcript(id, "Hello world!").unwrap();
        let rows = store.recent(10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].transcript, "Hello world!");

        let note_id = store.add_note("Buy coffee filters", "Desktop").unwrap();
        let notes = store.recent_notes(10).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].content, "Buy coffee filters");
        store.delete_note(note_id).unwrap();
        assert!(store.recent_notes(10).unwrap().is_empty());

        store.upsert_learned_word("Peel Listen", "peal listen").unwrap();
        store.upsert_learned_word("Peel Listen", "peel").unwrap();
        let words = store.learned_words(10).unwrap();
        assert_eq!(words.len(), 1);
        assert_eq!(words[0].term, "Peel Listen");
        assert_eq!(words[0].hits, 2);
        store.clear_learned_words().unwrap();
        assert!(store.learned_words(10).unwrap().is_empty());

        drop(store);
        let _ = std::fs::remove_file(&path);
    }
}
