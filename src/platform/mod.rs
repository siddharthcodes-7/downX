pub mod windows;

pub use windows::{
    acquire_single_instance, build_window_icon, open_in_explorer, SingleInstanceGuard, TrayAction,
    TrayController,
};
