pub mod add_modal;
pub mod queue;
pub mod settings_modal;
pub mod theme;
pub mod toolbar;

use crate::engine::{is_magnet_url, is_torrent_file_path, is_youtube_url, RepaintHandle};
use crate::models::{
    format_speed, AppSnapshot, DownloadId, DownloadStatus, DownloadTask, UiCommand,
};
use crate::platform::{TrayAction, TrayController};
use add_modal::{is_valid_http_url, AddModalState};
use eframe::egui::{self, vec2, Color32, RichText, Rounding, Stroke};
use parking_lot::{Mutex, RwLock};
use queue::{QueueAction, QueueStats};
use settings_modal::SettingsModalState;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use theme::{ghost_pill_button, meowsic_modal_frame, primary_pill_button, MeowsicPalette};
use tokio::sync::mpsc;
use toolbar::{QueueFilter, TabCounts, ToolbarAction};

const SPEED_CAP_PRESETS: &[(u64, &str)] = &[
    (0, "Unlimited"),
    (512, "512 KB/s"),
    (1024, "1 MB/s"),
    (2048, "2 MB/s"),
    (5120, "5 MB/s"),
    (10240, "10 MB/s"),
    (25600, "25 MB/s"),
];

struct DeleteConfirmState {
    id: DownloadId,
    filename: String,
    has_files_on_disk: bool,
    delete_disk_file: bool,
}

pub struct DownXApp {
    cmd_tx: mpsc::UnboundedSender<UiCommand>,
    snapshot: Arc<RwLock<AppSnapshot>>,
    selected_id: Option<DownloadId>,
    filter: QueueFilter,
    search_query: String,
    add_modal: AddModalState,
    settings_modal: SettingsModalState,
    delete_confirm: Option<DeleteConfirmState>,
    pending_torrent_pick: Arc<Mutex<Option<PathBuf>>>,
    tray: Option<TrayController>,
    allow_quit: bool,
    clipboard: Option<arboard::Clipboard>,
    last_clipboard_check: Instant,
    last_seen_clipboard: Option<String>,
}

impl DownXApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        cmd_tx: mpsc::UnboundedSender<UiCommand>,
        snapshot: Arc<RwLock<AppSnapshot>>,
        repaint: RepaintHandle,
    ) -> Self {
        theme::apply_meowsic_theme(&cc.egui_ctx);
        repaint.set_egui_ctx(cc.egui_ctx.clone());

        let tray = TrayController::create(repaint);
        let initial_config = snapshot.read().config.clone();
        let mut clipboard = arboard::Clipboard::new().ok();
        let initial_clip = clipboard.as_mut().and_then(|cb| cb.get_text().ok());

        Self {
            cmd_tx,
            snapshot,
            selected_id: None,
            filter: QueueFilter::All,
            search_query: String::new(),
            add_modal: AddModalState::new(&initial_config),
            settings_modal: SettingsModalState::new(&initial_config),
            delete_confirm: None,
            pending_torrent_pick: Arc::new(Mutex::new(None)),
            tray,
            allow_quit: false,
            clipboard,
            last_clipboard_check: Instant::now(),
            last_seen_clipboard: initial_clip,
        }
    }

    fn read_clipboard_source(&mut self) -> Option<String> {
        let text = self.clipboard.as_mut()?.get_text().ok()?;
        let trimmed = text.trim();
        if is_valid_http_url(trimmed) || is_youtube_url(trimmed) || is_magnet_url(trimmed) {
            Some(trimmed.to_string())
        } else {
            None
        }
    }

    fn open_add_modal_from_clipboard(&mut self, snap: &AppSnapshot) {
        let clip_src = self.read_clipboard_source();
        self.add_modal.open_with_source(
            &snap.config,
            clip_src,
            snap.media_engine.is_ready(),
            &self.cmd_tx,
        );
    }

    fn open_torrent_file_dialog(&self, ctx: &egui::Context, default_dir: PathBuf) {
        let slot = Arc::clone(&self.pending_torrent_pick);
        let repaint_ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut dlg = rfd::FileDialog::new().add_filter("Torrent Files", &["torrent"]);
            if default_dir.exists() {
                dlg = dlg.set_directory(default_dir);
            }
            if let Some(path) = dlg.pick_file() {
                *slot.lock() = Some(path);
                repaint_ctx.request_repaint();
            }
        });
    }

    fn handle_tray_and_close(&mut self, ctx: &egui::Context, minimize_to_tray: bool) {
        if let Some(ref tray) = self.tray {
            for action in tray.poll_actions() {
                match action {
                    TrayAction::ShowWindow => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    TrayAction::PauseAll => {
                        let _ = self.cmd_tx.send(UiCommand::PauseAll);
                    }
                    TrayAction::Quit => {
                        self.allow_quit = true;
                        let _ = self.cmd_tx.send(UiCommand::Shutdown);
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
        }

        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_quit {
            if minimize_to_tray && self.tray.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            } else {
                self.allow_quit = true;
                let _ = self.cmd_tx.send(UiCommand::Shutdown);
            }
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context, snap: &AppSnapshot) {
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::N)) {
            let clip_src = self.read_clipboard_source();
            self.add_modal.open_with_source(
                &snap.config,
                clip_src,
                snap.media_engine.is_ready(),
                &self.cmd_tx,
            );
            return;
        }

        let modal_open = self.add_modal.open || self.settings_modal.open || self.delete_confirm.is_some();
        if modal_open || ctx.wants_keyboard_input() {
            return;
        }

        if ctx.input(|i| i.key_pressed(egui::Key::Space)) {
            if let Some(id) = self.selected_id {
                if let Some(task) = snap.tasks.iter().find(|t| t.id == id) {
                    if task.status.is_active_filter() {
                        let _ = self.cmd_tx.send(UiCommand::Pause(id));
                    } else if matches!(task.status, DownloadStatus::Paused | DownloadStatus::Failed(_)) {
                        let _ = self.cmd_tx.send(UiCommand::Resume(id));
                    }
                }
            }
        }

        if ctx.input(|i| i.key_pressed(egui::Key::Delete)) {
            if let Some(id) = self.selected_id {
                self.request_delete(id, snap);
            }
        }
    }

    fn request_delete(&mut self, id: DownloadId, snap: &AppSnapshot) {
        let Some(task) = snap.tasks.iter().find(|t| t.id == id) else {
            return;
        };
        let has_files = task.final_path().exists() || task.part_path().exists();
        if !has_files {
            let _ = self.cmd_tx.send(UiCommand::Delete {
                id,
                delete_file: false,
            });
            if self.selected_id == Some(id) {
                self.selected_id = None;
            }
        } else {
            self.delete_confirm = Some(DeleteConfirmState {
                id,
                filename: task.filename.clone(),
                has_files_on_disk: has_files,
                delete_disk_file: false,
            });
        }
    }

    fn show_delete_confirm(&mut self, ctx: &egui::Context) {
        let Some(ref mut confirm) = self.delete_confirm else {
            return;
        };

        let mut close = false;
        let mut confirmed = false;

        egui::Window::new("Delete Download")
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .min_width(420.0)
            .max_width(420.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(meowsic_modal_frame())
            .show(ctx, |ui| {
                ui.label(
                    RichText::new(format!("Remove \"{}\" from queue?", confirm.filename))
                        .size(13.5)
                        .color(MeowsicPalette::TEXT_PRIMARY),
                );
                if confirm.has_files_on_disk {
                    ui.add_space(8.0);
                    ui.checkbox(
                        &mut confirm.delete_disk_file,
                        "Also delete downloaded files from disk",
                    );
                }
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ghost_pill_button(ui, "Cancel").clicked() {
                        close = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if primary_pill_button(ui, "Delete").clicked() {
                            confirmed = true;
                            close = true;
                        }
                    });
                });
            });

        if confirmed {
            let id = confirm.id;
            let delete_file = confirm.delete_disk_file;
            let _ = self.cmd_tx.send(UiCommand::Delete { id, delete_file });
            if self.selected_id == Some(id) {
                self.selected_id = None;
            }
        }
        if close {
            self.delete_confirm = None;
        }
    }

    fn show_bottom_status_bar(&self, ctx: &egui::Context, snap: &AppSnapshot) {
        egui::TopBottomPanel::bottom("meowsic_status_bar")
            .exact_height(38.0)
            .frame(
                egui::Frame::none()
                    .fill(MeowsicPalette::SURFACE_BASE)
                    .stroke(Stroke::new(1.0_f32, MeowsicPalette::DIVIDER))
                    .inner_margin(egui::Margin::symmetric(20.0, 6.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    // Left: Compact live engine badge
                    let media_ready = snap.media_engine.is_ready();
                    let status_text = if snap.active_count > 0 {
                        format!(
                            "{} active • {}",
                            snap.active_count,
                            format_speed(snap.total_speed_bps)
                        )
                    } else if media_ready {
                        "Engine Ready".to_string()
                    } else {
                        "HTTP / Torrent Ready".to_string()
                    };
                    ui.label(
                        RichText::new(status_text)
                            .monospace()
                            .size(11.5)
                            .color(if snap.active_count > 0 {
                                MeowsicPalette::APPLE_RED
                            } else {
                                MeowsicPalette::TEXT_MUTED
                            }),
                    );

                    // Center: Floating 24px glass Speed Cap pill (never clipped vertically)
                    let cap_label = SPEED_CAP_PRESETS
                        .iter()
                        .find(|(kbps, _)| *kbps == snap.config.global_speed_limit_kbps)
                        .map(|(_, l)| (*l).to_string())
                        .unwrap_or_else(|| format!("{} KB/s", snap.config.global_speed_limit_kbps));

                    let cap_text = format!("Cap: {cap_label}");
                    let pill_w = 136.0;
                    let right_text = "©2026 downX • siddharth-dev";
                    let approx_right_w = 155.0;
                    let left_remain = (ui.available_width() - approx_right_w - pill_w) * 0.5;
                    if left_remain > 8.0 {
                        ui.add_space(left_remain);
                    }

                    ui.scope(|ui| {
                        let v = ui.visuals_mut();
                        v.widgets.inactive.bg_fill = MeowsicPalette::GLASS_FILL;
                        v.widgets.inactive.weak_bg_fill = MeowsicPalette::GLASS_FILL;
                        v.widgets.inactive.bg_stroke =
                            Stroke::new(1.0_f32, MeowsicPalette::GLASS_RIM_SOFT);
                        v.widgets.inactive.rounding = Rounding::same(255.0);
                        v.widgets.hovered.rounding = Rounding::same(255.0);
                        v.widgets.active.rounding = Rounding::same(255.0);
                        ui.spacing_mut().button_padding = vec2(10.0, 2.0);

                        egui::ComboBox::from_id_salt("footer_speed_cap")
                            .width(pill_w)
                            .height(24.0)
                            .selected_text(
                                RichText::new(cap_text)
                                    .monospace()
                                    .size(11.5)
                                    .color(MeowsicPalette::ICON_IDLE),
                            )
                            .show_ui(ui, |ui| {
                                for &(kbps, label) in SPEED_CAP_PRESETS {
                                    if ui
                                        .selectable_label(
                                            snap.config.global_speed_limit_kbps == kbps,
                                            label,
                                        )
                                        .clicked()
                                    {
                                        let _ = self.cmd_tx.send(UiCommand::SetGlobalSpeedLimit(kbps));
                                    }
                                }
                            });
                    });

                    // Right: Subtle muted footer signature
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(right_text)
                                .size(11.5)
                                .color(Color32::from_rgb(110, 110, 115)),
                        );
                    });
                });
            });
    }
}

impl eframe::App for DownXApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let (snap_clone, http_results, yt_results, torrent_results) = {
            let mut guard = self.snapshot.write();
            let http = std::mem::take(&mut guard.probe_results);
            let yt = std::mem::take(&mut guard.youtube_probes);
            let tor = std::mem::take(&mut guard.torrent_previews);
            (guard.clone(), http, yt, tor)
        };

        let mut http_tmp = http_results;
        let mut yt_tmp = yt_results;
        let mut tor_tmp = torrent_results;
        self.add_modal.poll_async_results(
            &mut http_tmp,
            &mut yt_tmp,
            &mut tor_tmp,
            &snap_clone.media_engine,
            &self.cmd_tx,
        );

        // Handle native .torrent file picker completion
        if let Some(torrent_path) = self.pending_torrent_pick.lock().take() {
            self.add_modal.open_with_source(
                &snap_clone.config,
                Some(torrent_path.to_string_lossy().into_owned()),
                snap_clone.media_engine.is_ready(),
                &self.cmd_tx,
            );
        }

        // Handle drag-and-drop .torrent file onto window
        let dropped_torrent = ctx.input(|i| {
            i.raw.dropped_files.iter().find_map(|f| {
                f.path
                    .as_ref()
                    .filter(|p| is_torrent_file_path(p))
                    .map(|p| p.to_string_lossy().into_owned())
            })
        });
        if let Some(torrent_src) = dropped_torrent {
            self.add_modal.open_with_source(
                &snap_clone.config,
                Some(torrent_src),
                snap_clone.media_engine.is_ready(),
                &self.cmd_tx,
            );
        }

        self.handle_tray_and_close(ctx, snap_clone.config.minimize_to_tray);
        self.handle_shortcuts(ctx, &snap_clone);

        // Periodic clipboard monitoring
        if snap_clone.config.monitor_clipboard
            && !self.add_modal.open
            && self.last_clipboard_check.elapsed() >= Duration::from_millis(1200)
        {
            self.last_clipboard_check = Instant::now();
            if let Some(raw) = self.clipboard.as_mut().and_then(|cb| cb.get_text().ok()) {
                let changed = self.last_seen_clipboard.as_deref() != Some(raw.as_str());
                if changed {
                    self.last_seen_clipboard = Some(raw.clone());
                    let trimmed = raw.trim();
                    if is_valid_http_url(trimmed) || is_youtube_url(trimmed) || is_magnet_url(trimmed) {
                        self.add_modal.open_with_source(
                            &snap_clone.config,
                            Some(trimmed.to_string()),
                            snap_clone.media_engine.is_ready(),
                            &self.cmd_tx,
                        );
                    }
                }
            }
        }

        let is_dragging_file = ctx.input(|i| !i.raw.hovered_files.is_empty());

        let (counts, stats) = compute_counts_and_stats(&snap_clone);

        if let Some(action) =
            toolbar::show_toolbar(ctx, &mut self.filter, &mut self.search_query, &counts)
        {
            match action {
                ToolbarAction::OpenAddUrl => self.open_add_modal_from_clipboard(&snap_clone),
                ToolbarAction::OpenTorrentPicker => {
                    self.open_torrent_file_dialog(ctx, snap_clone.config.default_save_dir.clone());
                }
                ToolbarAction::OpenSettings => {
                    self.settings_modal.open_from(&snap_clone.config, &self.cmd_tx);
                }
            }
        }

        self.show_bottom_status_bar(ctx, &snap_clone);

        let query_lower = self.search_query.trim().to_ascii_lowercase();
        let filtered: Vec<&DownloadTask> = snap_clone
            .tasks
            .iter()
            .filter(|t| matches_filter(t, self.filter))
            .filter(|t| {
                query_lower.is_empty()
                    || t.filename.to_ascii_lowercase().contains(&query_lower)
                    || t.url.to_ascii_lowercase().contains(&query_lower)
            })
            .collect();

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(MeowsicPalette::CANVAS_AMOLED))
            .show(ctx, |ui| {
                if let Some(act) = queue::show_queue(
                    ui,
                    &filtered,
                    &stats,
                    self.selected_id,
                    is_dragging_file,
                    &self.cmd_tx,
                ) {
                    match act {
                        QueueAction::Select(id) => self.selected_id = id,
                        QueueAction::RequestDelete(id) => self.request_delete(id, &snap_clone),
                        QueueAction::ClearCompleted => {
                            let _ = self.cmd_tx.send(UiCommand::ClearCompleted);
                        }
                        QueueAction::OpenAddUrl => self.open_add_modal_from_clipboard(&snap_clone),
                    }
                }
            });

        self.add_modal
            .show(ctx, &snap_clone.media_engine, &self.cmd_tx);
        self.settings_modal
            .show(ctx, &snap_clone.media_engine, &self.cmd_tx);
        self.show_delete_confirm(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let _ = self.cmd_tx.send(UiCommand::Shutdown);
    }
}

fn compute_counts_and_stats(snap: &AppSnapshot) -> (TabCounts, QueueStats) {
    let mut counts = TabCounts {
        all: snap.tasks.len(),
        ..Default::default()
    };
    let mut total_downloaded_bytes = 0u64;

    for t in &snap.tasks {
        total_downloaded_bytes = total_downloaded_bytes.saturating_add(t.downloaded_bytes);
        if t.status.is_active_filter() {
            counts.active += 1;
        }
        if t.kind.is_youtube() {
            counts.youtube += 1;
        }
        if t.kind.is_torrent() {
            counts.torrents += 1;
        }
        if matches!(t.status, DownloadStatus::Completed) {
            counts.completed += 1;
        }
        if matches!(t.status, DownloadStatus::Paused) {
            counts.paused += 1;
        }
    }

    let stats = QueueStats {
        total_speed_bps: snap.total_speed_bps,
        active_count: snap.active_count,
        completed_count: counts.completed,
        total_downloaded_bytes,
    };
    (counts, stats)
}

fn matches_filter(task: &DownloadTask, filter: QueueFilter) -> bool {
    match filter {
        QueueFilter::All => true,
        QueueFilter::Active => task.status.is_active_filter(),
        QueueFilter::YouTube => task.kind.is_youtube(),
        QueueFilter::Torrents => task.kind.is_torrent(),
        QueueFilter::Completed => matches!(task.status, DownloadStatus::Completed),
        QueueFilter::Paused => matches!(task.status, DownloadStatus::Paused),
    }
}
