# Code Review — downX v2.2

## Blockers
1. **Release binary overwrite blocked by running process (`target\release\downX.exe`)**:
   - `cargo +stable-x86_64-pc-windows-gnu build --release` compiled cleanly but failed removing/replacing `C:\ALL app\downX\target\release\downX.exe` with `Access is denied. (os error 5)` because an existing `downX.exe` instance (window or system tray) holds the Windows executable lock. Close/Quit the running `downX.exe` before re-running `cargo build --release`.

## Majors (Fixed in v2.2)
1. **Vertical clipping of download queue cards (`src/ui/queue.rs`)**:
   - *Cause*: Wrapping `ScrollArea::vertical()` inside an outer `Frame` and `ui.horizontal(...)` + `allocate_ui_with_layout(vec2(max_w, ui.available_height()), ...)` clamped the inner vertical viewport height.
   - *Fix*: Moved `ScrollArea::vertical().id_salt("download_queue_scroll").auto_shrink([false, false])` directly under `CentralPanel` and centered the `1180.0` max-width column using `Frame::none().inner_margin(...)` margins (`side_pad`) with natural card expansion (removed fixed `76.0` dropzone height allocation).
2. **Action button vertical misalignment (`src/ui/queue.rs`)**:
   - *Cause*: Placing a `0.0`-desired-height `top_down` middle block inside `Layout::left_to_right(Align::Center)` shifted the vertical origin while mixing `right_to_left` layout.
   - *Fix*: Replaced the card header row with `ui.horizontal_top`, explicit `42x42` tile, `vec2(center_w, 42.0)` middle column (`Line 1`: title + kind/status pills; `Line 2`: stats or truncated error + compact `Retry` pill), and a `vec2(124.0, 42.0)` vertically centered right cluster of `34x34` glass buttons, followed by full-width `meowsic_progress_bar` and optional `meowsic_well_frame` details.
3. **`Paused` tab badge counting `Failed` tasks (`src/ui/mod.rs`)**:
   - *Cause*: `compute_counts_and_stats` and `matches_filter` both matched `DownloadStatus::Paused | DownloadStatus::Failed(_)`.
   - *Fix*: Scoped `counts.paused` and `QueueFilter::Paused` strictly to `DownloadStatus::Paused`.

## Minors
- Live GUI rendering and interactive resize/DPI checks were not executed from the shell; visual layout of the fixed `ScrollArea`, top row alignment, and tab counts awaits relaunching once `downX.exe` is unlocked and rebuilt.

## Nits
- Rounded `meowsic_well_frame` corners in `src/ui/theme.rs` from `14px` to `10px` with `12px` inner padding for a sharper detail drawer.
