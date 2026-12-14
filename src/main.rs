#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use downx::bridge::run_bridge;
use downx::config::AppConfig;
use downx::db::Database;
use downx::engine::{DownloadManager, RepaintHandle};
use downx::models::{AppSnapshot, UiCommand};
use downx::platform::{acquire_single_instance, build_window_icon};
use downx::ui::DownXApp;
use eframe::egui;
use parking_lot::RwLock;
use std::sync::Arc;
use tokio::sync::mpsc;

fn main() -> eframe::Result<()> {
    let Some(_instance_guard) = acquire_single_instance() else {
        return Ok(());
    };

    let config = AppConfig::load();
    let _ = std::fs::create_dir_all(&config.default_save_dir);

    let db = Database::open(&AppConfig::db_path()).expect("initialize SQLite database");
    let snapshot = Arc::new(RwLock::new(AppSnapshot {
        config: config.clone(),
        ..Default::default()
    }));
    let repaint = RepaintHandle::new();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();

    let bg_snapshot = Arc::clone(&snapshot);
    let bg_repaint = repaint.clone();
    let bg_cmd_tx = cmd_tx.clone();
    let runtime_thread = std::thread::Builder::new()
        .name("downx-tokio".to_string())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("build tokio runtime");
            rt.block_on(async move {
                tokio::spawn(run_bridge(bg_cmd_tx));
                let manager = DownloadManager::new(db, config, bg_snapshot, bg_repaint);
                manager.run(cmd_rx).await;
            });
        })
        .expect("spawn tokio thread");

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("downX — Download Manager")
            .with_inner_size([1160.0, 720.0])
            .with_min_inner_size([880.0, 540.0])
            .with_icon(Arc::new(build_window_icon())),
        ..Default::default()
    };

    let ui_cmd_tx = cmd_tx.clone();
    let ui_snapshot = Arc::clone(&snapshot);
    let ui_repaint = repaint.clone();
    let res = eframe::run_native(
        "downX",
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(DownXApp::new(
                cc,
                ui_cmd_tx,
                ui_snapshot,
                ui_repaint,
            )))
        }),
    );

    let _ = cmd_tx.send(UiCommand::Shutdown);
    let _ = runtime_thread.join();
    res
}
