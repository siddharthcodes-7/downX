use crate::models::{
    ChunkState, DownloadId, DownloadKind, DownloadStatus, DownloadTask, FileCategory,
};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self, DbError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::init_connection(conn)
    }

    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        Self::init_connection(conn)
    }

    fn init_connection(conn: Connection) -> Result<Self, DbError> {
        conn.execute_batch(
            "
            PRAGMA journal_mode=WAL;
            PRAGMA synchronous=NORMAL;
            PRAGMA foreign_keys=ON;

            CREATE TABLE IF NOT EXISTS downloads (
                id TEXT PRIMARY KEY,
                url TEXT NOT NULL,
                filename TEXT NOT NULL,
                save_dir TEXT NOT NULL,
                total_size INTEGER,
                downloaded_bytes INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL,
                error_message TEXT,
                category TEXT NOT NULL,
                chunk_count INTEGER NOT NULL,
                supports_ranges INTEGER NOT NULL,
                etag TEXT,
                last_modified TEXT,
                referer TEXT,
                user_agent TEXT,
                cookies TEXT,
                speed_limit_kbps INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                completed_at TEXT,
                kind TEXT NOT NULL DEFAULT 'Http',
                kind_data TEXT
            );

            CREATE TABLE IF NOT EXISTS chunks (
                download_id TEXT NOT NULL,
                chunk_index INTEGER NOT NULL,
                start_byte INTEGER NOT NULL,
                end_byte INTEGER,
                downloaded_bytes INTEGER NOT NULL DEFAULT 0,
                completed INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (download_id, chunk_index),
                FOREIGN KEY (download_id) REFERENCES downloads(id) ON DELETE CASCADE
            );
            ",
        )?;

        migrate_downloads_schema(&conn)?;

        conn.execute_batch(
            "
            UPDATE downloads
            SET status = 'Paused'
            WHERE status IN ('Downloading', 'Probing');
            ",
        )?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn insert_download(&self, task: &DownloadTask) -> Result<(), DbError> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;

        let (status_str, error_msg) = encode_status(&task.status);
        let kind_data = serde_json::to_string(&task.kind).ok();
        tx.execute(
            "INSERT INTO downloads (
                id, url, filename, save_dir, total_size, downloaded_bytes,
                status, error_message, category, chunk_count, supports_ranges,
                etag, last_modified, referer, user_agent, cookies,
                speed_limit_kbps, created_at, completed_at, kind, kind_data
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
            params![
                task.id.to_string(),
                task.url,
                task.filename,
                task.save_dir.to_string_lossy().to_string(),
                task.total_size.map(|v| v as i64),
                task.downloaded_bytes as i64,
                status_str,
                error_msg,
                task.category.label(),
                task.chunk_count as i64,
                if task.supports_ranges { 1i64 } else { 0i64 },
                task.etag,
                task.last_modified,
                task.referer,
                task.user_agent,
                task.cookies,
                task.speed_limit_kbps as i64,
                task.created_at.to_rfc3339(),
                task.completed_at.map(|dt| dt.to_rfc3339()),
                task.kind.db_tag(),
                kind_data,
            ],
        )?;

        write_chunks_tx(&tx, task.id, &task.chunks)?;
        tx.commit()?;
        Ok(())
    }

    pub fn update_download_metadata(&self, task: &DownloadTask) -> Result<(), DbError> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let (status_str, error_msg) = encode_status(&task.status);
        let kind_data = serde_json::to_string(&task.kind).ok();

        tx.execute(
            "UPDATE downloads SET
                url = ?2,
                filename = ?3,
                save_dir = ?4,
                total_size = ?5,
                downloaded_bytes = ?6,
                status = ?7,
                error_message = ?8,
                category = ?9,
                chunk_count = ?10,
                supports_ranges = ?11,
                etag = ?12,
                last_modified = ?13,
                speed_limit_kbps = ?14,
                completed_at = ?15,
                kind = ?16,
                kind_data = ?17
            WHERE id = ?1",
            params![
                task.id.to_string(),
                task.url,
                task.filename,
                task.save_dir.to_string_lossy().to_string(),
                task.total_size.map(|v| v as i64),
                task.downloaded_bytes as i64,
                status_str,
                error_msg,
                task.category.label(),
                task.chunk_count as i64,
                if task.supports_ranges { 1i64 } else { 0i64 },
                task.etag,
                task.last_modified,
                task.speed_limit_kbps as i64,
                task.completed_at.map(|dt| dt.to_rfc3339()),
                task.kind.db_tag(),
                kind_data,
            ],
        )?;

        write_chunks_tx(&tx, task.id, &task.chunks)?;
        tx.commit()?;
        Ok(())
    }

    pub fn update_status(
        &self,
        id: DownloadId,
        status: &DownloadStatus,
        completed_at: Option<DateTime<Utc>>,
    ) -> Result<(), DbError> {
        let conn = self.conn.lock();
        let (status_str, error_msg) = encode_status(status);
        conn.execute(
            "UPDATE downloads SET status = ?2, error_message = ?3, completed_at = COALESCE(?4, completed_at) WHERE id = ?1",
            params![
                id.to_string(),
                status_str,
                error_msg,
                completed_at.map(|dt| dt.to_rfc3339()),
            ],
        )?;
        Ok(())
    }

    pub fn update_speed_limit(&self, id: DownloadId, kbps: u64) -> Result<(), DbError> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE downloads SET speed_limit_kbps = ?2 WHERE id = ?1",
            params![id.to_string(), kbps as i64],
        )?;
        Ok(())
    }

    pub fn save_progress(
        &self,
        id: DownloadId,
        downloaded_bytes: u64,
        chunks: &[ChunkState],
    ) -> Result<(), DbError> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;

        tx.execute(
            "UPDATE downloads SET downloaded_bytes = ?2 WHERE id = ?1",
            params![id.to_string(), downloaded_bytes as i64],
        )?;
        write_chunks_tx(&tx, id, chunks)?;
        tx.commit()?;
        Ok(())
    }

    pub fn save_total_and_progress(
        &self,
        id: DownloadId,
        total_size: Option<u64>,
        downloaded_bytes: u64,
    ) -> Result<(), DbError> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE downloads SET total_size = COALESCE(?2, total_size), downloaded_bytes = ?3 WHERE id = ?1",
            params![
                id.to_string(),
                total_size.map(|v| v as i64),
                downloaded_bytes as i64,
            ],
        )?;
        Ok(())
    }

    pub fn delete_download(&self, id: DownloadId) -> Result<(), DbError> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM downloads WHERE id = ?1", params![id.to_string()])?;
        Ok(())
    }

    pub fn load_all(&self) -> Result<Vec<DownloadTask>, DbError> {
        let conn = self.conn.lock();

        let mut chunk_stmt = conn.prepare(
            "SELECT download_id, chunk_index, start_byte, end_byte, downloaded_bytes, completed
             FROM chunks
             ORDER BY chunk_index ASC",
        )?;
        let mut chunks_by_id: HashMap<DownloadId, Vec<ChunkState>> = HashMap::new();
        let chunk_rows = chunk_stmt.query_map([], |row| {
            let id_str: String = row.get(0)?;
            let index: i64 = row.get(1)?;
            let start_byte: i64 = row.get(2)?;
            let end_byte: Option<i64> = row.get(3)?;
            let downloaded_bytes: i64 = row.get(4)?;
            let completed: i64 = row.get(5)?;
            Ok((
                id_str,
                ChunkState {
                    index: index.max(0) as u32,
                    start_byte: start_byte.max(0) as u64,
                    end_byte: end_byte.map(|v| v.max(0) as u64),
                    downloaded_bytes: downloaded_bytes.max(0) as u64,
                    completed: completed != 0,
                },
            ))
        })?;

        for item in chunk_rows {
            let (id_str, chunk) = item?;
            if let Ok(id) = Uuid::parse_str(&id_str) {
                chunks_by_id.entry(id).or_default().push(chunk);
            }
        }

        let mut stmt = conn.prepare(
            "SELECT
                id, url, filename, save_dir, total_size, downloaded_bytes,
                status, error_message, category, chunk_count, supports_ranges,
                etag, last_modified, referer, user_agent, cookies,
                speed_limit_kbps, created_at, completed_at, kind, kind_data
             FROM downloads
             ORDER BY created_at DESC",
        )?;

        let rows = stmt.query_map([], |row| {
            let id_str: String = row.get(0)?;
            let url: String = row.get(1)?;
            let filename: String = row.get(2)?;
            let save_dir: String = row.get(3)?;
            let total_size: Option<i64> = row.get(4)?;
            let downloaded_bytes: i64 = row.get(5)?;
            let status_str: String = row.get(6)?;
            let error_msg: Option<String> = row.get(7)?;
            let category_str: String = row.get(8)?;
            let chunk_count: i64 = row.get(9)?;
            let supports_ranges: i64 = row.get(10)?;
            let etag: Option<String> = row.get(11)?;
            let last_modified: Option<String> = row.get(12)?;
            let referer: Option<String> = row.get(13)?;
            let user_agent: Option<String> = row.get(14)?;
            let cookies: Option<String> = row.get(15)?;
            let speed_limit_kbps: i64 = row.get(16)?;
            let created_at_str: String = row.get(17)?;
            let completed_at_str: Option<String> = row.get(18)?;
            let _kind_tag: Option<String> = row.get(19)?;
            let kind_data: Option<String> = row.get(20)?;

            let id = Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::new_v4());
            let created_at = DateTime::parse_from_rfc3339(&created_at_str)
                .map(|dt| dt.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now());
            let completed_at = completed_at_str.and_then(|s| {
                DateTime::parse_from_rfc3339(&s)
                    .map(|dt| dt.with_timezone(&Utc))
                    .ok()
            });
            let kind = kind_data
                .as_deref()
                .and_then(|raw| serde_json::from_str::<DownloadKind>(raw).ok())
                .unwrap_or_default();

            Ok(DownloadTask {
                id,
                url,
                filename,
                save_dir: PathBuf::from(save_dir),
                total_size: total_size.map(|v| v.max(0) as u64),
                downloaded_bytes: downloaded_bytes.max(0) as u64,
                status: decode_status(&status_str, error_msg),
                category: FileCategory::from_db_str(&category_str),
                chunk_count: chunk_count.clamp(1, 16) as u8,
                supports_ranges: supports_ranges != 0,
                etag,
                last_modified,
                referer,
                user_agent,
                cookies,
                speed_limit_kbps: speed_limit_kbps.max(0) as u64,
                kind,
                status_detail: None,
                speed_bps: 0.0,
                upload_bps: 0.0,
                peers_connected: 0,
                seeders: 0,
                eta_seconds: None,
                created_at,
                completed_at,
                chunks: Vec::new(),
                speed_history: Vec::new(),
            })
        })?;

        let mut tasks = Vec::new();
        for row in rows {
            let mut task = row?;
            if let Some(chunks) = chunks_by_id.remove(&task.id) {
                task.chunks = chunks;
            }
            tasks.push(task);
        }

        Ok(tasks)
    }
}

/// Backward-compatible schema migration for existing v1 `downx.db` databases.
fn migrate_downloads_schema(conn: &Connection) -> Result<(), rusqlite::Error> {
    let mut stmt = conn.prepare("PRAGMA table_info(downloads)")?;
    let cols: HashSet<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<HashSet<_>, _>>()?;

    if !cols.contains("kind") {
        conn.execute(
            "ALTER TABLE downloads ADD COLUMN kind TEXT NOT NULL DEFAULT 'Http'",
            [],
        )?;
    }
    if !cols.contains("kind_data") {
        conn.execute("ALTER TABLE downloads ADD COLUMN kind_data TEXT", [])?;
    }
    Ok(())
}

fn write_chunks_tx(
    tx: &rusqlite::Transaction<'_>,
    download_id: DownloadId,
    chunks: &[ChunkState],
) -> Result<(), rusqlite::Error> {
    let id_str = download_id.to_string();
    tx.execute("DELETE FROM chunks WHERE download_id = ?1", params![&id_str])?;
    let mut stmt = tx.prepare_cached(
        "INSERT INTO chunks (download_id, chunk_index, start_byte, end_byte, downloaded_bytes, completed)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for chunk in chunks {
        stmt.execute(params![
            &id_str,
            chunk.index as i64,
            chunk.start_byte as i64,
            chunk.end_byte.map(|v| v as i64),
            chunk.downloaded_bytes as i64,
            if chunk.completed { 1i64 } else { 0i64 },
        ])?;
    }
    Ok(())
}

fn encode_status(status: &DownloadStatus) -> (&'static str, Option<String>) {
    match status {
        DownloadStatus::Queued => ("Queued", None),
        DownloadStatus::Probing => ("Probing", None),
        DownloadStatus::Downloading => ("Downloading", None),
        DownloadStatus::Paused => ("Paused", None),
        DownloadStatus::Completed => ("Completed", None),
        DownloadStatus::Failed(msg) => ("Failed", Some(msg.clone())),
    }
}

fn decode_status(status: &str, error_msg: Option<String>) -> DownloadStatus {
    match status {
        "Queued" => DownloadStatus::Queued,
        "Probing" => DownloadStatus::Probing,
        "Downloading" => DownloadStatus::Downloading,
        "Paused" => DownloadStatus::Paused,
        "Completed" => DownloadStatus::Completed,
        "Failed" => DownloadStatus::Failed(error_msg.unwrap_or_else(|| "Unknown error".to_string())),
        _ => DownloadStatus::Paused,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_recovery_resets_active_rows_to_paused() {
        let dir = std::env::temp_dir().join(format!("downx_db_test_{}", Uuid::new_v4()));
        let db_path = dir.join("downx.db");
        let id = Uuid::new_v4();

        {
            let db = Database::open(&db_path).expect("open db");
            let task = DownloadTask {
                id,
                url: "https://example.com/archive.zip".to_string(),
                filename: "archive.zip".to_string(),
                save_dir: dir.clone(),
                total_size: Some(1024),
                downloaded_bytes: 512,
                status: DownloadStatus::Downloading,
                category: FileCategory::Compressed,
                chunk_count: 2,
                supports_ranges: true,
                etag: Some("\"abc\"".to_string()),
                last_modified: None,
                referer: None,
                user_agent: None,
                cookies: None,
                speed_limit_kbps: 0,
                kind: DownloadKind::Http,
                status_detail: None,
                speed_bps: 0.0,
                upload_bps: 0.0,
                peers_connected: 0,
                seeders: 0,
                eta_seconds: None,
                created_at: Utc::now(),
                completed_at: None,
                chunks: vec![
                    ChunkState {
                        index: 0,
                        start_byte: 0,
                        end_byte: Some(511),
                        downloaded_bytes: 512,
                        completed: true,
                    },
                    ChunkState {
                        index: 1,
                        start_byte: 512,
                        end_byte: Some(1023),
                        downloaded_bytes: 0,
                        completed: false,
                    },
                ],
                speed_history: Vec::new(),
            };
            db.insert_download(&task).expect("insert");
        }

        let db2 = Database::open(&db_path).expect("reopen db");
        let tasks = db2.load_all().expect("load all");
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].status, DownloadStatus::Paused);
        assert_eq!(tasks[0].kind, DownloadKind::Http);
        assert_eq!(tasks[0].chunks.len(), 2);
        assert!(tasks[0].chunks[0].completed);
        assert_eq!(tasks[0].chunks[1].start_byte, 512);

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn v1_schema_migrates_and_persists_youtube_and_torrent_kinds() {
        let dir = std::env::temp_dir().join(format!("downx_db_mig_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("legacy.db");

        // Simulate a v1 database without `kind` or `kind_data`.
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "
                CREATE TABLE downloads (
                    id TEXT PRIMARY KEY,
                    url TEXT NOT NULL,
                    filename TEXT NOT NULL,
                    save_dir TEXT NOT NULL,
                    total_size INTEGER,
                    downloaded_bytes INTEGER NOT NULL DEFAULT 0,
                    status TEXT NOT NULL,
                    error_message TEXT,
                    category TEXT NOT NULL,
                    chunk_count INTEGER NOT NULL,
                    supports_ranges INTEGER NOT NULL,
                    etag TEXT,
                    last_modified TEXT,
                    referer TEXT,
                    user_agent TEXT,
                    cookies TEXT,
                    speed_limit_kbps INTEGER NOT NULL DEFAULT 0,
                    created_at TEXT NOT NULL,
                    completed_at TEXT
                );
                CREATE TABLE chunks (
                    download_id TEXT NOT NULL,
                    chunk_index INTEGER NOT NULL,
                    start_byte INTEGER NOT NULL,
                    end_byte INTEGER,
                    downloaded_bytes INTEGER NOT NULL DEFAULT 0,
                    completed INTEGER NOT NULL DEFAULT 0,
                    PRIMARY KEY (download_id, chunk_index)
                );
                INSERT INTO downloads (
                    id, url, filename, save_dir, total_size, downloaded_bytes,
                    status, error_message, category, chunk_count, supports_ranges,
                    created_at
                ) VALUES (
                    '11111111-1111-1111-1111-111111111111',
                    'https://example.com/old.zip',
                    'old.zip',
                    'C:\\Downloads',
                    100,
                    100,
                    'Completed',
                    NULL,
                    'Compressed',
                    4,
                    1,
                    '2026-01-01T00:00:00Z'
                );
                ",
            )
            .unwrap();
        }

        let db = Database::open(&db_path).expect("migrate legacy db");
        let yt_id = Uuid::new_v4();
        let yt_task = DownloadTask {
            id: yt_id,
            url: "https://youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
            filename: "video [1080p].mp4".to_string(),
            save_dir: dir.clone(),
            total_size: Some(5_000_000),
            downloaded_bytes: 0,
            status: DownloadStatus::Paused,
            category: FileCategory::Videos,
            chunk_count: 1,
            supports_ranges: false,
            etag: None,
            last_modified: None,
            referer: None,
            user_agent: None,
            cookies: None,
            speed_limit_kbps: 0,
            kind: DownloadKind::YouTube {
                url: "https://youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
                format_label: "1080p (Full HD MP4)".to_string(),
                height: Some(1080),
                is_audio_only: false,
                audio_ext: None,
            },
            status_detail: None,
            speed_bps: 0.0,
            upload_bps: 0.0,
            peers_connected: 0,
            seeders: 0,
            eta_seconds: None,
            created_at: Utc::now(),
            completed_at: None,
            chunks: Vec::new(),
            speed_history: Vec::new(),
        };
        db.insert_download(&yt_task).unwrap();

        let loaded = db.load_all().unwrap();
        assert_eq!(loaded.len(), 2);
        let old = loaded
            .iter()
            .find(|t| t.filename == "old.zip")
            .expect("legacy row preserved");
        assert_eq!(old.kind, DownloadKind::Http);

        let yt = loaded.iter().find(|t| t.id == yt_id).expect("yt row");
        assert!(yt.kind.is_youtube());

        let _ = fs::remove_dir_all(dir);
    }
}
