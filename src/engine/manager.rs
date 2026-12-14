use crate::config::AppConfig;
use crate::db::Database;
use crate::engine::probe::{probe_url, resolve_unique_filename, sanitize_filename};
use crate::engine::throttle::RateLimiter;
use crate::engine::torrent::TorrentEngine;
use crate::engine::worker::{
    build_initial_chunks, run_download, DownloadOutcome, LiveProgressHandle, WorkerError,
};
use crate::engine::youtube::{
    build_youtube_output_filename, find_media_binaries, install_media_engine, probe_youtube,
    run_youtube_download, YouTubeOutcome, YtProgressUpdate,
};
use crate::models::{
    AddDownloadRequest, AppSnapshot, DownloadId, DownloadKind, DownloadStatus, DownloadTask,
    FileCategory, MediaEngineStatus, ProbeResult, SpeedSample, TorrentPreviewInfo, UiCommand,
    YouTubeFormatOption, YouTubeProbeInfo,
};
use chrono::Utc;
use eframe::egui;
use librqbit::{ManagedTorrent, TorrentStatsState};
use parking_lot::{Mutex, RwLock};
use reqwest::Client;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

#[derive(Clone, Default)]
pub struct RepaintHandle {
    ctx: Arc<Mutex<Option<egui::Context>>>,
}

impl RepaintHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_egui_ctx(&self, ctx: egui::Context) {
        *self.ctx.lock() = Some(ctx);
    }

    pub fn request_repaint(&self) {
        if let Some(ctx) = self.ctx.lock().as_ref() {
            ctx.request_repaint();
        }
    }
}

enum EngineEvent {
    ProbeCompleted {
        request_id: Uuid,
        result: Result<ProbeResult, String>,
    },
    InitialProbeReady {
        id: DownloadId,
        result: Result<ProbeResult, String>,
    },
    DownloadFinished {
        id: DownloadId,
        result: Result<DownloadOutcome, String>,
    },
    YouTubeProbeCompleted {
        request_id: Uuid,
        result: Result<YouTubeProbeInfo, String>,
    },
    YouTubeProgress {
        id: DownloadId,
        update: YtProgressUpdate,
    },
    YouTubeFinished {
        id: DownloadId,
        result: Result<YouTubeOutcome, String>,
    },
    MediaInstallProgress {
        stage: String,
        progress: f32,
    },
    MediaInstallFinished {
        result: Result<MediaEngineStatus, String>,
    },
    TorrentPreviewCompleted {
        request_id: Uuid,
        result: Result<TorrentPreviewInfo, String>,
    },
    TorrentStarted {
        id: DownloadId,
        result: Result<(usize, Arc<ManagedTorrent>), String>,
    },
}

struct ActiveRun {
    cancel_tx: watch::Sender<bool>,
    limiter: Arc<RateLimiter>,
    progress: Arc<Mutex<Option<LiveProgressHandle>>>,
    join_handle: JoinHandle<()>,
}

struct ActiveYouTube {
    cancel_tx: watch::Sender<bool>,
    join_handle: JoinHandle<()>,
}

pub struct DownloadManager {
    db: Database,
    client: Client,
    snapshot: Arc<RwLock<AppSnapshot>>,
    repaint: RepaintHandle,
    global_limiter: Arc<RateLimiter>,
    tasks: HashMap<DownloadId, DownloadTask>,
    task_order: Vec<DownloadId>,
    active_runs: HashMap<DownloadId, ActiveRun>,
    youtube_runs: HashMap<DownloadId, ActiveYouTube>,
    live_torrents: HashMap<DownloadId, (usize, Arc<ManagedTorrent>)>,
    starting_torrents: HashSet<DownloadId>,
    probing_cancels: HashMap<DownloadId, watch::Sender<bool>>,
    custom_named_ids: HashSet<DownloadId>,
    torrent_engine: Arc<TorrentEngine>,
    media_engine: MediaEngineStatus,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
    event_rx: mpsc::UnboundedReceiver<EngineEvent>,
    config: AppConfig,
    start_instant: Instant,
    last_bytes: HashMap<DownloadId, u64>,
    last_tick: Instant,
}

impl DownloadManager {
    pub fn new(
        db: Database,
        config: AppConfig,
        snapshot: Arc<RwLock<AppSnapshot>>,
        repaint: RepaintHandle,
    ) -> Self {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .pool_max_idle_per_host(16)
            .build()
            .expect("build reqwest client");

        let loaded = db.load_all().unwrap_or_default();
        let mut tasks = HashMap::with_capacity(loaded.len());
        let mut task_order = Vec::with_capacity(loaded.len());
        for task in loaded {
            task_order.push(task.id);
            tasks.insert(task.id, task);
        }

        let global_limiter = Arc::new(RateLimiter::new_kbps(config.global_speed_limit_kbps));
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let media_engine = find_media_binaries();

        let mgr = Self {
            db,
            client,
            snapshot,
            repaint,
            global_limiter,
            tasks,
            task_order,
            active_runs: HashMap::new(),
            youtube_runs: HashMap::new(),
            live_torrents: HashMap::new(),
            starting_torrents: HashSet::new(),
            probing_cancels: HashMap::new(),
            custom_named_ids: HashSet::new(),
            torrent_engine: Arc::new(TorrentEngine::new()),
            media_engine,
            event_tx,
            event_rx,
            config,
            start_instant: Instant::now(),
            last_bytes: HashMap::new(),
            last_tick: Instant::now(),
        };
        mgr.sync_snapshot();
        mgr
    }

    pub async fn run(mut self, mut cmd_rx: mpsc::UnboundedReceiver<UiCommand>) {
        // 60 ms UI repaint / HTTP speed sampling (~16 Hz when active, 0 Hz when idle)
        let mut ui_tick = tokio::time::interval(Duration::from_millis(60));
        ui_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        // 250 ms BitTorrent stats polling
        let mut torrent_tick = tokio::time::interval(Duration::from_millis(250));
        torrent_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        // 1 second SQLite progress checkpointing
        let mut db_tick = tokio::time::interval(Duration::from_secs(1));
        db_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(UiCommand::Shutdown) | None => {
                            self.shutdown().await;
                            break;
                        }
                        Some(cmd) => {
                            self.handle_command(cmd);
                            self.dispatch_queued();
                            self.sync_snapshot();
                            self.repaint.request_repaint();
                        }
                    }
                }
                ev = self.event_rx.recv() => {
                    if let Some(ev) = ev {
                        self.handle_event(ev);
                        self.dispatch_queued();
                        self.sync_snapshot();
                        self.repaint.request_repaint();
                    }
                }
                _ = ui_tick.tick() => {
                    if self.has_running_tasks() {
                        self.sample_live_progress();
                        self.sync_snapshot();
                        self.repaint.request_repaint();
                    }
                }
                _ = torrent_tick.tick() => {
                    if !self.live_torrents.is_empty() {
                        self.poll_torrents();
                        self.dispatch_queued();
                        self.sync_snapshot();
                        self.repaint.request_repaint();
                    }
                }
                _ = db_tick.tick() => {
                    self.checkpoint_active_to_db();
                }
            }
        }
    }

    fn has_running_tasks(&self) -> bool {
        self.tasks.values().any(|t| t.status.is_running()) || self.media_engine.installing
    }

    fn handle_command(&mut self, cmd: UiCommand) {
        match cmd {
            UiCommand::ProbeUrl {
                request_id,
                url,
                referer,
                user_agent,
                cookies,
            } => {
                let client = self.client.clone();
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    let result = probe_url(
                        &client,
                        &url,
                        referer.as_deref(),
                        user_agent.as_deref(),
                        cookies.as_deref(),
                    )
                    .await
                    .map_err(|e| e.to_string());
                    let _ = tx.send(EngineEvent::ProbeCompleted { request_id, result });
                });
            }
            UiCommand::ProbeYouTube { request_id, url } => {
                let ytdlp = self.media_engine.ytdlp_path.clone();
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    let result = match ytdlp {
                        Some(bin) => probe_youtube(&bin, &url).await,
                        None => Err(
                            "Media Engine (yt-dlp + ffmpeg) not installed yet. Click 'Install Media Engine' below."
                                .to_string(),
                        ),
                    };
                    let _ = tx.send(EngineEvent::YouTubeProbeCompleted { request_id, result });
                });
            }
            UiCommand::AddYouTubeDownload {
                url,
                title,
                format,
                save_dir,
                start_immediately,
            } => {
                self.add_youtube_download(url, title, format, save_dir, start_immediately);
            }
            UiCommand::InstallMediaEngine => {
                if !self.media_engine.installing {
                    self.media_engine.installing = true;
                    self.media_engine.install_error = None;
                    self.media_engine.install_stage = Some("Starting download...".to_string());
                    self.media_engine.install_progress = 0.0;

                    let client = self.client.clone();
                    let tx = self.event_tx.clone();
                    tokio::spawn(async move {
                        let tx_prog = tx.clone();
                        let res = install_media_engine(&client, move |stage, frac| {
                            let _ = tx_prog.send(EngineEvent::MediaInstallProgress {
                                stage: stage.to_string(),
                                progress: frac,
                            });
                        })
                        .await;
                        let _ = tx.send(EngineEvent::MediaInstallFinished { result: res });
                    });
                }
            }
            UiCommand::RefreshMediaEngineStatus => {
                if !self.media_engine.installing {
                    self.media_engine = find_media_binaries();
                }
            }
            UiCommand::PreviewTorrent { request_id, source } => {
                let engine = Arc::clone(&self.torrent_engine);
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    let result = engine.preview(&source).await;
                    let _ = tx.send(EngineEvent::TorrentPreviewCompleted { request_id, result });
                });
            }
            UiCommand::AddTorrentDownload {
                source,
                name,
                info_hash,
                total_size,
                save_dir,
                selected_files,
                start_immediately,
            } => {
                self.add_torrent_download(
                    source,
                    name,
                    info_hash,
                    total_size,
                    save_dir,
                    selected_files,
                    start_immediately,
                );
            }
            UiCommand::AddDownload(req) => {
                self.add_download(req);
            }
            UiCommand::Pause(id) => {
                self.pause_download(id);
            }
            UiCommand::Resume(id) => {
                if let Some(task) = self.tasks.get_mut(&id) {
                    if matches!(task.status, DownloadStatus::Paused | DownloadStatus::Failed(_)) {
                        task.status = DownloadStatus::Queued;
                        task.status_detail = None;
                        let _ = self.db.update_status(id, &task.status, None);
                    }
                }
            }
            UiCommand::PauseAll => {
                let ids: Vec<DownloadId> = self.task_order.clone();
                for id in ids {
                    self.pause_download(id);
                }
            }
            UiCommand::ResumeAll => {
                let ids: Vec<DownloadId> = self.task_order.clone();
                for id in ids {
                    if let Some(task) = self.tasks.get_mut(&id) {
                        if matches!(task.status, DownloadStatus::Paused | DownloadStatus::Failed(_)) {
                            task.status = DownloadStatus::Queued;
                            task.status_detail = None;
                            let _ = self.db.update_status(id, &task.status, None);
                        }
                    }
                }
            }
            UiCommand::Delete { id, delete_file } => {
                self.delete_download(id, delete_file);
            }
            UiCommand::ClearCompleted => {
                let completed_ids: Vec<DownloadId> = self
                    .task_order
                    .iter()
                    .copied()
                    .filter(|id| {
                        self.tasks
                            .get(id)
                            .is_some_and(|t| matches!(t.status, DownloadStatus::Completed))
                    })
                    .collect();
                for id in completed_ids {
                    self.delete_download(id, false);
                }
            }
            UiCommand::UpdateConfig(mut new_cfg) => {
                new_cfg.sanitize();
                self.global_limiter.set_kbps(new_cfg.global_speed_limit_kbps);
                let _ = new_cfg.save();
                self.config = new_cfg;
            }
            UiCommand::SetGlobalSpeedLimit(kbps) => {
                self.config.global_speed_limit_kbps = kbps;
                self.global_limiter.set_kbps(kbps);
                let _ = self.config.save();
            }
            UiCommand::SetDownloadSpeedLimit { id, kbps } => {
                if let Some(task) = self.tasks.get_mut(&id) {
                    task.speed_limit_kbps = kbps;
                    let _ = self.db.update_speed_limit(id, kbps);
                }
                if let Some(run) = self.active_runs.get(&id) {
                    run.limiter.set_kbps(kbps);
                }
            }
            UiCommand::Shutdown => {}
        }
    }

    fn add_youtube_download(
        &mut self,
        url: String,
        title: String,
        format: YouTubeFormatOption,
        save_dir: PathBuf,
        start_immediately: bool,
    ) {
        let id = Uuid::new_v4();
        let reserved = self.reserved_filenames_in_dir(&save_dir);
        let desired = build_youtube_output_filename(
            &title,
            format.height,
            format.is_audio_only,
            format.audio_ext.as_deref(),
        );
        let filename = resolve_unique_filename(&save_dir, &desired, &reserved);
        let category = if format.is_audio_only {
            FileCategory::Music
        } else {
            FileCategory::Videos
        };

        let task = DownloadTask {
            id,
            url: url.clone(),
            filename,
            save_dir,
            total_size: format.estimated_size,
            downloaded_bytes: 0,
            status: if start_immediately {
                DownloadStatus::Queued
            } else {
                DownloadStatus::Paused
            },
            category,
            chunk_count: 1,
            supports_ranges: true,
            etag: None,
            last_modified: None,
            referer: None,
            user_agent: None,
            cookies: None,
            speed_limit_kbps: 0,
            kind: DownloadKind::YouTube {
                url,
                format_label: format.label,
                height: format.height,
                is_audio_only: format.is_audio_only,
                audio_ext: format.audio_ext,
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

        let _ = self.db.insert_download(&task);
        self.tasks.insert(id, task);
        self.task_order.insert(0, id);
    }

    #[allow(clippy::too_many_arguments)]
    fn add_torrent_download(
        &mut self,
        source: String,
        name: String,
        info_hash: String,
        total_size: u64,
        save_dir: PathBuf,
        selected_files: Vec<usize>,
        start_immediately: bool,
    ) {
        let id = Uuid::new_v4();
        let clean_name = sanitize_filename(&name);
        let category = FileCategory::from_filename(&clean_name);

        let task = DownloadTask {
            id,
            url: source.clone(),
            filename: clean_name,
            save_dir,
            total_size: if total_size > 0 { Some(total_size) } else { None },
            downloaded_bytes: 0,
            status: if start_immediately {
                DownloadStatus::Queued
            } else {
                DownloadStatus::Paused
            },
            category,
            chunk_count: 1,
            supports_ranges: true,
            etag: None,
            last_modified: None,
            referer: None,
            user_agent: None,
            cookies: None,
            speed_limit_kbps: 0,
            kind: DownloadKind::Torrent {
                source,
                info_hash: if info_hash.is_empty() {
                    None
                } else {
                    Some(info_hash)
                },
                selected_files,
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

        let _ = self.db.insert_download(&task);
        self.tasks.insert(id, task);
        self.task_order.insert(0, id);
    }

    fn add_download(&mut self, req: AddDownloadRequest) {
        let id = Uuid::new_v4();
        let save_dir = req
            .save_dir
            .clone()
            .unwrap_or_else(|| self.config.default_save_dir.clone());
        let chunk_count = req.chunk_count.unwrap_or(self.config.default_chunks).clamp(1, 16);

        let reserved = self.reserved_filenames_in_dir(&save_dir);

        if let Some(probed) = req.probed {
            let desired_name = req
                .filename
                .as_deref()
                .map(sanitize_filename)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| probed.filename.clone());
            let filename = resolve_unique_filename(&save_dir, &desired_name, &reserved);
            let category = FileCategory::from_filename(&filename);
            let chunks = build_initial_chunks(probed.total_size, probed.supports_ranges, chunk_count);
            let status = if req.start_immediately {
                DownloadStatus::Queued
            } else {
                DownloadStatus::Paused
            };

            let task = DownloadTask {
                id,
                url: probed.final_url,
                filename,
                save_dir,
                total_size: probed.total_size,
                downloaded_bytes: 0,
                status,
                category,
                chunk_count,
                supports_ranges: probed.supports_ranges,
                etag: probed.etag,
                last_modified: probed.last_modified,
                referer: req.referer,
                user_agent: req.user_agent,
                cookies: req.cookies,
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
                chunks,
                speed_history: Vec::new(),
            };

            let _ = self.db.insert_download(&task);
            self.tasks.insert(id, task);
            self.task_order.insert(0, id);
            return;
        }

        let custom_name = req
            .filename
            .as_deref()
            .map(sanitize_filename)
            .filter(|s| !s.is_empty());
        let raw_name = custom_name.clone().unwrap_or_else(|| {
            url::Url::parse(&req.url)
                .ok()
                .and_then(|u| {
                    u.path_segments()
                        .and_then(|mut s| s.rfind(|seg| !seg.is_empty()))
                        .map(sanitize_filename)
                })
                .unwrap_or_else(|| "download.bin".to_string())
        });
        if custom_name.is_some() {
            self.custom_named_ids.insert(id);
        }
        let filename = resolve_unique_filename(&save_dir, &raw_name, &reserved);
        let category = FileCategory::from_filename(&filename);

        let task = DownloadTask {
            id,
            url: req.url.trim().to_string(),
            filename,
            save_dir,
            total_size: None,
            downloaded_bytes: 0,
            status: if req.start_immediately {
                DownloadStatus::Probing
            } else {
                DownloadStatus::Paused
            },
            category,
            chunk_count,
            supports_ranges: false,
            etag: None,
            last_modified: None,
            referer: req.referer.clone(),
            user_agent: req.user_agent.clone(),
            cookies: req.cookies.clone(),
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
            chunks: Vec::new(),
            speed_history: Vec::new(),
        };

        let _ = self.db.insert_download(&task);
        self.tasks.insert(id, task);
        self.task_order.insert(0, id);

        if req.start_immediately {
            self.spawn_initial_probe(id);
        }
    }

    fn spawn_initial_probe(&mut self, id: DownloadId) {
        let Some(task) = self.tasks.get(&id) else {
            return;
        };
        let url = task.url.clone();
        let referer = task.referer.clone();
        let user_agent = task.user_agent.clone();
        let cookies = task.cookies.clone();
        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        self.probing_cancels.insert(id, cancel_tx);

        tokio::spawn(async move {
            let res = tokio::select! {
                _ = cancel_rx.changed() => return,
                r = probe_url(
                    &client,
                    &url,
                    referer.as_deref(),
                    user_agent.as_deref(),
                    cookies.as_deref(),
                ) => r.map_err(|e| e.to_string()),
            };
            let _ = tx.send(EngineEvent::InitialProbeReady { id, result: res });
        });
    }

    fn handle_event(&mut self, event: EngineEvent) {
        match event {
            EngineEvent::ProbeCompleted { request_id, result } => {
                self.snapshot.write().probe_results.insert(request_id, result);
            }
            EngineEvent::YouTubeProbeCompleted { request_id, result } => {
                self.snapshot.write().youtube_probes.insert(request_id, result);
            }
            EngineEvent::TorrentPreviewCompleted { request_id, result } => {
                self.snapshot.write().torrent_previews.insert(request_id, result);
            }
            EngineEvent::MediaInstallProgress { stage, progress } => {
                self.media_engine.installing = true;
                self.media_engine.install_stage = Some(stage);
                self.media_engine.install_progress = progress;
            }
            EngineEvent::MediaInstallFinished { result } => {
                match result {
                    Ok(mut status) => {
                        status.installing = false;
                        status.install_stage = Some("Ready".to_string());
                        status.install_progress = 1.0;
                        status.install_error = None;
                        self.media_engine = status;
                    }
                    Err(err) => {
                        self.media_engine.installing = false;
                        self.media_engine.install_error = Some(err);
                    }
                }
            }
            EngineEvent::InitialProbeReady { id, result } => {
                self.probing_cancels.remove(&id);
                let Some(existing) = self.tasks.get(&id).cloned() else {
                    return;
                };
                if !matches!(existing.status, DownloadStatus::Probing) {
                    return;
                }
                match result {
                    Ok(probed) => {
                        let reserved = self.reserved_filenames_in_dir_except(&existing.save_dir, id);
                        let has_custom = self.custom_named_ids.contains(&id);
                        let desired = if has_custom {
                            existing.filename.clone()
                        } else {
                            probed.filename.clone()
                        };
                        let unique_name = resolve_unique_filename(&existing.save_dir, &desired, &reserved);
                        let chunks = build_initial_chunks(
                            probed.total_size,
                            probed.supports_ranges,
                            existing.chunk_count,
                        );
                        if let Some(task) = self.tasks.get_mut(&id) {
                            task.url = probed.final_url;
                            task.filename = unique_name;
                            task.category = FileCategory::from_filename(&task.filename);
                            task.total_size = probed.total_size;
                            task.supports_ranges = probed.supports_ranges;
                            task.etag = probed.etag;
                            task.last_modified = probed.last_modified;
                            task.chunks = chunks;
                            task.status = DownloadStatus::Queued;
                            let _ = self.db.update_download_metadata(task);
                        }
                    }
                    Err(err) => {
                        if let Some(task) = self.tasks.get_mut(&id) {
                            task.status = DownloadStatus::Failed(err);
                            let _ = self.db.update_status(id, &task.status, None);
                        }
                    }
                }
            }
            EngineEvent::DownloadFinished { id, result } => {
                self.active_runs.remove(&id);
                self.last_bytes.remove(&id);

                let Some(task) = self.tasks.get_mut(&id) else {
                    return;
                };

                task.speed_bps = 0.0;
                task.eta_seconds = None;

                match result {
                    Ok(DownloadOutcome::Completed {
                        final_filename,
                        downloaded_bytes,
                        chunks,
                    }) => {
                        self.custom_named_ids.remove(&id);
                        task.filename = final_filename;
                        task.category = FileCategory::from_filename(&task.filename);
                        task.downloaded_bytes = downloaded_bytes;
                        if task.total_size.is_none() {
                            task.total_size = Some(downloaded_bytes);
                        }
                        task.chunks = chunks;
                        task.status = DownloadStatus::Completed;
                        task.status_detail = None;
                        task.completed_at = Some(Utc::now());
                        let _ = self.db.update_download_metadata(task);
                    }
                    Ok(DownloadOutcome::Paused {
                        downloaded_bytes,
                        chunks,
                    }) => {
                        task.downloaded_bytes = downloaded_bytes;
                        task.chunks = chunks;
                        task.status = DownloadStatus::Paused;
                        task.status_detail = None;
                        let _ = self.db.save_progress(id, downloaded_bytes, &task.chunks);
                        let _ = self.db.update_status(id, &task.status, None);
                    }
                    Ok(DownloadOutcome::RestartRequired) => {
                        task.total_size = None;
                        task.downloaded_bytes = 0;
                        task.supports_ranges = false;
                        task.etag = None;
                        task.last_modified = None;
                        task.chunks.clear();
                        task.status = DownloadStatus::Queued;
                        let _ = self.db.update_download_metadata(task);
                    }
                    Err(err) => {
                        task.status = DownloadStatus::Failed(err);
                        let _ = self.db.save_progress(id, task.downloaded_bytes, &task.chunks);
                        let _ = self.db.update_status(id, &task.status, None);
                    }
                }
            }
            EngineEvent::YouTubeProgress { id, update } => {
                let elapsed_secs = self.start_instant.elapsed().as_secs_f64();
                if let Some(task) = self.tasks.get_mut(&id) {
                    match update {
                        YtProgressUpdate::Progress {
                            downloaded_bytes,
                            total_bytes,
                            speed_bps,
                            eta_seconds,
                        } => {
                            if let Some(total) = total_bytes {
                                task.total_size = Some(total);
                            }
                            task.downloaded_bytes = downloaded_bytes;
                            task.speed_bps = speed_bps;
                            task.eta_seconds = eta_seconds;
                            task.status_detail = None;
                            push_speed_sample(task, elapsed_secs, speed_bps);
                        }
                        YtProgressUpdate::IntermediateDestination(_) => {}
                        YtProgressUpdate::FinalDestination(path) => {
                            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                                if !name.ends_with(".part") {
                                    task.filename = name.to_string();
                                }
                            }
                        }
                        YtProgressUpdate::StatusDetail(detail) => {
                            task.status_detail = Some(detail);
                            task.speed_bps = 0.0;
                            task.eta_seconds = None;
                        }
                    }
                }
            }
            EngineEvent::YouTubeFinished { id, result } => {
                self.youtube_runs.remove(&id);
                let Some(task) = self.tasks.get_mut(&id) else {
                    return;
                };
                task.speed_bps = 0.0;
                task.eta_seconds = None;
                task.status_detail = None;

                match result {
                    Ok(YouTubeOutcome::Completed {
                        final_filename,
                        downloaded_bytes,
                    }) => {
                        task.filename = final_filename;
                        if downloaded_bytes > 0 {
                            task.downloaded_bytes = downloaded_bytes;
                            task.total_size = Some(downloaded_bytes);
                        } else if let Some(t) = task.total_size {
                            task.downloaded_bytes = t;
                        }
                        task.status = DownloadStatus::Completed;
                        task.completed_at = Some(Utc::now());
                        let _ = self.db.update_download_metadata(task);
                    }
                    Ok(YouTubeOutcome::Paused) => {
                        task.status = DownloadStatus::Paused;
                        let _ = self
                            .db
                            .save_total_and_progress(id, task.total_size, task.downloaded_bytes);
                        let _ = self.db.update_status(id, &task.status, None);
                    }
                    Err(err) => {
                        task.status = DownloadStatus::Failed(err);
                        let _ = self
                            .db
                            .save_total_and_progress(id, task.total_size, task.downloaded_bytes);
                        let _ = self.db.update_status(id, &task.status, None);
                    }
                }
            }
            EngineEvent::TorrentStarted { id, result } => {
                self.starting_torrents.remove(&id);
                match result {
                    Ok((tid, handle)) => {
                        let Some(task) = self.tasks.get_mut(&id) else {
                            let engine = Arc::clone(&self.torrent_engine);
                            tokio::spawn(async move {
                                let _ = engine.delete(tid, false).await;
                            });
                            return;
                        };
                        if !matches!(task.status, DownloadStatus::Downloading) {
                            let engine = Arc::clone(&self.torrent_engine);
                            tokio::spawn(async move {
                                let _ = engine.pause(&handle).await;
                            });
                            return;
                        }
                        if let Some(meta_name) =
                            handle.with_metadata(|m| m.name.clone()).ok().flatten()
                        {
                            task.filename = sanitize_filename(&meta_name);
                        }
                        if let DownloadKind::Torrent {
                            ref mut info_hash, ..
                        } = task.kind
                        {
                            *info_hash = Some(handle.info_hash().as_string());
                        }
                        task.status_detail = Some("Connecting to peers...".to_string());
                        let _ = self.db.update_download_metadata(task);
                        self.live_torrents.insert(id, (tid, handle));
                    }
                    Err(err) => {
                        if let Some(task) = self.tasks.get_mut(&id) {
                            task.status = DownloadStatus::Failed(err);
                            task.status_detail = None;
                            let _ = self.db.update_status(id, &task.status, None);
                        }
                    }
                }
            }
        }
    }

    fn dispatch_queued(&mut self) {
        let active_slots =
            self.active_runs.len() + self.youtube_runs.len() + self.live_torrents.len() + self.starting_torrents.len();
        if active_slots >= self.config.max_concurrent_downloads {
            return;
        }
        let mut available = self.config.max_concurrent_downloads - active_slots;

        let queued_ids: Vec<DownloadId> = self
            .task_order
            .iter()
            .rev()
            .copied()
            .filter(|id| {
                self.tasks
                    .get(id)
                    .is_some_and(|t| matches!(t.status, DownloadStatus::Queued))
            })
            .collect();

        for id in queued_ids {
            if available == 0 {
                break;
            }
            let Some(task) = self.tasks.get(&id).cloned() else {
                continue;
            };
            match &task.kind {
                DownloadKind::Http => {
                    if task.total_size.is_none() && task.chunks.is_empty() {
                        if let Some(t) = self.tasks.get_mut(&id) {
                            t.status = DownloadStatus::Probing;
                            let _ = self.db.update_status(id, &t.status, None);
                        }
                        self.spawn_initial_probe(id);
                        continue;
                    }
                    self.start_download_worker(id);
                    available -= 1;
                }
                DownloadKind::YouTube { .. } => {
                    self.start_youtube_worker(id);
                    available -= 1;
                }
                DownloadKind::Torrent { .. } => {
                    self.start_torrent_worker(id);
                    available -= 1;
                }
            }
        }
    }

    fn start_download_worker(&mut self, id: DownloadId) {
        let Some(task) = self.tasks.get_mut(&id) else {
            return;
        };
        task.status = DownloadStatus::Downloading;
        let _ = self.db.update_status(id, &task.status, None);
        let task_clone = task.clone();

        let (cancel_tx, cancel_rx) = watch::channel(false);
        let task_limiter = Arc::new(RateLimiter::new_kbps(task_clone.speed_limit_kbps));
        let progress_slot: Arc<Mutex<Option<LiveProgressHandle>>> = Arc::new(Mutex::new(None));
        let progress_slot_clone = Arc::clone(&progress_slot);

        let client = self.client.clone();
        let global_limiter = Arc::clone(&self.global_limiter);
        let limiter_clone = Arc::clone(&task_limiter);
        let event_tx = self.event_tx.clone();

        self.last_bytes.insert(id, task_clone.downloaded_bytes);

        let join_handle = tokio::spawn(async move {
            let res = run_download(
                client,
                task_clone,
                global_limiter,
                limiter_clone,
                cancel_rx,
                |handle| {
                    *progress_slot_clone.lock() = Some(handle);
                },
            )
            .await
            .map_err(|e| match e {
                WorkerError::Cancelled => String::new(),
                other => other.to_string(),
            });

            let _ = event_tx.send(EngineEvent::DownloadFinished { id, result: res });
        });

        self.active_runs.insert(
            id,
            ActiveRun {
                cancel_tx,
                limiter: task_limiter,
                progress: progress_slot,
                join_handle,
            },
        );
    }

    fn start_youtube_worker(&mut self, id: DownloadId) {
        let Some(ytdlp) = self.media_engine.ytdlp_path.clone() else {
            if let Some(task) = self.tasks.get_mut(&id) {
                task.status = DownloadStatus::Failed(
                    "Media Engine (yt-dlp + ffmpeg) not installed".to_string(),
                );
                let _ = self.db.update_status(id, &task.status, None);
            }
            return;
        };
        let ffmpeg = self.media_engine.ffmpeg_path.clone();

        let Some(task) = self.tasks.get_mut(&id) else {
            return;
        };
        let DownloadKind::YouTube {
            url,
            height,
            is_audio_only,
            audio_ext,
            ..
        } = task.kind.clone()
        else {
            return;
        };

        task.status = DownloadStatus::Downloading;
        task.status_detail = Some("Starting yt-dlp...".to_string());
        let _ = self.db.update_status(id, &task.status, None);

        let save_dir = task.save_dir.clone();
        let filename = task.filename.clone();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let event_tx = self.event_tx.clone();

        let join_handle = tokio::spawn(async move {
            let prog_tx = event_tx.clone();
            let res = run_youtube_download(
                &ytdlp,
                ffmpeg.as_deref(),
                &url,
                &save_dir,
                &filename,
                height,
                is_audio_only,
                audio_ext.as_deref(),
                cancel_rx,
                move |update| {
                    let _ = prog_tx.send(EngineEvent::YouTubeProgress { id, update });
                },
            )
            .await;

            let _ = event_tx.send(EngineEvent::YouTubeFinished { id, result: res });
        });

        self.youtube_runs.insert(
            id,
            ActiveYouTube {
                cancel_tx,
                join_handle,
            },
        );
    }

    fn start_torrent_worker(&mut self, id: DownloadId) {
        let Some(task) = self.tasks.get_mut(&id) else {
            return;
        };
        let DownloadKind::Torrent {
            source,
            selected_files,
            ..
        } = task.kind.clone()
        else {
            return;
        };

        task.status = DownloadStatus::Downloading;
        task.status_detail = Some("Starting torrent session...".to_string());
        let _ = self.db.update_status(id, &task.status, None);
        self.starting_torrents.insert(id);

        let save_dir = task.save_dir.clone();
        let engine = Arc::clone(&self.torrent_engine);
        let tx = self.event_tx.clone();

        tokio::spawn(async move {
            let result = engine.start_or_resume(&source, &save_dir, &selected_files).await;
            let _ = tx.send(EngineEvent::TorrentStarted { id, result });
        });
    }

    fn poll_torrents(&mut self) {
        let elapsed_secs = self.start_instant.elapsed().as_secs_f64();
        let ids: Vec<DownloadId> = self.live_torrents.keys().copied().collect();
        let mut finished_ids = Vec::new();

        for id in ids {
            let Some((tid, handle)) = self.live_torrents.get(&id).cloned() else {
                continue;
            };
            let stats = handle.stats();
            let (total, dl, dl_bps, ul_bps, peers, seen, finished, err) =
                TorrentEngine::extract_stats(&stats);

            if let Some(task) = self.tasks.get_mut(&id) {
                if let Some(t) = total {
                    task.total_size = Some(t);
                }
                task.downloaded_bytes = dl;
                task.speed_bps = dl_bps;
                task.upload_bps = ul_bps;
                task.peers_connected = peers;
                task.seeders = seen;
                task.eta_seconds = match (task.total_size, dl_bps > 1.0) {
                    (Some(t), true) if t > dl => Some(((t - dl) as f64 / dl_bps).ceil() as u64),
                    _ => None,
                };

                if let Some(err_msg) = err {
                    task.status = DownloadStatus::Failed(err_msg);
                    task.speed_bps = 0.0;
                    task.upload_bps = 0.0;
                    task.status_detail = None;
                    let _ = self.db.update_download_metadata(task);
                    finished_ids.push(id);
                } else if finished {
                    task.status = DownloadStatus::Completed;
                    task.completed_at = Some(Utc::now());
                    task.speed_bps = 0.0;
                    task.upload_bps = 0.0;
                    task.eta_seconds = None;
                    task.status_detail = None;
                    if let Some(t) = task.total_size {
                        task.downloaded_bytes = t;
                    }
                    let _ = self.db.update_download_metadata(task);
                    // Pause seeding automatically once marked Completed so torrent slots free cleanly.
                    let engine = Arc::clone(&self.torrent_engine);
                    tokio::spawn(async move {
                        let _ = engine.pause(&handle).await;
                    });
                    let _ = tid;
                    finished_ids.push(id);
                } else {
                    task.status_detail = match stats.state {
                        TorrentStatsState::Initializing => Some("Checking files...".to_string()),
                        TorrentStatsState::Live => None,
                        TorrentStatsState::Paused => Some("Paused".to_string()),
                        TorrentStatsState::Error => Some("Error".to_string()),
                    };
                    push_speed_sample(task, elapsed_secs, dl_bps);
                }
            }
        }

        for id in finished_ids {
            self.live_torrents.remove(&id);
        }
    }

    fn pause_download(&mut self, id: DownloadId) {
        if let Some(cancel) = self.probing_cancels.remove(&id) {
            let _ = cancel.send(true);
            if let Some(task) = self.tasks.get_mut(&id) {
                task.status = DownloadStatus::Paused;
                let _ = self.db.update_status(id, &task.status, None);
            }
            return;
        }

        if let Some(run) = self.active_runs.get(&id) {
            let _ = run.cancel_tx.send(true);
            if let Some(handle) = run.progress.lock().as_ref() {
                let (dl, chunks) = handle.snapshot();
                if let Some(task) = self.tasks.get_mut(&id) {
                    task.downloaded_bytes = dl;
                    task.chunks = chunks;
                    task.speed_bps = 0.0;
                    task.eta_seconds = None;
                }
            }
            return;
        }

        if let Some(yt) = self.youtube_runs.get(&id) {
            let _ = yt.cancel_tx.send(true);
            if let Some(task) = self.tasks.get_mut(&id) {
                task.speed_bps = 0.0;
                task.eta_seconds = None;
                task.status_detail = Some("Pausing...".to_string());
            }
            return;
        }

        if let Some((_, handle)) = self.live_torrents.remove(&id) {
            let engine = Arc::clone(&self.torrent_engine);
            tokio::spawn(async move {
                let _ = engine.pause(&handle).await;
            });
            if let Some(task) = self.tasks.get_mut(&id) {
                task.status = DownloadStatus::Paused;
                task.speed_bps = 0.0;
                task.upload_bps = 0.0;
                task.peers_connected = 0;
                task.eta_seconds = None;
                task.status_detail = None;
                let _ = self
                    .db
                    .save_total_and_progress(id, task.total_size, task.downloaded_bytes);
                let _ = self.db.update_status(id, &task.status, None);
            }
            return;
        }

        if self.starting_torrents.contains(&id) {
            if let Some(task) = self.tasks.get_mut(&id) {
                task.status = DownloadStatus::Paused;
                task.status_detail = None;
                let _ = self.db.update_status(id, &task.status, None);
            }
            return;
        }

        if let Some(task) = self.tasks.get_mut(&id) {
            if matches!(task.status, DownloadStatus::Queued | DownloadStatus::Probing) {
                task.status = DownloadStatus::Paused;
                let _ = self.db.update_status(id, &task.status, None);
            }
        }
    }

    fn delete_download(&mut self, id: DownloadId, delete_file: bool) {
        if let Some(cancel) = self.probing_cancels.remove(&id) {
            let _ = cancel.send(true);
        }
        self.custom_named_ids.remove(&id);
        self.last_bytes.remove(&id);
        self.task_order.retain(|x| *x != id);
        self.starting_torrents.remove(&id);

        let maybe_http = self.active_runs.remove(&id);
        let maybe_yt = self.youtube_runs.remove(&id);
        let maybe_torrent = self.live_torrents.remove(&id);

        if let Some(task) = self.tasks.remove(&id) {
            let _ = self.db.delete_download(id);
            let part = task.part_path();
            let final_p = task.final_path();

            if let Some((tid, _)) = maybe_torrent {
                let engine = Arc::clone(&self.torrent_engine);
                tokio::spawn(async move {
                    let _ = engine.delete(tid, delete_file).await;
                });
            } else if let Some(yt) = maybe_yt {
                let _ = yt.cancel_tx.send(true);
                tokio::spawn(async move {
                    let _ = tokio::time::timeout(Duration::from_millis(800), yt.join_handle).await;
                    if delete_file {
                        let _ = fs::remove_file(&final_p);
                    }
                    let _ = fs::remove_file(&part);
                });
            } else if let Some(run) = maybe_http {
                let _ = run.cancel_tx.send(true);
                tokio::spawn(async move {
                    let _ = tokio::time::timeout(Duration::from_millis(800), run.join_handle).await;
                    let _ = fs::remove_file(part);
                    if delete_file {
                        let _ = fs::remove_file(final_p);
                    }
                });
            } else {
                let _ = fs::remove_file(part);
                if delete_file {
                    if final_p.is_dir() {
                        let _ = fs::remove_dir_all(final_p);
                    } else {
                        let _ = fs::remove_file(final_p);
                    }
                }
            }
        } else {
            if let Some(run) = maybe_http {
                let _ = run.cancel_tx.send(true);
                run.join_handle.abort();
            }
            if let Some(yt) = maybe_yt {
                let _ = yt.cancel_tx.send(true);
                yt.join_handle.abort();
            }
            if let Some((tid, _)) = maybe_torrent {
                let engine = Arc::clone(&self.torrent_engine);
                tokio::spawn(async move {
                    let _ = engine.delete(tid, delete_file).await;
                });
            }
        }
    }

    fn sample_live_progress(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f64();
        if dt < 0.01 {
            return;
        }
        self.last_tick = now;
        let elapsed_secs = now.duration_since(self.start_instant).as_secs_f64();

        for (id, run) in &self.active_runs {
            let Some(handle) = run.progress.lock().as_ref().map(|h| h.snapshot()) else {
                continue;
            };
            let (dl, chunks) = handle;
            if let Some(task) = self.tasks.get_mut(id) {
                let prev = self.last_bytes.insert(*id, dl).unwrap_or(dl);
                let delta = dl.saturating_sub(prev) as f64;
                let inst_bps = delta / dt;
                task.speed_bps = if task.speed_bps <= 0.0 {
                    inst_bps
                } else {
                    task.speed_bps * 0.72 + inst_bps * 0.28
                };
                task.downloaded_bytes = dl;
                task.chunks = chunks;
                task.eta_seconds = match (task.total_size, task.speed_bps > 1.0) {
                    (Some(total), true) if total > dl => {
                        Some(((total - dl) as f64 / task.speed_bps).ceil() as u64)
                    }
                    _ => None,
                };
                push_speed_sample(task, elapsed_secs, task.speed_bps);
            }
        }
    }

    fn checkpoint_active_to_db(&mut self) {
        for (id, run) in &self.active_runs {
            if let Some(handle) = run.progress.lock().as_ref() {
                let (dl, chunks) = handle.snapshot();
                let _ = self.db.save_progress(*id, dl, &chunks);
            }
        }
        for id in self.youtube_runs.keys() {
            if let Some(task) = self.tasks.get(id) {
                let _ = self
                    .db
                    .save_total_and_progress(*id, task.total_size, task.downloaded_bytes);
            }
        }
        for id in self.live_torrents.keys() {
            if let Some(task) = self.tasks.get(id) {
                let _ = self
                    .db
                    .save_total_and_progress(*id, task.total_size, task.downloaded_bytes);
            }
        }
    }

    async fn shutdown(&mut self) {
        for (_, cancel) in self.probing_cancels.drain() {
            let _ = cancel.send(true);
        }
        let runs: Vec<(DownloadId, ActiveRun)> = self.active_runs.drain().collect();
        for (_, run) in &runs {
            let _ = run.cancel_tx.send(true);
        }
        for (id, run) in runs {
            let _ = tokio::time::timeout(Duration::from_millis(500), run.join_handle).await;
            if let Some(task) = self.tasks.get_mut(&id) {
                if let Some(handle) = run.progress.lock().as_ref() {
                    let (dl, chunks) = handle.snapshot();
                    task.downloaded_bytes = dl;
                    task.chunks = chunks;
                }
                if task.status.is_running() {
                    task.status = DownloadStatus::Paused;
                    let _ = self.db.save_progress(id, task.downloaded_bytes, &task.chunks);
                    let _ = self.db.update_status(id, &task.status, None);
                }
            }
        }

        let yt_runs: Vec<(DownloadId, ActiveYouTube)> = self.youtube_runs.drain().collect();
        for (_, yt) in &yt_runs {
            let _ = yt.cancel_tx.send(true);
        }
        for (id, yt) in yt_runs {
            let _ = tokio::time::timeout(Duration::from_millis(500), yt.join_handle).await;
            if let Some(task) = self.tasks.get_mut(&id) {
                if task.status.is_running() {
                    task.status = DownloadStatus::Paused;
                    let _ = self
                        .db
                        .save_total_and_progress(id, task.total_size, task.downloaded_bytes);
                    let _ = self.db.update_status(id, &task.status, None);
                }
            }
        }

        let torrent_ids: Vec<DownloadId> = self.live_torrents.keys().copied().collect();
        for id in torrent_ids {
            if let Some(task) = self.tasks.get_mut(&id) {
                if task.status.is_running() {
                    task.status = DownloadStatus::Paused;
                    let _ = self
                        .db
                        .save_total_and_progress(id, task.total_size, task.downloaded_bytes);
                    let _ = self.db.update_status(id, &task.status, None);
                }
            }
        }
        self.live_torrents.clear();
        self.torrent_engine.stop_if_running().await;
    }

    fn sync_snapshot(&self) {
        let mut ordered_tasks = Vec::with_capacity(self.task_order.len());
        let mut total_speed_bps = 0.0;
        let mut active_count = 0usize;

        for id in &self.task_order {
            if let Some(task) = self.tasks.get(id) {
                if task.status.is_running() {
                    total_speed_bps += task.speed_bps;
                    active_count += 1;
                }
                ordered_tasks.push(task.clone());
            }
        }

        let mut snap = self.snapshot.write();
        snap.tasks = ordered_tasks;
        snap.total_speed_bps = total_speed_bps;
        snap.active_count = active_count;
        snap.media_engine = self.media_engine.clone();
        snap.config = self.config.clone();
    }

    fn reserved_filenames_in_dir(&self, save_dir: &std::path::Path) -> HashSet<String> {
        self.tasks
            .values()
            .filter(|t| t.save_dir == save_dir)
            .map(|t| t.filename.to_ascii_lowercase())
            .collect()
    }

    fn reserved_filenames_in_dir_except(
        &self,
        save_dir: &std::path::Path,
        except_id: DownloadId,
    ) -> HashSet<String> {
        self.tasks
            .values()
            .filter(|t| t.id != except_id && t.save_dir == save_dir)
            .map(|t| t.filename.to_ascii_lowercase())
            .collect()
    }
}

fn push_speed_sample(task: &mut DownloadTask, elapsed_secs: f64, speed_bps: f64) {
    let should_push = task
        .speed_history
        .last()
        .is_none_or(|last| elapsed_secs - last.timestamp_secs >= 0.2);
    if should_push {
        task.speed_history.push(SpeedSample {
            timestamp_secs: elapsed_secs,
            bytes_per_sec: speed_bps,
        });
        let cutoff = elapsed_secs - 60.0;
        if let Some(pos) = task
            .speed_history
            .iter()
            .position(|s| s.timestamp_secs >= cutoff)
        {
            if pos > 0 {
                task.speed_history.drain(..pos);
            }
        }
    }
}
