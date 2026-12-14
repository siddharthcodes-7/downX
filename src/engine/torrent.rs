use crate::config::AppConfig;
use crate::models::{TorrentFileEntry, TorrentPreviewInfo};
use bytes::Bytes;
use librqbit::dht::PersistentDhtConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ManagedTorrent, Session, SessionOptions,
    TorrentStats,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;

pub fn is_magnet_url(raw: &str) -> bool {
    raw.trim().to_ascii_lowercase().starts_with("magnet:?xt=urn:btih:")
}

pub fn is_torrent_file_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("torrent"))
}

pub struct TorrentEngine {
    session: Mutex<Option<Arc<Session>>>,
    session_dir: PathBuf,
}

impl TorrentEngine {
    pub fn new() -> Self {
        Self {
            session: Mutex::new(None),
            session_dir: AppConfig::app_data_dir().join("torrent_session"),
        }
    }

    pub async fn get_or_init_session(&self) -> Result<Arc<Session>, String> {
        let mut guard = self.session.lock().await;
        if let Some(ref s) = *guard {
            return Ok(Arc::clone(s));
        }

        fs::create_dir_all(&self.session_dir)
            .map_err(|e| format!("Failed creating torrent session dir: {e}"))?;

        let make_dht_cfg = || PersistentDhtConfig {
            config_filename: Some(self.session_dir.join("dht.json")),
            ..Default::default()
        };

        let opts = SessionOptions {
            disable_dht: false,
            disable_dht_persistence: false,
            dht_config: Some(make_dht_cfg()),
            fastresume: false,
            persistence: None,
            listen_port_range: Some(6881..6910),
            ..Default::default()
        };

        let session = match Session::new_with_opts(self.session_dir.clone(), opts).await {
            Ok(s) => s,
            Err(_) => {
                // Retry without binding incoming listen ports if port range is blocked/occupied.
                let fallback_opts = SessionOptions {
                    disable_dht: false,
                    disable_dht_persistence: false,
                    dht_config: Some(make_dht_cfg()),
                    fastresume: false,
                    persistence: None,
                    listen_port_range: None,
                    ..Default::default()
                };
                Session::new_with_opts(self.session_dir.clone(), fallback_opts)
                    .await
                    .map_err(|e| format!("Failed initializing BitTorrent session: {e}"))?
            }
        };

        *guard = Some(Arc::clone(&session));
        Ok(session)
    }

    pub async fn preview(&self, source: &str) -> Result<TorrentPreviewInfo, String> {
        let session = self.get_or_init_session().await?;
        let trimmed = source.trim();

        let opts = AddTorrentOptions {
            list_only: true,
            ..Default::default()
        };

        let resp = if is_magnet_url(trimmed) {
            session
                .add_torrent(AddTorrent::from_url(trimmed), Some(opts))
                .await
                .map_err(|e| format!("Failed resolving magnet link: {e}"))?
        } else {
            let raw = fs::read(trimmed)
                .map_err(|e| format!("Failed reading .torrent file: {e}"))?;
            session
                .add_torrent(AddTorrent::from_bytes(Bytes::from(raw)), Some(opts))
                .await
                .map_err(|e| format!("Invalid .torrent file: {e}"))?
        };

        match resp {
            AddTorrentResponse::ListOnly(list) => {
                let info_hash = list.info_hash.as_string();
                let name = list
                    .info
                    .name
                    .as_ref()
                    .and_then(|b| std::str::from_utf8(b.as_ref()).ok())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("Torrent {}", &info_hash[..8.min(info_hash.len())]));

                let mut files = Vec::new();
                let mut total_size = 0u64;
                if let Ok(iter) = list.info.iter_file_details() {
                    for (idx, fd) in iter.enumerate() {
                        let path = fd
                            .filename
                            .to_pathbuf()
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_else(|_| format!("file_{idx}"));
                        total_size = total_size.saturating_add(fd.len);
                        files.push(TorrentFileEntry {
                            index: idx,
                            path,
                            size: fd.len,
                        });
                    }
                }

                Ok(TorrentPreviewInfo {
                    source: trimmed.to_string(),
                    name,
                    info_hash,
                    total_size,
                    files,
                })
            }
            _ => Err("Unexpected torrent response while previewing".to_string()),
        }
    }

    pub async fn start_or_resume(
        &self,
        source: &str,
        save_dir: &Path,
        selected_files: &[usize],
    ) -> Result<(usize, Arc<ManagedTorrent>), String> {
        fs::create_dir_all(save_dir)
            .map_err(|e| format!("Failed creating save directory: {e}"))?;
        let session = self.get_or_init_session().await?;
        let trimmed = source.trim();

        let only_files = if selected_files.is_empty() {
            None
        } else {
            Some(selected_files.to_vec())
        };

        let opts = AddTorrentOptions {
            paused: false,
            overwrite: true,
            only_files,
            output_folder: Some(save_dir.to_string_lossy().into_owned()),
            ..Default::default()
        };

        let resp = if is_magnet_url(trimmed) {
            session
                .add_torrent(AddTorrent::from_url(trimmed), Some(opts))
                .await
                .map_err(|e| format!("Failed adding magnet torrent: {e}"))?
        } else {
            let raw = fs::read(trimmed)
                .map_err(|e| format!("Failed reading .torrent file: {e}"))?;
            session
                .add_torrent(AddTorrent::from_bytes(Bytes::from(raw)), Some(opts))
                .await
                .map_err(|e| format!("Failed adding .torrent: {e}"))?
        };

        match resp {
            AddTorrentResponse::Added(tid, handle) => Ok((tid, handle)),
            AddTorrentResponse::AlreadyManaged(tid, handle) => {
                if handle.is_paused() {
                    let _ = session.unpause(&handle).await;
                }
                Ok((tid, handle))
            }
            AddTorrentResponse::ListOnly(_) => Err("Torrent opened in list-only mode".to_string()),
        }
    }

    pub async fn pause(&self, handle: &Arc<ManagedTorrent>) -> Result<(), String> {
        let session = self.get_or_init_session().await?;
        session
            .pause(handle)
            .await
            .map_err(|e| format!("Pause torrent failed: {e}"))
    }

    pub async fn delete(&self, torrent_id: usize, delete_files: bool) -> Result<(), String> {
        let session = self.get_or_init_session().await?;
        session
            .delete(librqbit::api::TorrentIdOrHash::Id(torrent_id), delete_files)
            .await
            .map_err(|e| format!("Delete torrent failed: {e}"))
    }

    pub async fn stop_if_running(&self) {
        let guard = self.session.lock().await;
        if let Some(ref session) = *guard {
            session.stop().await;
        }
    }

    pub fn extract_stats(stats: &TorrentStats) -> (Option<u64>, u64, f64, f64, usize, usize, bool, Option<String>) {
        let total = if stats.total_bytes > 0 {
            Some(stats.total_bytes)
        } else {
            None
        };
        let dl = stats.progress_bytes;
        let finished = stats.finished;
        let (dl_bps, ul_bps, peers, seen) = match &stats.live {
            Some(live) => (
                (live.download_speed.mbps * 1024.0 * 1024.0).max(0.0),
                (live.upload_speed.mbps * 1024.0 * 1024.0).max(0.0),
                live.snapshot.peer_stats.live,
                live.snapshot.peer_stats.seen,
            ),
            None => (0.0, 0.0, 0, 0),
        };
        (
            total,
            dl,
            dl_bps,
            ul_bps,
            peers,
            seen,
            finished,
            stats.error.clone(),
        )
    }
}

impl Default for TorrentEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_magnet_and_torrent_paths() {
        assert!(is_magnet_url(
            "magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862&dn=Ubuntu"
        ));
        assert!(!is_magnet_url("https://example.com/ubuntu.iso"));
        assert!(is_torrent_file_path(Path::new("C:\\Downloads\\ubuntu.TORRENT")));
        assert!(!is_torrent_file_path(Path::new("C:\\Downloads\\ubuntu.iso")));
    }
}
