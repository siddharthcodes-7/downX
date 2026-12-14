use crate::config::AppConfig;
use crate::engine::{is_magnet_url, is_youtube_url};
use crate::models::{
    format_bytes, AddDownloadRequest, MediaEngineStatus, ProbeResult, TorrentPreviewInfo,
    UiCommand, YouTubeProbeInfo,
};
use crate::ui::theme::{
    ghost_pill_button, glass_pill_button, meowsic_modal_frame, meowsic_progress_bar,
    meowsic_well_frame, primary_pill_button, MeowsicPalette,
};
use eframe::egui::{self, RichText, Rounding, Stroke};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc;
use url::Url;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModalKind {
    Http,
    YouTube,
    Torrent,
}

pub struct AddModalState {
    pub open: bool,
    kind: ModalKind,
    pub url_input: String,
    pub filename_input: String,
    pub save_dir_input: String,
    pub chunks: u8,
    pub active_probe_id: Option<Uuid>,
    pub probed_url: String,
    pub http_probe: Option<Result<ProbeResult, String>>,
    pub yt_probe: Option<Result<YouTubeProbeInfo, String>>,
    pub selected_yt_idx: usize,
    pub torrent_preview: Option<Result<TorrentPreviewInfo, String>>,
    pub torrent_selected_files: HashSet<usize>,
    pub waiting_yt_install_probe: bool,
    pub error_msg: Option<String>,
    pending_folder_pick: Arc<Mutex<Option<PathBuf>>>,
}

impl AddModalState {
    pub fn new(config: &AppConfig) -> Self {
        Self {
            open: false,
            kind: ModalKind::Http,
            url_input: String::new(),
            filename_input: String::new(),
            save_dir_input: config.default_save_dir.to_string_lossy().to_string(),
            chunks: config.default_chunks,
            active_probe_id: None,
            probed_url: String::new(),
            http_probe: None,
            yt_probe: None,
            selected_yt_idx: 0,
            torrent_preview: None,
            torrent_selected_files: HashSet::new(),
            waiting_yt_install_probe: false,
            error_msg: None,
            pending_folder_pick: Arc::new(Mutex::new(None)),
        }
    }

    pub fn open_with_source(
        &mut self,
        config: &AppConfig,
        source: Option<String>,
        media_ready: bool,
        cmd_tx: &mpsc::UnboundedSender<UiCommand>,
    ) {
        self.open = true;
        self.filename_input.clear();
        self.save_dir_input = config.default_save_dir.to_string_lossy().to_string();
        self.chunks = config.default_chunks;
        self.active_probe_id = None;
        self.probed_url.clear();
        self.http_probe = None;
        self.yt_probe = None;
        self.selected_yt_idx = 0;
        self.torrent_preview = None;
        self.torrent_selected_files.clear();
        self.waiting_yt_install_probe = false;
        self.error_msg = None;
        self.kind = ModalKind::Http;

        if let Some(src) = source {
            self.url_input = src;
            self.trigger_probe(media_ready, cmd_tx);
        } else {
            self.url_input.clear();
        }
    }

    pub fn trigger_probe(
        &mut self,
        media_ready: bool,
        cmd_tx: &mpsc::UnboundedSender<UiCommand>,
    ) {
        let trimmed = self.url_input.trim().to_string();
        if trimmed.is_empty() {
            self.error_msg = Some("Enter an HTTP/HTTPS URL, YouTube URL, or Magnet link".to_string());
            return;
        }

        self.error_msg = None;
        self.http_probe = None;
        self.yt_probe = None;
        self.torrent_preview = None;
        self.torrent_selected_files.clear();

        if is_magnet_url(&trimmed) || trimmed.to_ascii_lowercase().ends_with(".torrent") {
            self.kind = ModalKind::Torrent;
            let req_id = Uuid::new_v4();
            self.active_probe_id = Some(req_id);
            self.probed_url = trimmed.clone();
            let _ = cmd_tx.send(UiCommand::PreviewTorrent {
                request_id: req_id,
                source: trimmed,
            });
            return;
        }

        if is_youtube_url(&trimmed) {
            self.kind = ModalKind::YouTube;
            if !media_ready {
                self.waiting_yt_install_probe = true;
                return;
            }
            let req_id = Uuid::new_v4();
            self.active_probe_id = Some(req_id);
            self.probed_url = trimmed.clone();
            let _ = cmd_tx.send(UiCommand::ProbeYouTube {
                request_id: req_id,
                url: trimmed,
            });
            return;
        }

        if !is_valid_http_url(&trimmed) {
            self.kind = ModalKind::Http;
            self.error_msg = Some("Enter a valid http://, https://, YouTube, or magnet: URL".to_string());
            return;
        }

        self.kind = ModalKind::Http;
        let req_id = Uuid::new_v4();
        self.active_probe_id = Some(req_id);
        self.probed_url = trimmed.clone();
        let _ = cmd_tx.send(UiCommand::ProbeUrl {
            request_id: req_id,
            url: trimmed,
            referer: None,
            user_agent: None,
            cookies: None,
        });
    }

    pub fn poll_async_results(
        &mut self,
        http_results: &mut HashMap<Uuid, Result<ProbeResult, String>>,
        yt_results: &mut HashMap<Uuid, Result<YouTubeProbeInfo, String>>,
        torrent_results: &mut HashMap<Uuid, Result<TorrentPreviewInfo, String>>,
        media_status: &MediaEngineStatus,
        cmd_tx: &mpsc::UnboundedSender<UiCommand>,
    ) {
        if let Some(picked) = self.pending_folder_pick.lock().take() {
            self.save_dir_input = picked.to_string_lossy().to_string();
        }

        if self.open
            && self.kind == ModalKind::YouTube
            && self.waiting_yt_install_probe
            && media_status.is_ready()
            && self.active_probe_id.is_none()
            && self.yt_probe.is_none()
        {
            self.waiting_yt_install_probe = false;
            self.trigger_probe(true, cmd_tx);
        }

        if let Some(req_id) = self.active_probe_id {
            if let Some(res) = http_results.remove(&req_id) {
                self.active_probe_id = None;
                if let Ok(ref probed) = res {
                    if self.filename_input.trim().is_empty() {
                        self.filename_input = probed.filename.clone();
                    }
                    if !probed.supports_ranges {
                        self.chunks = 1;
                    }
                }
                self.http_probe = Some(res);
            } else if let Some(res) = yt_results.remove(&req_id) {
                self.active_probe_id = None;
                self.selected_yt_idx = 0;
                self.yt_probe = Some(res);
            } else if let Some(res) = torrent_results.remove(&req_id) {
                self.active_probe_id = None;
                if let Ok(ref info) = res {
                    self.torrent_selected_files = info.files.iter().map(|f| f.index).collect();
                }
                self.torrent_preview = Some(res);
            }
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        media_status: &MediaEngineStatus,
        cmd_tx: &mpsc::UnboundedSender<UiCommand>,
    ) {
        if !self.open {
            return;
        }

        let title = match self.kind {
            ModalKind::Http => "Add Download",
            ModalKind::YouTube => "YouTube Downloader",
            ModalKind::Torrent => "Add Torrent",
        };

        let mut still_open = self.open;
        egui::Window::new(title)
            .open(&mut still_open)
            .collapsible(false)
            .resizable(false)
            .default_width(540.0)
            .min_width(540.0)
            .max_width(540.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(meowsic_modal_frame())
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("URL or .torrent Path")
                        .size(12.0)
                        .color(MeowsicPalette::TEXT_SECONDARY),
                );
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.url_input)
                            .desired_width(400.0)
                            .font(egui::FontId::monospace(12.0))
                            .hint_text("https://... | YouTube URL | magnet:?xt=..."),
                    );

                    // Auto-switch kind hint live when user types/pastes a URL
                    if resp.changed() {
                        let t = self.url_input.trim();
                        if is_youtube_url(t) {
                            self.kind = ModalKind::YouTube;
                        } else if is_magnet_url(t) || t.to_ascii_lowercase().ends_with(".torrent") {
                            self.kind = ModalKind::Torrent;
                        } else {
                            self.kind = ModalKind::Http;
                        }
                    }

                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        self.trigger_probe(media_status.is_ready(), cmd_tx);
                    }
                    if glass_pill_button(ui, "Probe").clicked() {
                        self.trigger_probe(media_status.is_ready(), cmd_tx);
                    }
                });

                ui.add_space(10.0);

                match self.kind {
                    ModalKind::Http => self.show_http_section(ui),
                    ModalKind::YouTube => self.show_youtube_section(ui, media_status, cmd_tx),
                    ModalKind::Torrent => self.show_torrent_section(ui),
                }

                ui.add_space(10.0);
                ui.label(
                    RichText::new("Save To Folder")
                        .size(12.0)
                        .color(MeowsicPalette::TEXT_SECONDARY),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.save_dir_input)
                            .desired_width(395.0),
                    );
                    if glass_pill_button(ui, "Browse").clicked() {
                        let initial = PathBuf::from(&self.save_dir_input);
                        let slot = Arc::clone(&self.pending_folder_pick);
                        let repaint_ctx = ctx.clone();
                        std::thread::spawn(move || {
                            let mut dlg = rfd::FileDialog::new();
                            if initial.exists() {
                                dlg = dlg.set_directory(initial);
                            }
                            if let Some(folder) = dlg.pick_folder() {
                                *slot.lock() = Some(folder);
                                repaint_ctx.request_repaint();
                            }
                        });
                    }
                });

                if let Some(ref err) = self.error_msg {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(err)
                            .size(12.0)
                            .color(MeowsicPalette::ERROR_RED),
                    );
                }

                ui.add_space(14.0);

                // Modal Action Row: Left ghost Cancel + Right Apple Red Download
                ui.horizontal(|ui| {
                    if ghost_pill_button(ui, "Cancel").clicked() {
                        self.open = false;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let can_submit = self.can_submit();
                        ui.add_enabled_ui(can_submit, |ui| {
                            if primary_pill_button(ui, "Download").clicked() {
                                self.submit(true, cmd_tx);
                            }
                        });
                        ui.add_enabled_ui(can_submit, |ui| {
                            if glass_pill_button(ui, "Add Paused").clicked() {
                                self.submit(false, cmd_tx);
                            }
                        });
                    });
                });
            });

        if !still_open {
            self.open = false;
        }
    }

    fn show_http_section(&mut self, ui: &mut egui::Ui) {
        if self.active_probe_id.is_some() {
            meowsic_well_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new("Probing HTTP headers (HEAD / Range)...")
                            .size(12.5)
                            .color(MeowsicPalette::TEXT_SECONDARY),
                    );
                });
            });
            ui.add_space(8.0);
        } else if let Some(ref res) = self.http_probe {
            meowsic_well_frame().show(ui, |ui| match res {
                Ok(probed) => {
                    ui.horizontal(|ui| {
                        let size_str = probed
                            .total_size
                            .map(format_bytes)
                            .unwrap_or_else(|| "Unknown size".to_string());
                        ui.label(
                            RichText::new(format!("Size: {size_str}"))
                                .monospace()
                                .size(12.0)
                                .color(MeowsicPalette::TEXT_PRIMARY),
                        );
                        ui.separator();
                        let (txt, col) = if probed.supports_ranges {
                            ("Multi-Chunk Supported", MeowsicPalette::SUCCESS_GREEN)
                        } else {
                            ("Single Stream", MeowsicPalette::WARNING_AMBER)
                        };
                        ui.label(RichText::new(txt).size(12.0).color(col));
                        ui.separator();
                        ui.label(
                            RichText::new(probed.category.label())
                                .size(12.0)
                                .color(MeowsicPalette::TEXT_SECONDARY),
                        );
                    });
                }
                Err(err) => {
                    ui.label(
                        RichText::new(format!("Probe note: {err}"))
                            .size(12.0)
                            .color(MeowsicPalette::WARNING_AMBER),
                    );
                }
            });
            ui.add_space(8.0);
        }

        ui.label(
            RichText::new("File Name (optional override)")
                .size(12.0)
                .color(MeowsicPalette::TEXT_SECONDARY),
        );
        ui.add_space(4.0);
        ui.add(
            egui::TextEdit::singleline(&mut self.filename_input)
                .desired_width(f32::INFINITY)
                .hint_text("Auto-detected from server"),
        );

        ui.add_space(8.0);
        let supports_ranges = self
            .http_probe
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .is_none_or(|p| p.supports_ranges);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Parallel Chunks:")
                    .size(12.0)
                    .color(MeowsicPalette::TEXT_SECONDARY),
            );
            ui.add_enabled(
                supports_ranges,
                egui::Slider::new(&mut self.chunks, 1..=16).integer(),
            );
        });
    }

    fn show_youtube_section(
        &mut self,
        ui: &mut egui::Ui,
        media_status: &MediaEngineStatus,
        cmd_tx: &mpsc::UnboundedSender<UiCommand>,
    ) {
        if !media_status.is_ready() {
            meowsic_well_frame().show(ui, |ui| {
                ui.label(
                    RichText::new("Media Engine Required (yt-dlp + ffmpeg)")
                        .size(13.5)
                        .strong()
                        .color(MeowsicPalette::TEXT_PRIMARY),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "downX downloads official yt-dlp.exe & ffmpeg.exe silently into %APPDATA%\\downX\\bin\\ — no terminal needed.",
                    )
                    .size(12.0)
                    .color(MeowsicPalette::TEXT_SECONDARY),
                );
                ui.add_space(8.0);

                if media_status.installing {
                    let stage = media_status
                        .install_stage
                        .as_deref()
                        .unwrap_or("Installing Media Engine...");
                    ui.label(
                        RichText::new(stage)
                            .size(12.0)
                            .color(MeowsicPalette::APPLE_RED),
                    );
                    ui.add_space(4.0);
                    meowsic_progress_bar(ui, media_status.install_progress, false, false);
                } else {
                    if let Some(ref err) = media_status.install_error {
                        ui.label(
                            RichText::new(err)
                                .size(11.5)
                                .color(MeowsicPalette::ERROR_RED),
                        );
                        ui.add_space(4.0);
                    }
                    if primary_pill_button(ui, "Install Media Engine").clicked() {
                        self.waiting_yt_install_probe = true;
                        let _ = cmd_tx.send(UiCommand::InstallMediaEngine);
                    }
                }
            });
            return;
        }

        if self.active_probe_id.is_some() {
            meowsic_well_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new("Fetching YouTube streams & resolutions...")
                            .size(12.5)
                            .color(MeowsicPalette::TEXT_SECONDARY),
                    );
                });
            });
            return;
        }

        if let Some(ref res) = self.yt_probe {
            meowsic_well_frame().show(ui, |ui| match res {
                Ok(info) => {
                    ui.label(
                        RichText::new(&info.title)
                            .size(14.0)
                            .strong()
                            .color(MeowsicPalette::TEXT_PRIMARY),
                    );
                    ui.horizontal(|ui| {
                        if let Some(ref up) = info.uploader {
                            ui.label(
                                RichText::new(up)
                                    .size(12.0)
                                    .color(MeowsicPalette::TEXT_SECONDARY),
                            );
                        }
                        if let Some(ref dur) = info.duration_string {
                            ui.label(
                                RichText::new(format!("• {dur}"))
                                    .monospace()
                                    .size(12.0)
                                    .color(MeowsicPalette::TEXT_MUTED),
                            );
                        }
                    });
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Select Resolution / Format")
                            .size(11.5)
                            .color(MeowsicPalette::TEXT_MUTED),
                    );
                    ui.add_space(4.0);

                    egui::ScrollArea::vertical()
                        .id_salt("yt_format_list")
                        .max_height(180.0)
                        .show(ui, |ui| {
                            for (idx, fmt) in info.formats.iter().enumerate() {
                                let selected = self.selected_yt_idx == idx;
                                let fill = if selected {
                                    MeowsicPalette::APPLE_RED_TINT
                                } else {
                                    MeowsicPalette::SURFACE_CARD
                                };
                                let stroke = if selected {
                                    Stroke::new(1.0_f32, MeowsicPalette::APPLE_RED_BORDER)
                                } else {
                                    Stroke::new(1.0_f32, MeowsicPalette::DIVIDER)
                                };

                                let resp = egui::Frame::none()
                                    .fill(fill)
                                    .stroke(stroke)
                                    .rounding(Rounding::same(10.0))
                                    .inner_margin(egui::Margin::symmetric(12.0, 7.0))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(&fmt.label)
                                                    .size(13.0)
                                                    .color(if selected {
                                                        MeowsicPalette::APPLE_RED
                                                    } else {
                                                        MeowsicPalette::TEXT_PRIMARY
                                                    })
                                                    .strong(),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    let sz = fmt
                                                        .estimated_size
                                                        .map(|b| format!("~{}", format_bytes(b)))
                                                        .unwrap_or_else(|| "Auto".to_string());
                                                    ui.label(
                                                        RichText::new(sz)
                                                            .monospace()
                                                            .size(11.5)
                                                            .color(MeowsicPalette::TEXT_SECONDARY),
                                                    );
                                                },
                                            );
                                        });
                                    })
                                    .response;

                                if ui
                                    .interact(
                                        resp.rect,
                                        ui.make_persistent_id(("yt_fmt_row", idx)),
                                        egui::Sense::click(),
                                    )
                                    .clicked()
                                {
                                    self.selected_yt_idx = idx;
                                }
                            }
                        });
                }
                Err(err) => {
                    ui.label(
                        RichText::new(format!("YouTube probe failed: {err}"))
                            .size(12.0)
                            .color(MeowsicPalette::ERROR_RED),
                    );
                }
            });
        }
    }

    fn show_torrent_section(&mut self, ui: &mut egui::Ui) {
        if self.active_probe_id.is_some() {
            meowsic_well_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new("Inspecting torrent metadata & file list...")
                            .size(12.5)
                            .color(MeowsicPalette::TEXT_SECONDARY),
                    );
                });
            });
            return;
        }

        if let Some(ref res) = self.torrent_preview {
            meowsic_well_frame().show(ui, |ui| match res {
                Ok(info) => {
                    ui.label(
                        RichText::new(&info.name)
                            .size(14.0)
                            .strong()
                            .color(MeowsicPalette::TEXT_PRIMARY),
                    );
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "{}  •  {} files  •  Hash {}",
                                format_bytes(info.total_size),
                                info.files.len(),
                                &info.info_hash[..12.min(info.info_hash.len())]
                            ))
                            .monospace()
                            .size(11.5)
                            .color(MeowsicPalette::TEXT_SECONDARY),
                        );
                    });

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.small_button("Select All").clicked() {
                            self.torrent_selected_files =
                                info.files.iter().map(|f| f.index).collect();
                        }
                        if ui.small_button("Clear All").clicked() {
                            self.torrent_selected_files.clear();
                        }
                    });
                    ui.add_space(4.0);

                    egui::ScrollArea::vertical()
                        .id_salt("torrent_files_scroll")
                        .max_height(160.0)
                        .show(ui, |ui| {
                            for file in &info.files {
                                let mut checked = self.torrent_selected_files.contains(&file.index);
                                ui.horizontal(|ui| {
                                    if ui.checkbox(&mut checked, "").changed() {
                                        if checked {
                                            self.torrent_selected_files.insert(file.index);
                                        } else {
                                            self.torrent_selected_files.remove(&file.index);
                                        }
                                    }
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&file.path)
                                                .size(12.0)
                                                .color(MeowsicPalette::TEXT_PRIMARY),
                                        )
                                        .truncate(),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                RichText::new(format_bytes(file.size))
                                                    .monospace()
                                                    .size(11.5)
                                                    .color(MeowsicPalette::TEXT_SECONDARY),
                                            );
                                        },
                                    );
                                });
                            }
                        });
                }
                Err(err) => {
                    ui.label(
                        RichText::new(format!("Torrent preview error: {err}"))
                            .size(12.0)
                            .color(MeowsicPalette::ERROR_RED),
                    );
                }
            });
        }
    }

    fn can_submit(&self) -> bool {
        match self.kind {
            ModalKind::Http => is_valid_http_url(&self.url_input),
            ModalKind::YouTube => matches!(self.yt_probe, Some(Ok(_))),
            ModalKind::Torrent => {
                matches!(self.torrent_preview, Some(Ok(ref info)) if !self.torrent_selected_files.is_empty() || info.files.is_empty())
            }
        }
    }

    fn submit(&mut self, start_immediately: bool, cmd_tx: &mpsc::UnboundedSender<UiCommand>) {
        let save_dir = {
            let d = self.save_dir_input.trim();
            if d.is_empty() {
                AppConfig::default().default_save_dir
            } else {
                PathBuf::from(d)
            }
        };

        match self.kind {
            ModalKind::Http => {
                let trimmed = self.url_input.trim().to_string();
                if !is_valid_http_url(&trimmed) {
                    self.error_msg = Some("Enter a valid http:// or https:// URL".to_string());
                    return;
                }
                let probed = if self.probed_url == trimmed {
                    self.http_probe
                        .as_ref()
                        .and_then(|r| r.as_ref().ok())
                        .cloned()
                } else {
                    None
                };
                let filename = {
                    let f = self.filename_input.trim();
                    if f.is_empty() {
                        None
                    } else {
                        Some(f.to_string())
                    }
                };
                let _ = cmd_tx.send(UiCommand::AddDownload(AddDownloadRequest {
                    url: trimmed,
                    filename,
                    save_dir: Some(save_dir),
                    chunk_count: Some(self.chunks.clamp(1, 16)),
                    referer: None,
                    user_agent: None,
                    cookies: None,
                    start_immediately,
                    probed,
                }));
                self.open = false;
            }
            ModalKind::YouTube => {
                if let Some(Ok(ref info)) = self.yt_probe {
                    if let Some(fmt) = info.formats.get(self.selected_yt_idx).cloned() {
                        let _ = cmd_tx.send(UiCommand::AddYouTubeDownload {
                            url: info.url.clone(),
                            title: info.title.clone(),
                            format: fmt,
                            save_dir,
                            start_immediately,
                        });
                        self.open = false;
                    }
                }
            }
            ModalKind::Torrent => {
                if let Some(Ok(ref info)) = self.torrent_preview {
                    let mut selected: Vec<usize> =
                        self.torrent_selected_files.iter().copied().collect();
                    selected.sort_unstable();
                    let _ = cmd_tx.send(UiCommand::AddTorrentDownload {
                        source: info.source.clone(),
                        name: info.name.clone(),
                        info_hash: info.info_hash.clone(),
                        total_size: info.total_size,
                        save_dir,
                        selected_files: selected,
                        start_immediately,
                    });
                    self.open = false;
                }
            }
        }
    }
}

pub fn is_valid_http_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https") && parsed.has_host()
}
