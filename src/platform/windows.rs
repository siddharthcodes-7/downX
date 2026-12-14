use crate::engine::RepaintHandle;
use eframe::egui;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(
        lp_mutex_attributes: *const core::ffi::c_void,
        b_initial_owner: i32,
        lp_name: *const u16,
    ) -> HANDLE;
}

pub struct SingleInstanceGuard {
    #[cfg(windows)]
    handle: HANDLE,
}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

/// Acquires the named Windows mutex `Local\downX_SingleInstance_Mutex`.
/// Returns `None` when another instance already owns the mutex.
pub fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    #[cfg(windows)]
    {
        let mut wide: Vec<u16> = "Local\\downX_SingleInstance_Mutex"
            .encode_utf16()
            .collect();
        wide.push(0);
        let handle = unsafe { CreateMutexW(core::ptr::null(), 0, wide.as_ptr()) };
        if handle.is_null() {
            return Some(SingleInstanceGuard { handle });
        }
        let err = unsafe { GetLastError() };
        if err == ERROR_ALREADY_EXISTS {
            unsafe {
                CloseHandle(handle);
            }
            return None;
        }
        Some(SingleInstanceGuard { handle })
    }
    #[cfg(not(windows))]
    {
        Some(SingleInstanceGuard {})
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    PauseAll,
    Quit,
}

pub struct TrayController {
    _tray: TrayIcon,
    action_rx: Receiver<TrayAction>,
}

impl TrayController {
    pub fn create(repaint: RepaintHandle) -> Option<Self> {
        let menu = Menu::new();
        let show_item = MenuItem::new("Show downX", true, None);
        let pause_all_item = MenuItem::new("Pause All", true, None);
        let quit_item = MenuItem::new("Quit", true, None);

        let show_id = show_item.id().clone();
        let pause_all_id = pause_all_item.id().clone();
        let quit_id = quit_item.id().clone();

        let _ = menu.append(&show_item);
        let _ = menu.append(&pause_all_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&quit_item);

        let (rgba, width, height) = generate_icon_rgba();
        let icon = Icon::from_rgba(rgba, width, height).ok()?;

        let (action_tx, action_rx) = mpsc::channel();

        let menu_tx = action_tx.clone();
        let menu_repaint = repaint.clone();
        MenuEvent::set_event_handler(Some(move |ev: MenuEvent| {
            let action = if ev.id == show_id {
                Some(TrayAction::ShowWindow)
            } else if ev.id == pause_all_id {
                Some(TrayAction::PauseAll)
            } else if ev.id == quit_id {
                Some(TrayAction::Quit)
            } else {
                None
            };
            if let Some(act) = action {
                let _ = menu_tx.send(act);
                menu_repaint.request_repaint();
            }
        }));

        TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| {
            let show = matches!(
                ev,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            );
            if show {
                let _ = action_tx.send(TrayAction::ShowWindow);
                repaint.request_repaint();
            }
        }));

        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("downX Download Manager")
            .with_icon(icon)
            .with_menu_on_left_click(false)
            .build()
            .ok()?;

        Some(Self {
            _tray: tray,
            action_rx,
        })
    }

    pub fn poll_actions(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();
        while let Ok(act) = self.action_rx.try_recv() {
            actions.push(act);
        }
        actions
    }
}

pub fn build_window_icon() -> egui::IconData {
    let (rgba, width, height) = generate_icon_rgba();
    egui::IconData {
        rgba,
        width,
        height,
    }
}

/// Generates a 32x32 RGBA obsidian + cyan download arrow emblem without external assets.
fn generate_icon_rgba() -> (Vec<u8>, u32, u32) {
    let w = 32u32;
    let h = 32u32;
    let mut rgba = vec![0u8; (w * h * 4) as usize];

    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let dx = (x as i32 - 15).abs().max(0);
            let dy = (y as i32 - 15).abs().max(0);
            let corner_dist = ((dx - 11).max(0)).pow(2) + ((dy - 11).max(0)).pow(2);
            if corner_dist > 20 {
                continue;
            }

            let is_border = dx == 14 || dy == 14 || corner_dist >= 12;
            let mut color = if is_border {
                [0x2C, 0x2C, 0x30, 0xFF]
            } else {
                [0x0A, 0x0A, 0x0C, 0xFF]
            };

            let in_shaft = (14..=17).contains(&x) && (6..=18).contains(&y);
            let in_head = if (16..=22).contains(&y) {
                let half = (22 - y) as i32;
                let dist_center = (x as i32 - 15).abs().min((x as i32 - 16).abs());
                (x as i32) >= 15 - half && (x as i32) <= 16 + half && dist_center <= half + 1
            } else {
                false
            };
            let in_base = (8..=23).contains(&x) && (24..=26).contains(&y);

            if in_shaft || in_head || in_base {
                color = [0xFA, 0x24, 0x3C, 0xFF];
            }

            rgba[idx..idx + 4].copy_from_slice(&color);
        }
    }

    (rgba, w, h)
}

/// Opens Windows Explorer highlighting `path` (`explorer /select,<path>`).
pub fn open_in_explorer(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if path.exists() {
            let arg = format!("/select,\"{}\"", path.display());
            let _ = Command::new("explorer").raw_arg(arg).spawn();
        } else if let Some(parent) = path.parent() {
            let _ = Command::new("explorer").arg(parent).spawn();
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
}
