use crate::models::{
    format_bytes, format_eta, format_speed, DownloadId, DownloadKind, DownloadStatus,
    DownloadTask, UiCommand,
};
use crate::platform::open_in_explorer;
use crate::ui::theme::{
    circle_glass_button, compact_pill_button, meowsic_card_frame, meowsic_chunk_pills,
    meowsic_progress_bar, meowsic_well_frame, paint_source_tile, pill_badge, primary_pill_button,
    MeowsicPalette, VectorIcon,
};
use eframe::egui::{self, vec2, Color32, RichText, Rounding, Sense, Stroke};
use egui_plot::{Line, Plot, PlotPoints};
use tokio::sync::mpsc;

pub enum QueueAction {
    Select(Option<DownloadId>),
    RequestDelete(DownloadId),
    ClearCompleted,
    OpenAddUrl,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct QueueStats {
    pub total_speed_bps: f64,
    pub active_count: usize,
    pub completed_count: usize,
    pub total_downloaded_bytes: u64,
}

pub fn show_queue(
    ui: &mut egui::Ui,
    tasks: &[&DownloadTask],
    stats: &QueueStats,
    selected_id: Option<DownloadId>,
    is_dragging_file: bool,
    cmd_tx: &mpsc::UnboundedSender<UiCommand>,
) -> Option<QueueAction> {
    let mut out_action = None;

    egui::ScrollArea::vertical()
        .id_salt("download_queue_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let avail_w = ui.available_width();
            let max_w = 1180.0_f32;
            let side_pad = ((avail_w - max_w) * 0.5).max(16.0);
            let content_w = (avail_w - side_pad * 2.0).max(320.0);

            egui::Frame::none()
                .inner_margin(egui::Margin {
                    left: side_pad,
                    right: side_pad,
                    top: 12.0,
                    bottom: 20.0,
                })
                .show(ui, |ui| {
                    ui.set_width(content_w);

                    render_telemetry_strip(ui, stats, cmd_tx, &mut out_action);
                    ui.add_space(12.0);

                    if tasks.is_empty() {
                        ui.add_space(28.0);
                        ui.vertical_centered(|ui| {
                            meowsic_card_frame(false, false).show(ui, |ui| {
                                ui.set_max_width(content_w.min(480.0));
                                ui.vertical_centered(|ui| {
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new("No downloads in this view")
                                            .size(16.0)
                                            .strong()
                                            .color(MeowsicPalette::TEXT_PRIMARY),
                                    );
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new(
                                            "Paste an HTTP link, YouTube URL, or Magnet — or drag a .torrent file anywhere",
                                        )
                                        .size(12.5)
                                        .color(MeowsicPalette::TEXT_SECONDARY),
                                    );
                                    ui.add_space(12.0);
                                    if primary_pill_button(ui, "+ Add URL").clicked() {
                                        out_action = Some(QueueAction::OpenAddUrl);
                                    }
                                    ui.add_space(4.0);
                                });
                            });

                            ui.add_space(12.0);
                            ui.scope(|ui| {
                                ui.set_max_width(content_w.min(480.0));
                                render_dropzone_card(ui, is_dragging_file, &mut out_action);
                            });
                        });
                        return;
                    }

                    for (idx, task) in tasks.iter().enumerate() {
                        if idx > 0 {
                            ui.add_space(10.0);
                        }

                        let is_selected = selected_id == Some(task.id);
                        let hover_id = ui.make_persistent_id(("card_hover", task.id));
                        let prev_hovered =
                            ui.data(|d| d.get_temp::<bool>(hover_id)).unwrap_or(false);

                        let resp = meowsic_card_frame(prev_hovered, is_selected).show(ui, |ui| {
                            render_download_card(ui, task, is_selected, cmd_tx, &mut out_action);
                        });
                        let now_hovered = ui.rect_contains_pointer(resp.response.rect);
                        ui.data_mut(|d| d.insert_temp(hover_id, now_hovered));
                    }

                    if tasks.len() <= 2 {
                        ui.add_space(12.0);
                        render_dropzone_card(ui, is_dragging_file, &mut out_action);
                    }
                });
        });

    out_action
}

fn render_telemetry_strip(
    ui: &mut egui::Ui,
    stats: &QueueStats,
    cmd_tx: &mpsc::UnboundedSender<UiCommand>,
    out_action: &mut Option<QueueAction>,
) {
    egui::Frame::none()
        .fill(MeowsicPalette::SURFACE_BASE)
        .rounding(Rounding::same(12.0))
        .stroke(Stroke::new(1.0_f32, Color32::from_white_alpha(16)))
        .inner_margin(egui::Margin::symmetric(14.0, 8.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let spd_str = if stats.total_speed_bps > 0.0 {
                    format_speed(stats.total_speed_bps)
                } else {
                    "0.0 KB/s".to_string()
                };
                telemetry_metric(
                    ui,
                    "Total Speed",
                    &spd_str,
                    if stats.total_speed_bps > 0.0 {
                        MeowsicPalette::APPLE_RED
                    } else {
                        MeowsicPalette::TEXT_SECONDARY
                    },
                );

                telemetry_divider(ui);
                telemetry_metric(
                    ui,
                    "Active Transfers",
                    &stats.active_count.to_string(),
                    if stats.active_count > 0 {
                        MeowsicPalette::TEXT_PRIMARY
                    } else {
                        MeowsicPalette::TEXT_SECONDARY
                    },
                );

                telemetry_divider(ui);
                telemetry_metric(
                    ui,
                    "Completed",
                    &stats.completed_count.to_string(),
                    if stats.completed_count > 0 {
                        MeowsicPalette::SUCCESS_GREEN
                    } else {
                        MeowsicPalette::TEXT_SECONDARY
                    },
                );

                telemetry_divider(ui);
                telemetry_metric(
                    ui,
                    "Total Downloaded",
                    &format_bytes(stats.total_downloaded_bytes),
                    MeowsicPalette::TEXT_PRIMARY,
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;

                    if stats.completed_count > 0
                        && compact_pill_button(ui, "Clear Completed", 24.0, None).clicked()
                    {
                        *out_action = Some(QueueAction::ClearCompleted);
                    }

                    if stats.active_count > 0
                        && compact_pill_button(ui, "Pause All", 24.0, None).clicked()
                    {
                        let _ = cmd_tx.send(UiCommand::PauseAll);
                    }
                });
            });
        });
}

fn telemetry_metric(ui: &mut egui::Ui, label: &str, value: &str, value_color: Color32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            RichText::new(label)
                .size(11.5)
                .color(MeowsicPalette::TEXT_MUTED),
        );
        ui.label(
            RichText::new(value)
                .monospace()
                .size(12.0)
                .strong()
                .color(value_color),
        );
    });
}

fn telemetry_divider(ui: &mut egui::Ui) {
    ui.add_space(6.0);
    let (rect, _) = ui.allocate_exact_size(vec2(1.0, 16.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, Rounding::ZERO, MeowsicPalette::DIVIDER);
    ui.add_space(6.0);
}

fn render_dropzone_card(
    ui: &mut egui::Ui,
    is_dragging_file: bool,
    out_action: &mut Option<QueueAction>,
) {
    let border = if is_dragging_file {
        Stroke::new(1.5_f32, MeowsicPalette::APPLE_RED)
    } else {
        Stroke::new(1.0_f32, Color32::from_white_alpha(22))
    };
    let fill = if is_dragging_file {
        MeowsicPalette::CARD_SELECTED_BG
    } else {
        Color32::from_rgb(15, 15, 18)
    };

    let resp = egui::Frame::none()
        .fill(fill)
        .rounding(Rounding::same(16.0))
        .stroke(border)
        .inner_margin(egui::Margin::symmetric(20.0, 18.0))
        .show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(if is_dragging_file {
                        "Release to preview .torrent file"
                    } else {
                        "Drop .torrent files here  •  or click to add a URL / Magnet"
                    })
                    .size(13.0)
                    .color(if is_dragging_file {
                        MeowsicPalette::APPLE_RED
                    } else {
                        MeowsicPalette::TEXT_SECONDARY
                    }),
                );
            });
        })
        .response;

    if resp.interact(Sense::click()).clicked() {
        *out_action = Some(QueueAction::OpenAddUrl);
    }
}

fn render_download_card(
    ui: &mut egui::Ui,
    task: &DownloadTask,
    expanded: bool,
    cmd_tx: &mpsc::UnboundedSender<UiCommand>,
    out_action: &mut Option<QueueAction>,
) {
    let inner_w = ui.available_width();
    let mut toggle_expand = false;

    // 1. Top Row: 42px source tile | Center 2-line title+stats | Right 34x34 buttons (aligned to top edge)
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;

        paint_source_tile(ui, &task.kind);
        ui.add_space(12.0);

        let center_w = (inner_w - 42.0 - 12.0 - 124.0 - 12.0).max(200.0);
        ui.allocate_ui_with_layout(
            vec2(center_w, 42.0),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.set_width(center_w);
                ui.spacing_mut().item_spacing = vec2(6.0, 4.0);

                    // Line 1: Truncated filename + Kind badge + Semantic Status pill
                    let badges_reserve = match &task.status {
                        DownloadStatus::Completed | DownloadStatus::Paused | DownloadStatus::Failed(_) => 195.0,
                        _ => 125.0,
                    };
                    let title_budget = (center_w - badges_reserve).max(100.0);

                    let line1 = ui.horizontal(|ui| {
                        let title_clicked = ui
                            .scope(|ui| {
                                ui.set_max_width(title_budget);
                                let lbl = ui.add(
                                    egui::Label::new(
                                        RichText::new(&task.filename)
                                            .size(14.0)
                                            .strong()
                                            .color(MeowsicPalette::TEXT_PRIMARY),
                                    )
                                    .truncate()
                                    .sense(Sense::click()),
                                );
                                let clicked = lbl.clicked();
                                lbl.on_hover_text(&task.filename);
                                clicked
                            })
                            .inner;
                        if title_clicked {
                            toggle_expand = true;
                        }

                        render_kind_pill(ui, task);
                        render_status_pill(ui, task);
                    });
                    if line1.response.interact(Sense::click()).clicked() {
                        toggle_expand = true;
                    }

                    // Line 2: Monospace metrics (or concise error + compact Retry pill when Failed)
                    let line2 = ui.horizontal(|ui| {
                        let size_part = match task.total_size {
                            Some(total) if matches!(task.status, DownloadStatus::Completed) => {
                                format_bytes(total)
                            }
                            Some(total) => format!(
                                "{} / {}",
                                format_bytes(task.downloaded_bytes),
                                format_bytes(total)
                            ),
                            None => format_bytes(task.downloaded_bytes),
                        };

                        ui.label(
                            RichText::new(size_part)
                                .monospace()
                                .size(12.0)
                                .color(MeowsicPalette::TEXT_SECONDARY),
                        );

                        if task.status.is_running() {
                            ui.label(
                                RichText::new("•")
                                    .size(12.0)
                                    .color(MeowsicPalette::TEXT_MUTED),
                            );
                            let speed_text = if task.speed_bps > 0.0 {
                                format_speed(task.speed_bps)
                            } else {
                                "0.0 KB/s".to_string()
                            };
                            ui.label(
                                RichText::new(speed_text)
                                    .monospace()
                                    .size(12.0)
                                    .color(if task.speed_bps > 0.0 {
                                        MeowsicPalette::APPLE_RED
                                    } else {
                                        MeowsicPalette::TEXT_SECONDARY
                                    }),
                            );

                            if task.kind.is_torrent() && task.upload_bps > 100.0 {
                                ui.label(
                                    RichText::new(format!("↑ {}", format_speed(task.upload_bps)))
                                        .monospace()
                                        .size(11.5)
                                        .color(MeowsicPalette::INFO_BLUE),
                                );
                            }

                            if let Some(ref detail) = task.status_detail {
                                ui.label(
                                    RichText::new("•")
                                        .size(12.0)
                                        .color(MeowsicPalette::TEXT_MUTED),
                                );
                                ui.label(
                                    RichText::new(detail)
                                        .size(12.0)
                                        .color(MeowsicPalette::TEXT_SECONDARY),
                                );
                            } else if let Some(eta) = task.eta_seconds {
                                ui.label(
                                    RichText::new("•")
                                        .size(12.0)
                                        .color(MeowsicPalette::TEXT_MUTED),
                                );
                                ui.label(
                                    RichText::new(format!("ETA {}", format_eta(Some(eta))))
                                        .monospace()
                                        .size(12.0)
                                        .color(MeowsicPalette::TEXT_SECONDARY),
                                );
                            }
                        } else if let DownloadStatus::Failed(ref err) = task.status {
                            ui.label(
                                RichText::new("•")
                                    .size(12.0)
                                    .color(MeowsicPalette::TEXT_MUTED),
                            );
                            let retry_reserve = 72.0;
                            let err_budget = (ui.available_width() - retry_reserve).max(80.0);
                            ui.scope(|ui| {
                                ui.set_max_width(err_budget);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(err)
                                            .size(11.5)
                                            .color(MeowsicPalette::ERROR_RED),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(err);
                            });

                            if compact_pill_button(
                                ui,
                                "Retry",
                                20.0,
                                Some(MeowsicPalette::APPLE_RED),
                            )
                            .clicked()
                            {
                                let _ = cmd_tx.send(UiCommand::Resume(task.id));
                            }
                        }
                    });
                    if line2.response.interact(Sense::click()).clicked() {
                        toggle_expand = true;
                    }
                },
            );

            ui.add_space(12.0);

            // Right (124x42): three uniform 34x34 circular glass buttons centered vertically alongside tile
            ui.allocate_ui_with_layout(
                vec2(124.0, 42.0),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;

                    if circle_glass_button(ui, VectorIcon::Delete, 34.0, "Delete", true).clicked() {
                        *out_action = Some(QueueAction::RequestDelete(task.id));
                    }

                    if circle_glass_button(ui, VectorIcon::Folder, 34.0, "Show in Explorer", false)
                        .clicked()
                    {
                        let target = if task.final_path().exists() {
                            task.final_path()
                        } else if task.part_path().exists() {
                            task.part_path()
                        } else {
                            task.save_dir.clone()
                        };
                        open_in_explorer(&target);
                    }

                    match &task.status {
                        DownloadStatus::Downloading
                        | DownloadStatus::Probing
                        | DownloadStatus::Queued => {
                            if circle_glass_button(ui, VectorIcon::Pause, 34.0, "Pause", false)
                                .clicked()
                            {
                                let _ = cmd_tx.send(UiCommand::Pause(task.id));
                            }
                        }
                        DownloadStatus::Paused | DownloadStatus::Failed(_) => {
                            let tip = if matches!(task.status, DownloadStatus::Failed(_)) {
                                "Retry"
                            } else {
                                "Resume"
                            };
                            if circle_glass_button(ui, VectorIcon::Play, 34.0, tip, false)
                                .clicked()
                            {
                                let _ = cmd_tx.send(UiCommand::Resume(task.id));
                            }
                        }
                        DownloadStatus::Completed => {}
                    }
                },
            );
    });

    // 2. Progress Bar Row: Full inner_w below Top Row
    ui.add_space(10.0);
    let frac = task.progress_fraction();
    let is_paused = matches!(task.status, DownloadStatus::Paused | DownloadStatus::Queued);
    let is_failed = matches!(task.status, DownloadStatus::Failed(_));
    if meowsic_progress_bar(ui, frac, is_paused, is_failed).clicked() {
        toggle_expand = true;
    }

    if toggle_expand {
        *out_action = Some(QueueAction::Select(if expanded {
            None
        } else {
            Some(task.id)
        }));
    }

    // 3. Expanded Details Row
    if expanded {
        ui.add_space(8.0);
        meowsic_well_frame().show(ui, |ui| {
            render_expanded_details(ui, task);
        });
    }
}

fn render_kind_pill(ui: &mut egui::Ui, task: &DownloadTask) {
    match &task.kind {
        DownloadKind::Http => {
            let label = if task.supports_ranges {
                format!("HTTP {}x", task.chunks.len().max(task.chunk_count as usize))
            } else {
                "HTTP 1x".to_string()
            };
            pill_badge(
                ui,
                &label,
                MeowsicPalette::INFO_BLUE,
                Color32::from_rgba_unmultiplied(10, 132, 255, 28),
                Color32::from_rgba_unmultiplied(10, 132, 255, 76),
            );
        }
        DownloadKind::YouTube {
            height,
            is_audio_only,
            audio_ext,
            ..
        } => {
            let tag = if *is_audio_only {
                format!(
                    "YouTube {}",
                    audio_ext.as_deref().unwrap_or("M4A").to_ascii_uppercase()
                )
            } else if let Some(h) = height {
                format!("YouTube {h}p")
            } else {
                "YouTube".to_string()
            };
            pill_badge(
                ui,
                &tag,
                MeowsicPalette::APPLE_RED,
                MeowsicPalette::APPLE_RED_TINT,
                MeowsicPalette::APPLE_RED_BORDER,
            );
        }
        DownloadKind::Torrent { .. } => {
            let tag = if task.status.is_running() {
                format!("Torrent • {} peers", task.peers_connected)
            } else {
                "Torrent".to_string()
            };
            pill_badge(
                ui,
                &tag,
                MeowsicPalette::SUCCESS_GREEN,
                Color32::from_rgba_unmultiplied(48, 209, 88, 24),
                Color32::from_rgba_unmultiplied(48, 209, 88, 72),
            );
        }
    }
}

fn render_status_pill(ui: &mut egui::Ui, task: &DownloadTask) {
    match &task.status {
        DownloadStatus::Downloading => {
            pill_badge(
                ui,
                "Downloading",
                MeowsicPalette::APPLE_RED,
                MeowsicPalette::APPLE_RED_TINT,
                MeowsicPalette::APPLE_RED_BORDER,
            );
        }
        DownloadStatus::Completed => {
            pill_badge(
                ui,
                "Completed",
                MeowsicPalette::SUCCESS_GREEN,
                Color32::from_rgba_unmultiplied(48, 209, 88, 28),
                Color32::from_rgba_unmultiplied(48, 209, 88, 76),
            );
        }
        DownloadStatus::Paused => {
            pill_badge(
                ui,
                "Paused",
                MeowsicPalette::WARNING_AMBER,
                Color32::from_rgba_unmultiplied(255, 159, 10, 28),
                Color32::from_rgba_unmultiplied(255, 159, 10, 76),
            );
        }
        DownloadStatus::Failed(msg) => {
            let r = pill_badge(
                ui,
                "Failed",
                MeowsicPalette::ERROR_RED,
                Color32::from_rgba_unmultiplied(255, 69, 58, 28),
                Color32::from_rgba_unmultiplied(255, 69, 58, 76),
            );
            r.on_hover_text(msg);
        }
        _ => {}
    }
}

fn render_expanded_details(ui: &mut egui::Ui, task: &DownloadTask) {
    match &task.kind {
        DownloadKind::Http => {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("MULTI-CHUNK SEGMENTS")
                        .size(11.0)
                        .color(MeowsicPalette::TEXT_MUTED)
                        .strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{:.1}%", task.progress_fraction() * 100.0))
                            .monospace()
                            .size(11.5)
                            .color(MeowsicPalette::TEXT_SECONDARY),
                    );
                });
            });
            ui.add_space(6.0);
            meowsic_chunk_pills(ui, &task.chunks);
            ui.add_space(8.0);
        }
        DownloadKind::YouTube { format_label, .. } => {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Format: {format_label}"))
                        .size(12.0)
                        .color(MeowsicPalette::TEXT_PRIMARY),
                );
            });
            ui.add_space(6.0);
        }
        DownloadKind::Torrent { info_hash, .. } => {
            ui.horizontal(|ui| {
                let hash_label = info_hash
                    .as_deref()
                    .map(|h| format!("Hash: {}", &h[..12.min(h.len())]))
                    .unwrap_or_else(|| "Hash: resolving".to_string());
                ui.label(
                    RichText::new(hash_label)
                        .monospace()
                        .size(11.5)
                        .color(MeowsicPalette::TEXT_SECONDARY),
                );
                ui.separator();
                ui.label(
                    RichText::new(format!(
                        "Peers: {} live / {} seen  •  Upload: {}",
                        task.peers_connected,
                        task.seeders,
                        format_speed(task.upload_bps)
                    ))
                    .monospace()
                    .size(11.5)
                    .color(MeowsicPalette::TEXT_SECONDARY),
                );
            });
            ui.add_space(6.0);
        }
    }

    // Clickable URL & Save Path metadata rows
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("URL:")
                .size(11.5)
                .color(MeowsicPalette::TEXT_MUTED),
        );
        let url_resp = ui
            .add(
                egui::Label::new(
                    RichText::new(&task.url)
                        .monospace()
                        .size(11.0)
                        .color(MeowsicPalette::TEXT_SECONDARY),
                )
                .truncate()
                .sense(Sense::click()),
            )
            .on_hover_text("Click to copy URL");
        if url_resp.clicked() {
            ui.ctx().copy_text(task.url.clone());
        }
    });

    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Save:")
                .size(11.5)
                .color(MeowsicPalette::TEXT_MUTED),
        );
        let path_str = task.save_dir.to_string_lossy().into_owned();
        let path_resp = ui
            .add(
                egui::Label::new(
                    RichText::new(&path_str)
                        .monospace()
                        .size(11.0)
                        .color(MeowsicPalette::TEXT_SECONDARY),
                )
                .truncate()
                .sense(Sense::click()),
            )
            .on_hover_text("Click to copy save folder");
        if path_resp.clicked() {
            ui.ctx().copy_text(path_str);
        }
    });

    if !task.speed_history.is_empty() {
        ui.add_space(8.0);
        let latest_t = task
            .speed_history
            .last()
            .map(|s| s.timestamp_secs)
            .unwrap_or(0.0);
        let points: PlotPoints = task
            .speed_history
            .iter()
            .map(|s| [s.timestamp_secs - latest_t, s.bytes_per_sec / (1024.0 * 1024.0)])
            .collect();
        let line = Line::new(points)
            .color(MeowsicPalette::APPLE_RED)
            .width(1.8_f32)
            .fill(0.0_f32);

        egui::Frame::none()
            .fill(MeowsicPalette::CANVAS_AMOLED)
            .rounding(Rounding::same(10.0))
            .stroke(Stroke::new(1.0_f32, MeowsicPalette::DIVIDER))
            .inner_margin(egui::Margin::same(4.0))
            .show(ui, |ui| {
                Plot::new(("meowsic_spark", task.id))
                    .height(84.0)
                    .allow_drag(false)
                    .allow_zoom(false)
                    .allow_scroll(false)
                    .allow_boxed_zoom(false)
                    .show_background(false)
                    .include_x(-60.0)
                    .include_x(0.0)
                    .include_y(0.0)
                    .include_y(1.0)
                    .label_formatter(|_, v| format!("{:.0}s: {:.2} MB/s", v.x, v.y))
                    .show(ui, |plot_ui| {
                        plot_ui.line(line);
                    });
            });
    }
}
