use crate::config::AppConfig;
use crate::engine::probe::sanitize_filename;
use crate::models::{MediaEngineStatus, YouTubeFormatOption, YouTubeProbeInfo};
use futures_util::StreamExt;
use reqwest::Client;
use serde::Deserialize;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::watch;
use url::Url;

const YTDLP_DOWNLOAD_URL: &str =
    "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
const FFMPEG_DOWNLOAD_URL: &str =
    "https://github.com/yt-dlp/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip";

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn hidden_tokio_command(program: &Path) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(program);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn ytdlp_command(program: &Path) -> tokio::process::Command {
    let mut cmd = hidden_tokio_command(program);
    cmd.env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8:replace");
    cmd
}

fn hidden_std_command(program: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

pub fn is_youtube_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };

    if host == "youtu.be" || host == "www.youtu.be" {
        return parsed.path().trim_matches('/').len() >= 4;
    }

    if host == "youtube.com"
        || host == "www.youtube.com"
        || host == "m.youtube.com"
        || host == "music.youtube.com"
    {
        let path = parsed.path();
        if path.starts_with("/watch") {
            return parsed
                .query_pairs()
                .any(|(k, v)| k == "v" && !v.trim().is_empty());
        }
        return path.starts_with("/shorts/")
            || path.starts_with("/live/")
            || path.starts_with("/embed/");
    }

    false
}

pub fn bin_dir() -> PathBuf {
    AppConfig::app_data_dir().join("bin")
}

pub fn find_media_binaries() -> MediaEngineStatus {
    let ytdlp_name = if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" };
    let ffmpeg_name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };

    MediaEngineStatus {
        ytdlp_path: locate_binary(ytdlp_name),
        ffmpeg_path: locate_binary(ffmpeg_name),
        installing: false,
        install_stage: None,
        install_progress: 0.0,
        install_error: None,
    }
}

fn locate_binary(name: &str) -> Option<PathBuf> {
    let app_bin = bin_dir().join(name);
    if app_bin.is_file() {
        return Some(app_bin);
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let beside_exe = exe_dir.join(name);
            if beside_exe.is_file() {
                return Some(beside_exe);
            }
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    None
}

pub async fn install_media_engine<F>(client: &Client, mut on_progress: F) -> Result<MediaEngineStatus, String>
where
    F: FnMut(&str, f32),
{
    let dir = bin_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Failed creating bin directory: {e}"))?;

    let status = find_media_binaries();
    let need_ytdlp = status.ytdlp_path.is_none();
    let need_ffmpeg = status.ffmpeg_path.is_none();

    if need_ytdlp {
        on_progress("Downloading yt-dlp.exe...", 0.05);
        let ytdlp_tmp = dir.join("yt-dlp.exe.tmp");
        let ytdlp_dst = dir.join("yt-dlp.exe");
        download_to_file(client, YTDLP_DOWNLOAD_URL, &ytdlp_tmp, |frac| {
            let overall = if need_ffmpeg { frac * 0.25 } else { frac };
            on_progress("Downloading yt-dlp.exe...", overall);
        })
        .await?;
        if ytdlp_dst.exists() {
            let _ = fs::remove_file(&ytdlp_dst);
        }
        fs::rename(&ytdlp_tmp, &ytdlp_dst)
            .map_err(|e| format!("Failed installing yt-dlp.exe: {e}"))?;
    }

    if need_ffmpeg {
        let base_p = if need_ytdlp { 0.25 } else { 0.0 };
        let span = 1.0 - base_p;
        on_progress("Downloading ffmpeg package...", base_p);
        let zip_tmp = dir.join("ffmpeg.zip.tmp");
        download_to_file(client, FFMPEG_DOWNLOAD_URL, &zip_tmp, |frac| {
            on_progress(
                "Downloading ffmpeg package...",
                base_p + frac * (span * 0.85),
            );
        })
        .await?;

        on_progress("Extracting ffmpeg.exe...", base_p + span * 0.90);
        let extract_dir = dir.join("ffmpeg_extract_tmp");
        if extract_dir.exists() {
            let _ = fs::remove_dir_all(&extract_dir);
        }
        fs::create_dir_all(&extract_dir)
            .map_err(|e| format!("Failed creating temp extract directory: {e}"))?;

        let zip_arg = zip_tmp.clone();
        let ext_arg = extract_dir.clone();
        let dir_clone = dir.clone();

        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let tar_path = Path::new("tar.exe");
            let out = hidden_std_command(tar_path)
                .arg("-xf")
                .arg(&zip_arg)
                .arg("-C")
                .arg(&ext_arg)
                .output()
                .map_err(|e| format!("Failed running tar.exe to extract ffmpeg: {e}"))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr);
                return Err(format!("ffmpeg extraction failed: {err}"));
            }

            let ffmpeg_src = find_file_recursive(&ext_arg, "ffmpeg.exe")
                .ok_or_else(|| "ffmpeg.exe not found inside extracted archive".to_string())?;
            let ffmpeg_dst = dir_clone.join("ffmpeg.exe");
            if ffmpeg_dst.exists() {
                let _ = fs::remove_file(&ffmpeg_dst);
            }
            fs::rename(&ffmpeg_src, &ffmpeg_dst)
                .or_else(|_| fs::copy(&ffmpeg_src, &ffmpeg_dst).map(|_| ()))
                .map_err(|e| format!("Failed moving ffmpeg.exe: {e}"))?;

            if let Some(ffprobe_src) = find_file_recursive(&ext_arg, "ffprobe.exe") {
                let ffprobe_dst = dir_clone.join("ffprobe.exe");
                if ffprobe_dst.exists() {
                    let _ = fs::remove_file(&ffprobe_dst);
                }
                let _ = fs::rename(&ffprobe_src, &ffprobe_dst)
                    .or_else(|_| fs::copy(&ffprobe_src, &ffprobe_dst).map(|_| ()));
            }

            let _ = fs::remove_file(&zip_arg);
            let _ = fs::remove_dir_all(&ext_arg);
            Ok(())
        })
        .await
        .map_err(|e| format!("Extraction task panicked: {e}"))??;
    }

    on_progress("Media Engine ready", 1.0);
    Ok(find_media_binaries())
}

fn find_file_recursive(root: &Path, target_name: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(found) = find_file_recursive(&p, target_name) {
                return Some(found);
            }
        } else if p
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(target_name))
        {
            return Some(p);
        }
    }
    None
}

async fn download_to_file<F>(
    client: &Client,
    url: &str,
    dest: &Path,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(f32),
{
    let resp = client
        .get(url)
        .header(reqwest::header::USER_AGENT, "downX/2.0")
        .send()
        .await
        .map_err(|e| format!("Download request failed ({url}): {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {} downloading {url}", resp.status()));
    }

    let total = resp.content_length();
    let mut file = fs::File::create(dest).map_err(|e| format!("Create temp file failed: {e}"))?;
    let mut stream = resp.bytes_stream();
    let mut downloaded = 0u64;

    while let Some(chunk) = stream.next().await {
        let data = chunk.map_err(|e| format!("Stream read failed: {e}"))?;
        file.write_all(&data)
            .map_err(|e| format!("Disk write failed: {e}"))?;
        downloaded += data.len() as u64;
        if let Some(t) = total.filter(|&t| t > 0) {
            on_progress((downloaded as f64 / t as f64).clamp(0.0, 1.0) as f32);
        }
    }
    file.flush().map_err(|e| format!("Flush failed: {e}"))?;
    Ok(())
}

pub async fn probe_youtube(ytdlp_path: &Path, url: &str) -> Result<YouTubeProbeInfo, String> {
    let mut cmd = ytdlp_command(ytdlp_path);
    cmd.args([
        "--encoding",
        "utf-8",
        "-J",
        "--no-warnings",
        "--no-playlist",
        url.trim(),
    ])
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let output = tokio::time::timeout(Duration::from_secs(35), cmd.output())
        .await
        .map_err(|_| "Timed out probing YouTube formats".to_string())?
        .map_err(|e| format!("Failed spawning yt-dlp: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr
            .lines()
            .rfind(|l| !l.trim().is_empty())
            .unwrap_or("yt-dlp failed to probe URL");
        return Err(msg.to_string());
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_ytdlp_probe_json(url.trim(), &stdout)
}

#[derive(Debug, Deserialize)]
struct YtDlpJson {
    title: Option<String>,
    uploader: Option<String>,
    duration_string: Option<String>,
    duration: Option<f64>,
    #[serde(default)]
    formats: Vec<YtDlpFormatJson>,
}

#[derive(Debug, Deserialize)]
struct YtDlpFormatJson {
    height: Option<u32>,
    vcodec: Option<String>,
    acodec: Option<String>,
    ext: Option<String>,
    filesize: Option<u64>,
    filesize_approx: Option<u64>,
    tbr: Option<f64>,
    abr: Option<f64>,
}

impl YtDlpFormatJson {
    fn size_bytes(&self) -> Option<u64> {
        self.filesize.or(self.filesize_approx)
    }

    fn has_video(&self) -> bool {
        self.vcodec
            .as_deref()
            .is_some_and(|v| !v.is_empty() && v != "none")
    }

    fn has_audio(&self) -> bool {
        self.acodec
            .as_deref()
            .is_some_and(|a| !a.is_empty() && a != "none")
    }
}

pub fn parse_ytdlp_probe_json(url: &str, json_str: &str) -> Result<YouTubeProbeInfo, String> {
    let parsed: YtDlpJson =
        serde_json::from_str(json_str).map_err(|e| format!("Failed parsing yt-dlp JSON: {e}"))?;

    let title = parsed
        .title
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "YouTube Video".to_string());

    let duration_string = parsed.duration_string.or_else(|| {
        parsed.duration.map(|d| {
            let secs = d.round() as u64;
            if secs >= 3600 {
                format!("{}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
            } else {
                format!("{:02}:{:02}", secs / 60, secs % 60)
            }
        })
    });

    // Best audio stream size (prefer m4a/aac when available, fall back to highest abr)
    let best_m4a_audio = parsed
        .formats
        .iter()
        .filter(|f| !f.has_video() && f.has_audio() && f.ext.as_deref() == Some("m4a"))
        .max_by(|a, b| {
            a.abr
                .unwrap_or(0.0)
                .partial_cmp(&b.abr.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        });

    let best_any_audio = parsed
        .formats
        .iter()
        .filter(|f| !f.has_video() && f.has_audio())
        .max_by(|a, b| {
            a.abr
                .unwrap_or(0.0)
                .partial_cmp(&b.abr.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        });

    let best_audio_size = best_m4a_audio
        .and_then(|f| f.size_bytes())
        .or_else(|| best_any_audio.and_then(|f| f.size_bytes()));

    let max_video_height = parsed
        .formats
        .iter()
        .filter(|f| f.has_video())
        .filter_map(|f| f.height)
        .max()
        .unwrap_or(0);

    const TIERS: &[(u32, &str, &str)] = &[
        (2160, "2160p (4K MP4)", "2160p"),
        (1440, "1440p (2K MP4)", "1440p"),
        (1080, "1080p (Full HD MP4)", "1080p"),
        (720, "720p (HD MP4)", "720p"),
        (480, "480p (SD MP4)", "480p"),
        (360, "360p (Low MP4)", "360p"),
    ];

    let mut options = Vec::new();
    for &(tier_h, label, tag) in TIERS {
        if max_video_height >= tier_h {
            // Find best matching video format at or below tier_h (preferring highest height <= tier_h, then tbr)
            let best_vid = parsed
                .formats
                .iter()
                .filter(|f| f.has_video() && f.height.is_some_and(|h| h <= tier_h))
                .max_by(|a, b| {
                    a.height
                        .unwrap_or(0)
                        .cmp(&b.height.unwrap_or(0))
                        .then_with(|| {
                            a.tbr
                                .unwrap_or(0.0)
                                .partial_cmp(&b.tbr.unwrap_or(0.0))
                                .unwrap_or(std::cmp::Ordering::Equal)
                        })
                });

            let est_size = best_vid.and_then(|v| {
                let v_sz = v.size_bytes()?;
                if v.has_audio() {
                    Some(v_sz)
                } else {
                    Some(v_sz.saturating_add(best_audio_size.unwrap_or(0)))
                }
            });

            options.push(YouTubeFormatOption {
                label: label.to_string(),
                resolution_tag: tag.to_string(),
                height: Some(tier_h),
                is_audio_only: false,
                audio_ext: None,
                estimated_size: est_size,
            });
        }
    }

    options.push(YouTubeFormatOption {
        label: "Audio Only (M4A)".to_string(),
        resolution_tag: "M4A".to_string(),
        height: None,
        is_audio_only: true,
        audio_ext: Some("m4a".to_string()),
        estimated_size: best_m4a_audio
            .and_then(|f| f.size_bytes())
            .or(best_audio_size),
    });

    options.push(YouTubeFormatOption {
        label: "Audio Only (MP3)".to_string(),
        resolution_tag: "MP3".to_string(),
        height: None,
        is_audio_only: true,
        audio_ext: Some("mp3".to_string()),
        estimated_size: best_audio_size,
    });

    Ok(YouTubeProbeInfo {
        url: url.to_string(),
        title,
        uploader: parsed.uploader.filter(|s| !s.trim().is_empty()),
        duration_string,
        formats: options,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub enum YtProgressUpdate {
    Progress {
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        speed_bps: f64,
        eta_seconds: Option<u64>,
    },
    IntermediateDestination(PathBuf),
    FinalDestination(PathBuf),
    StatusDetail(String),
}

pub fn parse_ytdlp_line(line: &str) -> Option<YtProgressUpdate> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(rest) = trimmed.strip_prefix("[Merger] Merging formats into ") {
        let path_str = rest.trim().trim_matches('"');
        if !path_str.is_empty() {
            return Some(YtProgressUpdate::FinalDestination(PathBuf::from(path_str)));
        }
        return Some(YtProgressUpdate::StatusDetail(
            "Merging audio + video...".to_string(),
        ));
    }
    if trimmed.starts_with("[Merger]") {
        return Some(YtProgressUpdate::StatusDetail(
            "Merging audio + video...".to_string(),
        ));
    }

    if let Some(rest) = trimmed.strip_prefix("[ExtractAudio] Destination: ") {
        let path_str = rest.trim();
        if !path_str.is_empty() {
            return Some(YtProgressUpdate::FinalDestination(PathBuf::from(path_str)));
        }
    }
    if trimmed.starts_with("[ExtractAudio]") {
        return Some(YtProgressUpdate::StatusDetail(
            "Extracting audio...".to_string(),
        ));
    }

    if let Some(rest) = trimmed.strip_prefix("[download] Destination: ") {
        let path_str = rest.trim();
        if !path_str.is_empty() {
            return Some(YtProgressUpdate::IntermediateDestination(PathBuf::from(path_str)));
        }
    }

    let dl_rest = if let Some(rest) = trimmed.strip_prefix("[download]") {
        rest.trim()
    } else {
        let idx = trimmed.find("[download]")?;
        trimmed[idx + "[download]".len()..].trim()
    };
    let pct_idx = dl_rest.find('%')?;
    let pct: f64 = dl_rest[..pct_idx].trim().parse().ok()?;
    let after_pct = dl_rest[pct_idx + 1..].trim();

    let after_of = after_pct.strip_prefix("of")?.trim();
    let after_tilde = after_of.strip_prefix('~').unwrap_or(after_of).trim();

    let mut tokens = after_tilde.split_whitespace();
    let size_tok = tokens.next()?;
    let total_bytes = parse_size_token(size_tok);

    let mut speed_bps = 0.0;
    let mut eta_seconds = None;

    let rem: Vec<&str> = tokens.collect();
    for i in 0..rem.len() {
        if rem[i] == "at" && i + 1 < rem.len() {
            let spd_tok = rem[i + 1];
            if let Some(base) = spd_tok.strip_suffix("/s") {
                if let Some(bytes) = parse_size_token(base) {
                    speed_bps = bytes as f64;
                }
            }
        } else if rem[i] == "ETA" && i + 1 < rem.len() {
            eta_seconds = parse_eta_token(rem[i + 1]);
        }
    }

    let downloaded_bytes = total_bytes
        .map(|t| ((t as f64) * (pct.clamp(0.0, 100.0) / 100.0)).round() as u64)
        .unwrap_or(0);

    Some(YtProgressUpdate::Progress {
        downloaded_bytes,
        total_bytes,
        speed_bps,
        eta_seconds,
    })
}

fn parse_size_token(tok: &str) -> Option<u64> {
    let t = tok.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("unknown") || t.eq_ignore_ascii_case("n/a") {
        return None;
    }

    let units: &[(&str, f64)] = &[
        ("GiB", 1024.0 * 1024.0 * 1024.0),
        ("MiB", 1024.0 * 1024.0),
        ("KiB", 1024.0),
        ("GB", 1000.0 * 1000.0 * 1000.0),
        ("MB", 1000.0 * 1000.0),
        ("KB", 1000.0),
        ("B", 1.0),
    ];

    for &(suffix, mult) in units {
        if let Some(num_str) = t.strip_suffix(suffix) {
            let val: f64 = num_str.trim().parse().ok()?;
            return Some((val * mult).max(0.0).round() as u64);
        }
    }
    None
}

fn parse_eta_token(tok: &str) -> Option<u64> {
    let t = tok.trim();
    if t.eq_ignore_ascii_case("unknown") || t == "N/A" {
        return None;
    }
    let parts: Vec<u64> = t.split(':').filter_map(|p| p.parse().ok()).collect();
    match parts.as_slice() {
        [m, s] => Some(m * 60 + s),
        [h, m, s] => Some(h * 3600 + m * 60 + s),
        _ => None,
    }
}

pub fn build_youtube_output_filename(title: &str, height: Option<u32>, is_audio_only: bool, audio_ext: Option<&str>) -> String {
    let clean = sanitize_filename(title);
    if is_audio_only {
        let ext = audio_ext.unwrap_or("m4a");
        format!("{clean}.{ext}")
    } else if let Some(h) = height {
        format!("{clean} [{h}p].mp4")
    } else {
        format!("{clean}.mp4")
    }
}

pub enum YouTubeOutcome {
    Completed {
        final_filename: String,
        downloaded_bytes: u64,
    },
    Paused,
}

#[allow(clippy::too_many_arguments)]
pub async fn run_youtube_download<F>(
    ytdlp_path: &Path,
    ffmpeg_path: Option<&Path>,
    url: &str,
    save_dir: &Path,
    expected_filename: &str,
    height: Option<u32>,
    is_audio_only: bool,
    audio_ext: Option<&str>,
    mut cancel_rx: watch::Receiver<bool>,
    mut on_update: F,
) -> Result<YouTubeOutcome, String>
where
    F: FnMut(YtProgressUpdate),
{
    fs::create_dir_all(save_dir).map_err(|e| format!("Failed creating save dir: {e}"))?;

    let stem = expected_filename
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(expected_filename);
    let out_template = save_dir.join(format!("{stem}.%(ext)s"));

    let mut args: Vec<String> = Vec::new();
    if is_audio_only {
        let fmt = audio_ext.unwrap_or("m4a");
        args.push("-x".to_string());
        args.push("--audio-format".to_string());
        args.push(fmt.to_string());
        args.push("--audio-quality".to_string());
        args.push("0".to_string());
    } else {
        let h = height.unwrap_or(1080);
        args.push("-f".to_string());
        args.push(format!("bv*[height<={h}]+ba/b[height<={h}]"));
        args.push("--merge-output-format".to_string());
        args.push("mp4".to_string());
    }

    if let Some(ffmpeg) = ffmpeg_path.and_then(|p| p.parent()) {
        args.push("--ffmpeg-location".to_string());
        args.push(ffmpeg.to_string_lossy().into_owned());
    }

    args.extend([
        "--encoding".to_string(),
        "utf-8".to_string(),
        "--newline".to_string(),
        "--progress".to_string(),
        "--continue".to_string(),
        "--no-playlist".to_string(),
        "-o".to_string(),
        out_template.to_string_lossy().into_owned(),
        url.to_string(),
    ]);

    let mut cmd = ytdlp_command(ytdlp_path);
    cmd.args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed launching yt-dlp.exe: {e}"))?;

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Failed capturing yt-dlp stdout".to_string())?;
    let mut stderr = child.stderr.take();

    let stderr_handle = tokio::spawn(async move {
        let mut raw = Vec::new();
        if let Some(ref mut err_pipe) = stderr {
            let _ = err_pipe.read_to_end(&mut raw).await;
        }
        String::from_utf8_lossy(&raw).into_owned()
    });

    let mut byte_buf: Vec<u8> = Vec::with_capacity(4096);
    let mut read_chunk = [0u8; 4096];
    let mut last_dest: Option<PathBuf> = None;

    loop {
        tokio::select! {
            biased;
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    stderr_handle.abort();
                    return Ok(YouTubeOutcome::Paused);
                }
            }
            read_res = stdout.read(&mut read_chunk) => {
                match read_res {
                    Ok(0) => {
                        for update in drain_ytdlp_lines(&mut byte_buf, true) {
                            dispatch_yt_update(&update, &mut last_dest, &mut on_update);
                        }
                        break;
                    }
                    Ok(n) => {
                        byte_buf.extend_from_slice(&read_chunk[..n]);
                        for update in drain_ytdlp_lines(&mut byte_buf, false) {
                            dispatch_yt_update(&update, &mut last_dest, &mut on_update);
                        }
                    }
                    Err(e) => {
                        let _ = child.kill().await;
                        return Err(format!("Read error from yt-dlp: {e}"));
                    }
                }
            }
        }
    }

    let exit_status = child
        .wait()
        .await
        .map_err(|e| format!("Wait on yt-dlp failed: {e}"))?;
    let stderr_text = stderr_handle.await.unwrap_or_default();

    if !exit_status.success() {
        let msg = stderr_text
            .lines()
            .rfind(|l| !l.trim().is_empty())
            .unwrap_or("yt-dlp exited with an error")
            .to_string();
        return Err(msg);
    }

    let expected_path = save_dir.join(expected_filename);
    let final_path = if expected_path.exists() {
        expected_path
    } else if let Some(ref dest) = last_dest {
        if dest.exists() {
            dest.clone()
        } else {
            expected_path
        }
    } else {
        expected_path
    };

    let final_filename = final_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(expected_filename)
        .to_string();
    let downloaded_bytes = fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0);

    Ok(YouTubeOutcome::Completed {
        final_filename,
        downloaded_bytes,
    })
}

/// Decodes complete `\r` / `\n`-delimited lines from a raw stdout byte buffer using
/// lossy UTF-8 decoding so Windows ANSI/OEM code-page bytes (e.g. `0x96`) never fail.
pub fn drain_ytdlp_lines(buf: &mut Vec<u8>, flush_eof: bool) -> Vec<YtProgressUpdate> {
    let mut updates = Vec::new();
    let mut start = 0usize;

    for (idx, &byte) in buf.iter().enumerate() {
        if byte == b'\n' || byte == b'\r' {
            if idx > start {
                let line = String::from_utf8_lossy(&buf[start..idx]);
                if let Some(upd) = parse_ytdlp_line(&line) {
                    updates.push(upd);
                }
            }
            start = idx + 1;
        }
    }

    if start > 0 {
        buf.drain(..start);
    }

    if flush_eof && !buf.is_empty() {
        let line = String::from_utf8_lossy(buf);
        if let Some(upd) = parse_ytdlp_line(&line) {
            updates.push(upd);
        }
        buf.clear();
    }

    updates
}

fn dispatch_yt_update<F: FnMut(YtProgressUpdate)>(
    update: &YtProgressUpdate,
    last_dest: &mut Option<PathBuf>,
    on_update: &mut F,
) {
    match update {
        YtProgressUpdate::IntermediateDestination(path)
        | YtProgressUpdate::FinalDestination(path) => {
            *last_dest = Some(path.clone());
        }
        _ => {}
    }
    on_update(update.clone());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_supported_youtube_urls() {
        assert!(is_youtube_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ"));
        assert!(is_youtube_url("https://youtu.be/dQw4w9WgXcQ?t=10"));
        assert!(is_youtube_url("https://youtube.com/shorts/abc12345"));
        assert!(is_youtube_url("https://music.youtube.com/watch?v=xyz98765"));

        assert!(!is_youtube_url("https://youtube.com/"));
        assert!(!is_youtube_url("https://example.com/watch?v=dQw4w9WgXcQ"));
        assert!(!is_youtube_url("ftp://youtu.be/dQw4w9WgXcQ"));
    }

    #[test]
    fn parses_ytdlp_probe_json_and_deduplicates_resolutions() {
        let sample = r#"{
            "title": "Rust Performance Deep Dive",
            "uploader": "SystemsLab",
            "duration_string": "12:34",
            "formats": [
                {"height": 360, "vcodec": "avc1", "acodec": "none", "filesize": 10000000, "tbr": 500.0},
                {"height": 720, "vcodec": "avc1", "acodec": "none", "filesize": 25000000, "tbr": 1200.0},
                {"height": 1080, "vcodec": "vp9", "acodec": "none", "filesize": 55000000, "tbr": 2500.0},
                {"height": 1080, "vcodec": "avc1", "acodec": "none", "filesize": 45000000, "tbr": 2100.0},
                {"height": null, "vcodec": "none", "acodec": "mp4a.40.2", "ext": "m4a", "filesize": 5000000, "abr": 128.0}
            ]
        }"#;

        let info = parse_ytdlp_probe_json("https://youtu.be/test", sample).unwrap();
        assert_eq!(info.title, "Rust Performance Deep Dive");
        assert_eq!(info.uploader.as_deref(), Some("SystemsLab"));
        assert_eq!(info.duration_string.as_deref(), Some("12:34"));

        // Max height is 1080, so expect 1080p, 720p, 480p, 360p + M4A + MP3
        let labels: Vec<&str> = info.formats.iter().map(|f| f.resolution_tag.as_str()).collect();
        assert_eq!(labels, vec!["1080p", "720p", "480p", "360p", "M4A", "MP3"]);

        assert_eq!(info.formats[0].estimated_size, Some(60_000_000));
        assert_eq!(info.formats[4].estimated_size, Some(5_000_000));
    }

    #[test]
    fn parses_ytdlp_progress_and_merger_lines() {
        let p = parse_ytdlp_line("[download]  42.5% of  124.50MiB at   12.30MiB/s ETA 00:05")
            .expect("should parse progress");
        match p {
            YtProgressUpdate::Progress {
                downloaded_bytes,
                total_bytes,
                speed_bps,
                eta_seconds,
            } => {
                assert!(total_bytes.is_some());
                assert!(downloaded_bytes > 50 * 1024 * 1024);
                assert!(speed_bps > 12.0 * 1024.0 * 1024.0);
                assert_eq!(eta_seconds, Some(5));
            }
            other => panic!("unexpected variant: {:?}", other),
        }

        let approx = parse_ytdlp_line("[download]  10.0% of ~ 100.00MiB at  Unknown B/s ETA Unknown")
            .expect("should parse approx");
        match approx {
            YtProgressUpdate::Progress {
                speed_bps,
                eta_seconds,
                ..
            } => {
                assert_eq!(speed_bps, 0.0);
                assert_eq!(eta_seconds, None);
            }
            _ => panic!("expected Progress"),
        }

        let inter = parse_ytdlp_line("[download] Destination: C:\\Downloads\\vid [1080p].f248.webm")
            .expect("should parse intermediate");
        assert!(matches!(inter, YtProgressUpdate::IntermediateDestination(_)));

        let merge = parse_ytdlp_line("[Merger] Merging formats into \"C:\\Downloads\\vid [1080p].mp4\"")
            .expect("should parse merger");
        assert!(matches!(merge, YtProgressUpdate::FinalDestination(_)));
    }

    #[test]
    fn handles_non_utf8_windows_1252_bytes_in_ytdlp_stream() {
        // Simulates the live crash where yt-dlp prints Windows-1252 0x96 (en-dash)
        // in console output across CR/LF chunk boundaries.
        let mut buf = Vec::new();

        buf.extend_from_slice(b"O.M \x96 Senjudare [download] 42.5% of ");
        assert!(drain_ytdlp_lines(&mut buf, false).is_empty());

        buf.extend_from_slice(
            b"124.50MiB at 12.30MiB/s ETA 00:05\r\n[download] Destination: O.M \x96 Title.f248.webm\r",
        );
        let chunk_updates = drain_ytdlp_lines(&mut buf, false);
        assert_eq!(chunk_updates.len(), 2);
        match &chunk_updates[0] {
            YtProgressUpdate::Progress {
                downloaded_bytes,
                total_bytes,
                speed_bps,
                eta_seconds,
            } => {
                assert!(total_bytes.is_some());
                assert!(*downloaded_bytes > 50 * 1024 * 1024);
                assert!(*speed_bps > 12.0 * 1024.0 * 1024.0);
                assert_eq!(*eta_seconds, Some(5));
            }
            other => panic!("expected Progress update, got {:?}", other),
        }
        assert!(matches!(
            chunk_updates[1],
            YtProgressUpdate::IntermediateDestination(_)
        ));

        buf.extend_from_slice(b"[Merger] Merging formats into \"O.M \x96 Final.mp4\"");
        let eof_updates = drain_ytdlp_lines(&mut buf, true);
        assert_eq!(eof_updates.len(), 1);
        match &eof_updates[0] {
            YtProgressUpdate::FinalDestination(path) => {
                assert!(path.to_string_lossy().contains('\u{FFFD}'));
            }
            other => panic!("expected FinalDestination update, got {:?}", other),
        }
        assert!(buf.is_empty());
    }
}
