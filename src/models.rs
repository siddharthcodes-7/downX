use crate::config::AppConfig;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use uuid::Uuid;

pub type DownloadId = Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadStatus {
    Queued,
    Probing,
    Downloading,
    Paused,
    Completed,
    Failed(String),
}

impl DownloadStatus {
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Probing | Self::Downloading)
    }

    pub fn is_active_filter(&self) -> bool {
        matches!(self, Self::Queued | Self::Probing | Self::Downloading)
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Queued => "Queued",
            Self::Probing => "Probing",
            Self::Downloading => "Downloading",
            Self::Paused => "Paused",
            Self::Completed => "Completed",
            Self::Failed(_) => "Failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DownloadKind {
    #[default]
    Http,
    YouTube {
        url: String,
        format_label: String,
        height: Option<u32>,
        is_audio_only: bool,
        audio_ext: Option<String>,
    },
    Torrent {
        source: String,
        info_hash: Option<String>,
        selected_files: Vec<usize>,
    },
}

impl DownloadKind {
    pub fn db_tag(&self) -> &'static str {
        match self {
            Self::Http => "Http",
            Self::YouTube { .. } => "YouTube",
            Self::Torrent { .. } => "Torrent",
        }
    }

    pub fn is_youtube(&self) -> bool {
        matches!(self, Self::YouTube { .. })
    }

    pub fn is_torrent(&self) -> bool {
        matches!(self, Self::Torrent { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FileCategory {
    Videos,
    Compressed,
    Programs,
    Documents,
    Music,
    Other,
}

impl FileCategory {
    pub const ALL: [FileCategory; 6] = [
        FileCategory::Videos,
        FileCategory::Compressed,
        FileCategory::Programs,
        FileCategory::Documents,
        FileCategory::Music,
        FileCategory::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Videos => "Videos",
            Self::Compressed => "Compressed",
            Self::Programs => "Programs",
            Self::Documents => "Documents",
            Self::Music => "Music",
            Self::Other => "Other",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "Videos" => Self::Videos,
            "Compressed" => Self::Compressed,
            "Programs" => Self::Programs,
            "Documents" => Self::Documents,
            "Music" => Self::Music,
            _ => Self::Other,
        }
    }

    pub fn from_filename(filename: &str) -> Self {
        let ext = filename
            .rsplit('.')
            .next()
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if ext == filename.to_ascii_lowercase() {
            return Self::Other;
        }
        Self::from_extension(&ext)
    }

    pub fn from_extension(ext: &str) -> Self {
        match ext.to_ascii_lowercase().as_str() {
            "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "mpeg" | "mpg"
            | "ts" => Self::Videos,
            "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" | "tgz" | "iso"
            | "cab" => Self::Compressed,
            "exe" | "msi" | "msix" | "appx" | "dmg" | "deb" | "rpm" | "appimage" | "bat"
            | "cmd" | "ps1" => Self::Programs,
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md"
            | "csv" | "rtf" | "epub" | "odt" => Self::Documents,
            "mp3" | "flac" | "wav" | "aac" | "ogg" | "m4a" | "wma" | "opus" | "aiff" => {
                Self::Music
            }
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkState {
    pub index: u32,
    pub start_byte: u64,
    /// Inclusive end byte for bounded chunks, or `None` for single-stream unknown-length downloads.
    pub end_byte: Option<u64>,
    pub downloaded_bytes: u64,
    pub completed: bool,
}

impl ChunkState {
    pub fn total_len(&self) -> Option<u64> {
        self.end_byte
            .map(|end| end.saturating_sub(self.start_byte).saturating_add(1))
    }

    pub fn remaining_bytes(&self) -> Option<u64> {
        if self.completed {
            return Some(0);
        }
        self.total_len()
            .map(|len| len.saturating_sub(self.downloaded_bytes))
    }

    pub fn current_offset(&self) -> u64 {
        self.start_byte.saturating_add(self.downloaded_bytes)
    }

    pub fn fraction(&self) -> f32 {
        if self.completed {
            return 1.0;
        }
        match self.total_len() {
            Some(0) => 1.0,
            Some(total) => (self.downloaded_bytes as f64 / total as f64).clamp(0.0, 1.0) as f32,
            None => 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct SpeedSample {
    pub timestamp_secs: f64,
    pub bytes_per_sec: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadTask {
    pub id: DownloadId,
    pub url: String,
    pub filename: String,
    pub save_dir: PathBuf,
    pub total_size: Option<u64>,
    pub downloaded_bytes: u64,
    pub status: DownloadStatus,
    pub category: FileCategory,
    pub chunk_count: u8,
    pub supports_ranges: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    pub cookies: Option<String>,
    pub speed_limit_kbps: u64,
    #[serde(default)]
    pub kind: DownloadKind,
    #[serde(default)]
    pub status_detail: Option<String>,
    #[serde(default)]
    pub speed_bps: f64,
    #[serde(default)]
    pub upload_bps: f64,
    #[serde(default)]
    pub peers_connected: usize,
    #[serde(default)]
    pub seeders: usize,
    #[serde(default)]
    pub eta_seconds: Option<u64>,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub chunks: Vec<ChunkState>,
    #[serde(default)]
    pub speed_history: Vec<SpeedSample>,
}

impl DownloadTask {
    pub fn part_path(&self) -> PathBuf {
        self.save_dir.join(format!("{}.downx.part", self.filename))
    }

    pub fn final_path(&self) -> PathBuf {
        self.save_dir.join(&self.filename)
    }

    pub fn progress_fraction(&self) -> f32 {
        if matches!(self.status, DownloadStatus::Completed) {
            return 1.0;
        }
        match self.total_size {
            Some(0) => 1.0,
            Some(total) => (self.downloaded_bytes as f64 / total as f64).clamp(0.0, 1.0) as f32,
            None => 0.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeResult {
    pub url: String,
    pub final_url: String,
    pub filename: String,
    pub total_size: Option<u64>,
    pub supports_ranges: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub category: FileCategory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct YouTubeFormatOption {
    pub label: String,
    pub resolution_tag: String,
    pub height: Option<u32>,
    pub is_audio_only: bool,
    pub audio_ext: Option<String>,
    pub estimated_size: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct YouTubeProbeInfo {
    pub url: String,
    pub title: String,
    pub uploader: Option<String>,
    pub duration_string: Option<String>,
    pub formats: Vec<YouTubeFormatOption>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TorrentFileEntry {
    pub index: usize,
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TorrentPreviewInfo {
    pub source: String,
    pub name: String,
    pub info_hash: String,
    pub total_size: u64,
    pub files: Vec<TorrentFileEntry>,
}

#[derive(Debug, Clone, Default)]
pub struct MediaEngineStatus {
    pub ytdlp_path: Option<PathBuf>,
    pub ffmpeg_path: Option<PathBuf>,
    pub installing: bool,
    pub install_stage: Option<String>,
    pub install_progress: f32,
    pub install_error: Option<String>,
}

impl MediaEngineStatus {
    pub fn is_ready(&self) -> bool {
        self.ytdlp_path.is_some() && self.ffmpeg_path.is_some()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddDownloadRequest {
    pub url: String,
    pub filename: Option<String>,
    pub save_dir: Option<PathBuf>,
    pub chunk_count: Option<u8>,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    pub cookies: Option<String>,
    pub start_immediately: bool,
    pub probed: Option<ProbeResult>,
}

#[derive(Debug)]
pub enum UiCommand {
    AddDownload(AddDownloadRequest),
    ProbeUrl {
        request_id: Uuid,
        url: String,
        referer: Option<String>,
        user_agent: Option<String>,
        cookies: Option<String>,
    },
    ProbeYouTube {
        request_id: Uuid,
        url: String,
    },
    AddYouTubeDownload {
        url: String,
        title: String,
        format: YouTubeFormatOption,
        save_dir: PathBuf,
        start_immediately: bool,
    },
    InstallMediaEngine,
    RefreshMediaEngineStatus,
    PreviewTorrent {
        request_id: Uuid,
        source: String,
    },
    AddTorrentDownload {
        source: String,
        name: String,
        info_hash: String,
        total_size: u64,
        save_dir: PathBuf,
        selected_files: Vec<usize>,
        start_immediately: bool,
    },
    Pause(DownloadId),
    Resume(DownloadId),
    PauseAll,
    ResumeAll,
    Delete {
        id: DownloadId,
        delete_file: bool,
    },
    ClearCompleted,
    UpdateConfig(AppConfig),
    SetGlobalSpeedLimit(u64),
    SetDownloadSpeedLimit {
        id: DownloadId,
        kbps: u64,
    },
    Shutdown,
}

#[derive(Debug, Clone, Default)]
pub struct AppSnapshot {
    pub tasks: Vec<DownloadTask>,
    pub total_speed_bps: f64,
    pub active_count: usize,
    pub probe_results: HashMap<Uuid, Result<ProbeResult, String>>,
    pub youtube_probes: HashMap<Uuid, Result<YouTubeProbeInfo, String>>,
    pub torrent_previews: HashMap<Uuid, Result<TorrentPreviewInfo, String>>,
    pub media_engine: MediaEngineStatus,
    pub config: AppConfig,
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

pub fn format_speed(bps: f64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if bps <= 0.0 {
        "—".to_string()
    } else if bps >= MB {
        format!("{:.2} MB/s", bps / MB)
    } else if bps >= KB {
        format!("{:.1} KB/s", bps / KB)
    } else {
        format!("{:.0} B/s", bps)
    }
}

pub fn format_eta(seconds: Option<u64>) -> String {
    match seconds {
        None => "—".to_string(),
        Some(s) if s >= 3600 => {
            let h = s / 3600;
            let m = (s % 3600) / 60;
            let sec = s % 60;
            format!("{:02}:{:02}:{:02}", h, m, sec)
        }
        Some(s) => {
            let m = s / 60;
            let sec = s % 60;
            format!("{:02}:{:02}", m, sec)
        }
    }
}
