### Goal
Fix the `yt-dlp` non-UTF-8 piped output crash and polish the Meowsic AMOLED Obsidian & Liquid Glass UI for **downX v2.1**.

### Assumptions
- WinLibs (`mingw64\bin`) and `cargo +stable-x86_64-pc-windows-gnu` are installed in user space.
- `C:\Windows\Fonts\` holds standard Windows fonts (`segoeui.ttf`, `arial.ttf`, `CascadiaMono.ttf`, `consola.ttf`), with graceful fallback if absent.

### Plan
1. **Step 1 — Fix `yt-dlp` UTF-8 Crash & Add Regression Test**
   - Files: `src/engine/youtube.rs`
   - Change: Pass `--encoding utf-8`, `PYTHONUTF8=1`, `PYTHONIOENCODING=utf-8:replace` on all `yt-dlp.exe` commands; replace `BufReader::lines()` / `read_to_string()` with async raw byte reading + `drain_ytdlp_lines` (`\r`/`\n` splitting + `String::from_utf8_lossy`); enhance `parse_ytdlp_line` for prefixed lines; add Windows-1252 `0x96` regression test.
   - Verify: `cmd /c "... cargo +stable-x86_64-pc-windows-gnu test engine::youtube"`

2. **Step 2 — Add `ClearCompleted` Command**
   - Files: `src/models.rs`, `src/engine/manager.rs`
   - Change: Add `UiCommand::ClearCompleted` to remove `DownloadStatus::Completed` entries from SQLite and queue cleanly without deleting files on disk.
   - Verify: `cmd /c "... cargo +stable-x86_64-pc-windows-gnu check"`

3. **Step 3 — Native Windows Fonts & Meowsic Theme Polish**
   - Files: `src/ui/theme.rs`
   - Change: Load `segoeui.ttf`/`arial.ttf` and `CascadiaMono.ttf`/`consola.ttf` into `FontDefinitions`; refine `meowsic_card_frame(hovered, selected)` (`#161618` rest, `#1E1E22` hover, `#FA243C @ 8%` + `35%` rim selected); add vector icon tile painter (`YouTube`, `Torrent`, `Http`) and neutral-until-hover `36px` circular buttons.
   - Verify: `cmd /c "... cargo +stable-x86_64-pc-windows-gnu check"`

4. **Step 4 — Toolbar, 3-Column Cards, Dropzone & Unclipped Footer**
   - Files: `src/ui/toolbar.rs`, `src/ui/queue.rs`, `src/ui/mod.rs`
   - Change: 3-zone `58px` toolbar (`downX v2`, centered `glass_tab_bar` with live counts, `210px` search pill, `+ Torrent`, `+ Add URL`, `36px` gear); `1180px` centered queue with `44px` telemetry strip (`Pause All`, `Clear Completed`), 3-column `~92px` cards with 100%-width `6px` progress bar, inline `Retry` for `Failed`, expandable details drawer (`Copy URL`, save path, 8-chunk pills, torrent/YouTube stats), dropzone card when `<= 2` items, and `38px` bottom status bar with `24px` speed-cap pill.
   - Verify: `cmd /c "... cargo +stable-x86_64-pc-windows-gnu clippy --all-targets -- -D warnings && cargo +stable-x86_64-pc-windows-gnu test"`

5. **Step 5 — Final Release Build, DLL Check & Review Artifacts**
   - Files: `artifacts/superpowers/review.md`, `artifacts/superpowers/finish.md`
   - Change: Build `--release`, confirm `target\release\downX.exe` size & zero external DLLs via `objdump -p`, update review & finish artifacts.
   - Verify: `cmd /c "... cargo +stable-x86_64-pc-windows-gnu build --release && dir target\release\downX.exe && objdump -p target\release\downX.exe | findstr /i \"DLL Name\""`

### Rollback plan
- All edits remain strictly scoped to `src/engine/youtube.rs`, `src/models.rs`, `src/engine/manager.rs`, and `src/ui/`.
