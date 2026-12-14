### Goal
- Fix the live `yt-dlp` UTF-8 crash caused by non-UTF-8 Windows ANSI bytes in `stdout`/`stderr` and upgrade **downX**'s `egui` interface to a polished, flagship Meowsic AMOLED & Liquid Glass desktop layout.

### Constraints
- All Cargo commands must use `+stable-x86_64-pc-windows-gnu` wrapped in `cmd /c`.
- Never launch the GUI executable (`downX.exe` or `cargo run`) from the agent shell.
- Maintain zero external DLL dependencies (`rustls-tls`, `rusqlite` `bundled`, no OpenSSL).
- Keep `egui 0.29` compatibility (`Rounding`, `Frame::none()`, `const fn rgba`).

### Known context
- In live testing, `yt-dlp.exe` emitted byte `0x96` (Windows-1252 en-dash `–`) in a video title/output line, causing `BufReader::lines()` to fail with `invalid utf-8 sequence of 1 bytes from index 53`.
- Live screenshot analysis identified: thin default `egui` fonts, toolbar crowding, full-width stretched cards with harsh red outer borders and short progress bars, and bottom-bar `ComboBox` clipping at `28px` height.

### Risks
- Windows `yt-dlp.exe` buffering with `\r` progress carriage returns vs `\n` lines: splitting raw byte stream on both `\r` and `\n` guarantees smooth live progress without waiting for `\n` or panicking on split multibyte UTF-8 boundaries.
- Loading system fonts from `C:\Windows\Fonts\`: file paths (`segoeui.ttf`, `CascadiaMono.ttf`, `consola.ttf`, `arial.ttf`) may vary on stripped Windows installs; missing files must fail soft to built-in `egui` fonts.
- `egui` `ComboBox` height inside `38px` footer: explicitly adjust spacing/padding or render a compact `24px`-tall glass pill menu so the widget is never clipped.

### Options (2-4)
1. **Byte-buffered `\r`/`\n` line splitter with `String::from_utf8_lossy` + `--encoding utf-8` + `PYTHONUTF8=1` + 3-column Meowsic card architecture**
   - Summary: Force UTF-8 in Python/`yt-dlp` while also decoding `stdout` and `stderr` strictly via lossy raw byte buffers (`drain_ytdlp_lines`), add `UiCommand::ClearCompleted`, load Windows Segoe UI + Cascadia Mono fonts, and refactor `toolbar.rs`, `queue.rs`, and `mod.rs` to the centered `1180px` 3-column card layout and `38px` footer.
   - Pros: Defense-in-depth against both `yt-dlp` encoding quirks and arbitrary subprocess bytes; crisp, balanced desktop typography and geometry.
   - Cons: Slight refactor across `youtube.rs` and `ui/`.
   - Complexity / risk: Low-Medium / Low.

2. **Rely solely on `--encoding utf-8` + `PYTHONUTF8=1` while keeping `BufReader::lines()`**
   - Summary: Keep strict UTF-8 line reader and trust environment flags.
   - Pros: Fewer lines changed.
   - Cons: Still crashes if `yt-dlp`, `ffmpeg`, or Windows console wrapper outputs any non-UTF-8 byte.
   - Complexity / risk: Low / High regression risk.

### Recommendation
- Choose **Option 1**: force UTF-8 flags + lossy byte-stream parsing (`drain_ytdlp_lines`) + full flagship Meowsic UI polish.

### Acceptance criteria
- `cmd /c cargo +stable-x86_64-pc-windows-gnu clippy --all-targets -- -D warnings` exits 0 with zero warnings.
- `cmd /c cargo +stable-x86_64-pc-windows-gnu test` passes all existing tests plus the Windows-1252 `0x96` non-UTF-8 `yt-dlp` byte-stream regression test.
- `cmd /c cargo +stable-x86_64-pc-windows-gnu build --release` produces `target\release\downX.exe` with only built-in Windows OS DLL imports verified via `objdump -p`.
