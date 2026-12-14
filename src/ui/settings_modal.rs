use crate::config::AppConfig;
use crate::models::{MediaEngineStatus, UiCommand};
use crate::ui::theme::{
    ghost_pill_button, glass_pill_button, meowsic_modal_frame, meowsic_progress_bar,
    meowsic_well_frame, primary_pill_button, MeowsicPalette,
};
use eframe::egui::{self, RichText};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc;

pub struct SettingsModalState {
    pub open: bool,
    pub draft: AppConfig,
    pub save_dir_text: String,
    pub speed_cap_text: String,
    pending_folder_pick: Arc<Mutex<Option<PathBuf>>>,
}

impl SettingsModalState {
    pub fn new(config: &AppConfig) -> Self {
        Self {
            open: false,
            draft: config.clone(),
            save_dir_text: config.default_save_dir.to_string_lossy().to_string(),
            speed_cap_text: config.global_speed_limit_kbps.to_string(),
            pending_folder_pick: Arc::new(Mutex::new(None)),
        }
    }

    pub fn open_from(&mut self, config: &AppConfig, cmd_tx: &mpsc::UnboundedSender<UiCommand>) {
        self.open = true;
        self.draft = config.clone();
        self.save_dir_text = config.default_save_dir.to_string_lossy().to_string();
        self.speed_cap_text = config.global_speed_limit_kbps.to_string();
        let _ = cmd_tx.send(UiCommand::RefreshMediaEngineStatus);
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
        if let Some(picked) = self.pending_folder_pick.lock().take() {
            self.save_dir_text = picked.to_string_lossy().to_string();
        }

        let mut still_open = self.open;
        egui::Window::new("Settings")
            .open(&mut still_open)
            .collapsible(false)
            .resizable(false)
            .default_width(480.0)
            .min_width(480.0)
            .max_width(480.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(meowsic_modal_frame())
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("Default Save Directory")
                        .size(12.0)
                        .color(MeowsicPalette::TEXT_SECONDARY),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.save_dir_text)
                            .desired_width(335.0),
                    );
                    if glass_pill_button(ui, "Browse").clicked() {
                        let initial = PathBuf::from(&self.save_dir_text);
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

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Default Parallel Chunks:")
                            .size(12.5)
                            .color(MeowsicPalette::TEXT_SECONDARY),
                    );
                    ui.add(egui::Slider::new(&mut self.draft.default_chunks, 1..=16).integer());
                });

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Max Concurrent Downloads:")
                            .size(12.5)
                            .color(MeowsicPalette::TEXT_SECONDARY),
                    );
                    ui.add(
                        egui::Slider::new(&mut self.draft.max_concurrent_downloads, 1..=10)
                            .integer(),
                    );
                });

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Global Speed Cap (KB/s, 0 = Unlimited):")
                            .size(12.5)
                            .color(MeowsicPalette::TEXT_SECONDARY),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.speed_cap_text)
                            .desired_width(90.0)
                            .font(egui::FontId::monospace(12.0)),
                    );
                });

                ui.add_space(6.0);
                ui.checkbox(&mut self.draft.minimize_to_tray, "Minimize to system tray on close");
                ui.checkbox(&mut self.draft.monitor_clipboard, "Monitor clipboard for download URLs");

                ui.add_space(10.0);
                meowsic_well_frame().show(ui, |ui| {
                    ui.label(
                        RichText::new("YouTube Media Engine (yt-dlp + ffmpeg)")
                            .size(12.5)
                            .strong()
                            .color(MeowsicPalette::TEXT_PRIMARY),
                    );
                    ui.add_space(4.0);
                    if media_status.is_ready() {
                        ui.label(
                            RichText::new("Installed and ready in %APPDATA%\\downX\\bin\\")
                                .size(12.0)
                                .color(MeowsicPalette::SUCCESS_GREEN),
                        );
                    } else if media_status.installing {
                        let stage = media_status
                            .install_stage
                            .as_deref()
                            .unwrap_or("Installing...");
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
                        } else {
                            ui.label(
                                RichText::new("Not installed yet. Click below for one-click silent install.")
                                    .size(12.0)
                                    .color(MeowsicPalette::TEXT_SECONDARY),
                            );
                        }
                        ui.add_space(6.0);
                        if primary_pill_button(ui, "Install Media Engine").clicked() {
                            let _ = cmd_tx.send(UiCommand::InstallMediaEngine);
                        }
                    }
                });

                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ghost_pill_button(ui, "Cancel").clicked() {
                        self.open = false;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if primary_pill_button(ui, "Save Settings").clicked() {
                            if !self.save_dir_text.trim().is_empty() {
                                self.draft.default_save_dir =
                                    PathBuf::from(self.save_dir_text.trim());
                            }
                            if let Ok(kbps) = self.speed_cap_text.trim().parse::<u64>() {
                                self.draft.global_speed_limit_kbps = kbps;
                            }
                            let _ = cmd_tx.send(UiCommand::UpdateConfig(self.draft.clone()));
                            self.open = false;
                        }
                    });
                });
            });

        if !still_open {
            self.open = false;
        }
    }
}
