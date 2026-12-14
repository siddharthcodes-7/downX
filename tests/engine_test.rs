use downx::bridge::{load_or_create_token, run_bridge_with_listener};
use downx::config::AppConfig;
use downx::db::Database;
use downx::engine::{probe_url, DownloadManager, RepaintHandle};
use downx::models::{AddDownloadRequest, AppSnapshot, DownloadStatus, UiCommand};
use parking_lot::RwLock;
use reqwest::Client;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use uuid::Uuid;

fn make_temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("downx_{}_{}", label, Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn generate_payload(size: usize, seed: u8) -> Vec<u8> {
    (0..size)
        .map(|i| ((i.wrapping_mul(31) ^ (i >> 8) ^ (seed as usize)) & 0xFF) as u8)
        .collect()
}

fn sha256_bytes(data: &[u8]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().to_vec()
}

#[derive(Clone)]
struct ServerState {
    payload: Arc<RwLock<Vec<u8>>>,
    etag: Arc<RwLock<String>>,
    supports_ranges: bool,
    allow_head: bool,
    chunk_delay: Duration,
    range_requests: Arc<AtomicUsize>,
}

async fn spawn_test_server(state: ServerState) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let st = state.clone();
            tokio::spawn(async move {
                let _ = handle_http_conn(stream, st).await;
            });
        }
    });

    addr
}

async fn handle_http_conn(mut stream: TcpStream, state: ServerState) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 1024];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos;
            break;
        }
    }

    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");

    let mut headers: HashMap<String, String> = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let payload = state.payload.read().clone();
    let etag = state.etag.read().clone();
    let total = payload.len();

    if method.eq_ignore_ascii_case("HEAD") {
        if !state.allow_head {
            let resp = "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            stream.write_all(resp.as_bytes()).await?;
            return Ok(());
        }
        let accept_ranges = if state.supports_ranges {
            "Accept-Ranges: bytes\r\n"
        } else {
            ""
        };
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{}ETag: {}\r\nContent-Disposition: attachment; filename=\"payload.bin\"\r\nConnection: close\r\n\r\n",
            total, accept_ranges, etag
        );
        stream.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    if !method.eq_ignore_ascii_case("GET") {
        let resp = "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        stream.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    let if_range_ok = headers
        .get("if-range")
        .is_none_or(|val| val.trim() == etag.trim());

    if state.supports_ranges && if_range_ok {
        if let Some(range_hdr) = headers.get("range") {
            if let Some(spec) = range_hdr.strip_prefix("bytes=") {
                if let Some((s, e)) = spec.split_once('-') {
                    let start: usize = s.trim().parse().unwrap_or(0);
                    let end: usize = e
                        .trim()
                        .parse()
                        .unwrap_or_else(|_| total.saturating_sub(1))
                        .min(total.saturating_sub(1));

                    if start <= end && start < total {
                        state.range_requests.fetch_add(1, Ordering::Relaxed);
                        let slice = &payload[start..=end];
                        let header = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nETag: {}\r\nContent-Disposition: attachment; filename=\"payload.bin\"\r\nConnection: close\r\n\r\n",
                            start,
                            end,
                            total,
                            slice.len(),
                            etag
                        );
                        stream.write_all(header.as_bytes()).await?;
                        for chunk in slice.chunks(32 * 1024) {
                            if !state.chunk_delay.is_zero() {
                                tokio::time::sleep(state.chunk_delay).await;
                            }
                            if stream.write_all(chunk).await.is_err() {
                                return Ok(());
                            }
                        }
                        return Ok(());
                    }
                }
            }
        }
    }

    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: {}\r\nContent-Disposition: attachment; filename=\"fallback.bin\"\r\nConnection: close\r\n\r\n",
        total, etag
    );
    stream.write_all(header.as_bytes()).await?;
    for chunk in payload.chunks(32 * 1024) {
        if !state.chunk_delay.is_zero() {
            tokio::time::sleep(state.chunk_delay).await;
        }
        if stream.write_all(chunk).await.is_err() {
            return Ok(());
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_4mb_8_chunks_with_pause_resume_matches_sha256() {
    let dir = make_temp_dir("4mb_8chunks");
    let db_path = dir.join("downx.db");

    let payload_size = 4 * 1024 * 1024;
    let payload = generate_payload(payload_size, 0x5A);
    let expected_hash = sha256_bytes(&payload);

    let state = ServerState {
        payload: Arc::new(RwLock::new(payload)),
        etag: Arc::new(RwLock::new("\"v1-4mb\"".to_string())),
        supports_ranges: true,
        allow_head: true,
        chunk_delay: Duration::from_millis(8),
        range_requests: Arc::new(AtomicUsize::new(0)),
    };
    let addr = spawn_test_server(state.clone()).await;
    let url = format!("http://{}/payload.bin", addr);

    let db = Database::open(&db_path).unwrap();
    let cfg = AppConfig {
        default_save_dir: dir.clone(),
        default_chunks: 8,
        max_concurrent_downloads: 3,
        global_speed_limit_kbps: 0,
        minimize_to_tray: false,
        monitor_clipboard: false,
    };

    let snapshot = Arc::new(RwLock::new(AppSnapshot::default()));
    let repaint = RepaintHandle::new();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();

    let mgr = DownloadManager::new(db.clone(), cfg, Arc::clone(&snapshot), repaint);
    let mgr_task = tokio::spawn(mgr.run(cmd_rx));

    cmd_tx
        .send(UiCommand::AddDownload(AddDownloadRequest {
            url: url.clone(),
            filename: Some("payload.bin".to_string()),
            save_dir: Some(dir.clone()),
            chunk_count: Some(8),
            referer: None,
            user_agent: None,
            cookies: None,
            start_immediately: true,
            probed: None,
        }))
        .unwrap();

    // Wait until some bytes (> 256 KB) have downloaded, then pause mid-flight.
    let deadline = Instant::now() + Duration::from_secs(15);
    let task_id = loop {
        assert!(Instant::now() < deadline, "timed out waiting for partial progress");
        let maybe = {
            let snap = snapshot.read();
            snap.tasks.first().map(|t| (t.id, t.downloaded_bytes, t.status.clone(), t.chunks.len()))
        };
        if let Some((id, dl, status, chunk_count)) = maybe {
            if matches!(status, DownloadStatus::Downloading) && dl >= 256 * 1024 && dl < payload_size as u64 {
                assert!(chunk_count >= 8, "expected at least 8 chunks, got {}", chunk_count);
                break id;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };

    let pause_start = Instant::now();
    cmd_tx.send(UiCommand::Pause(task_id)).unwrap();

    let paused_bytes = loop {
        assert!(pause_start.elapsed() < Duration::from_secs(5), "pause took too long");
        let maybe = {
            let snap = snapshot.read();
            snap.tasks.iter().find(|t| t.id == task_id).map(|t| (t.status.clone(), t.downloaded_bytes))
        };
        if let Some((DownloadStatus::Paused, dl)) = maybe {
            break dl;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    };

    assert!(paused_bytes > 0 && paused_bytes < payload_size as u64);
    // Speed up remaining chunks after verifying pause persistence.
    let persisted = db.load_all().unwrap();
    assert_eq!(persisted.len(), 1);
    assert_eq!(persisted[0].status, DownloadStatus::Paused);
    assert!(persisted[0].downloaded_bytes > 0);
    assert!(dir.join("payload.bin.downx.part").exists());

    // Resume download
    cmd_tx.send(UiCommand::Resume(task_id)).unwrap();

    let finish_deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < finish_deadline, "timed out waiting for completion");
        let status_opt = {
            let snap = snapshot.read();
            snap.tasks.iter().find(|t| t.id == task_id).map(|t| t.status.clone())
        };
        match status_opt {
            Some(DownloadStatus::Completed) => break,
            Some(DownloadStatus::Failed(err)) => panic!("download failed unexpectedly: {}", err),
            _ => tokio::time::sleep(Duration::from_millis(25)).await,
        }
    }

    let final_path = dir.join("payload.bin");
    assert!(final_path.exists(), "final file must exist");
    assert!(!dir.join("payload.bin.downx.part").exists(), ".part file must be removed");
    assert!(state.range_requests.load(Ordering::Relaxed) >= 8);

    let disk_bytes = fs::read(&final_path).unwrap();
    assert_eq!(disk_bytes.len(), payload_size);
    assert_eq!(sha256_bytes(&disk_bytes), expected_hash);

    let _ = cmd_tx.send(UiCommand::Shutdown);
    let _ = mgr_task.await;
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn head_405_fallback_and_single_stream_download() {
    let dir = make_temp_dir("head_405");
    let db_path = dir.join("downx.db");

    let payload = generate_payload(256 * 1024, 0x33);
    let expected_hash = sha256_bytes(&payload);

    let state = ServerState {
        payload: Arc::new(RwLock::new(payload)),
        etag: Arc::new(RwLock::new("\"single-v1\"".to_string())),
        supports_ranges: false,
        allow_head: false,
        chunk_delay: Duration::from_millis(0),
        range_requests: Arc::new(AtomicUsize::new(0)),
    };
    let addr = spawn_test_server(state).await;
    let url = format!("http://{}/ignored_name", addr);

    let client = Client::new();
    let probed = probe_url(&client, &url, None, None, None).await.unwrap();
    assert!(!probed.supports_ranges);
    assert_eq!(probed.total_size, Some(256 * 1024));
    assert_eq!(probed.filename, "fallback.bin");

    let db = Database::open(&db_path).unwrap();
    let cfg = AppConfig {
        default_save_dir: dir.clone(),
        ..AppConfig::default()
    };
    let snapshot = Arc::new(RwLock::new(AppSnapshot::default()));
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let mgr = DownloadManager::new(db, cfg, Arc::clone(&snapshot), RepaintHandle::new());
    let mgr_task = tokio::spawn(mgr.run(cmd_rx));

    cmd_tx
        .send(UiCommand::AddDownload(AddDownloadRequest {
            url,
            filename: None,
            save_dir: Some(dir.clone()),
            chunk_count: Some(8),
            referer: None,
            user_agent: None,
            cookies: None,
            start_immediately: true,
            probed: Some(probed),
        }))
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline);
        let status = snapshot
            .read()
            .tasks
            .first()
            .map(|t| t.status.clone());
        if matches!(status, Some(DownloadStatus::Completed)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let disk_bytes = fs::read(dir.join("fallback.bin")).unwrap();
    assert_eq!(sha256_bytes(&disk_bytes), expected_hash);

    let _ = cmd_tx.send(UiCommand::Shutdown);
    let _ = mgr_task.await;
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn if_range_mismatch_restarts_cleanly_from_zero() {
    let dir = make_temp_dir("if_range_reset");
    let db_path = dir.join("downx.db");

    let v1 = generate_payload(1024 * 1024, 0x11);
    let v2 = generate_payload(768 * 1024, 0x99);
    let expected_v2_hash = sha256_bytes(&v2);

    let state = ServerState {
        payload: Arc::new(RwLock::new(v1)),
        etag: Arc::new(RwLock::new("\"etag-v1\"".to_string())),
        supports_ranges: true,
        allow_head: true,
        chunk_delay: Duration::from_millis(6),
        range_requests: Arc::new(AtomicUsize::new(0)),
    };
    let addr = spawn_test_server(state.clone()).await;
    let url = format!("http://{}/evolving.bin", addr);

    let db = Database::open(&db_path).unwrap();
    let cfg = AppConfig {
        default_save_dir: dir.clone(),
        default_chunks: 4,
        ..AppConfig::default()
    };
    let snapshot = Arc::new(RwLock::new(AppSnapshot::default()));
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let mgr = DownloadManager::new(db, cfg, Arc::clone(&snapshot), RepaintHandle::new());
    let mgr_task = tokio::spawn(mgr.run(cmd_rx));

    cmd_tx
        .send(UiCommand::AddDownload(AddDownloadRequest {
            url,
            filename: Some("evolving.bin".to_string()),
            save_dir: Some(dir.clone()),
            chunk_count: Some(4),
            referer: None,
            user_agent: None,
            cookies: None,
            start_immediately: true,
            probed: None,
        }))
        .unwrap();

    let id = loop {
        let maybe = snapshot.read().tasks.first().and_then(|t| {
            if t.downloaded_bytes >= 64 * 1024 {
                Some(t.id)
            } else {
                None
            }
        });
        if let Some(id) = maybe {
            break id;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };

    cmd_tx.send(UiCommand::Pause(id)).unwrap();
    loop {
        if matches!(
            snapshot.read().tasks.first().map(|t| &t.status),
            Some(DownloadStatus::Paused)
        ) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // Mutate file on server before resume -> If-Range: "etag-v1" mismatches "etag-v2"
    *state.payload.write() = v2;
    *state.etag.write() = "\"etag-v2\"".to_string();

    cmd_tx.send(UiCommand::Resume(id)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        assert!(Instant::now() < deadline);
        if matches!(
            snapshot.read().tasks.first().map(|t| &t.status),
            Some(DownloadStatus::Completed)
        ) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let disk_bytes = fs::read(dir.join("evolving.bin")).unwrap();
    assert_eq!(sha256_bytes(&disk_bytes), expected_v2_hash);

    let _ = cmd_tx.send(UiCommand::Shutdown);
    let _ = mgr_task.await;
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bridge_requires_valid_token_and_enqueues_add() {
    let dir = make_temp_dir("bridge");
    let token_path = dir.join("bridge_token");
    let token = load_or_create_token(&token_path).unwrap();
    assert!(token.len() >= 16);
    assert_eq!(load_or_create_token(&token_path).unwrap(), token);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

    let server_handle = tokio::spawn(run_bridge_with_listener(listener, token.clone(), cmd_tx));

    let client = Client::new();
    let endpoint = format!("http://{}/add", addr);

    // Reject missing token
    let unauth = client
        .post(&endpoint)
        .header("Content-Type", "application/json")
        .body(serde_json::json!({"url": "https://example.com/file.zip"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status().as_u16(), 401);

    // Accept valid token
    let ok = client
        .post(&endpoint)
        .header("X-DownX-Token", &token)
        .header("Content-Type", "application/json")
        .body(
            serde_json::json!({
                "url": "https://example.com/file.zip",
                "filename": "custom.zip"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status().as_u16(), 202);

    match cmd_rx.recv().await {
        Some(UiCommand::AddDownload(req)) => {
            assert_eq!(req.url, "https://example.com/file.zip");
            assert_eq!(req.filename.as_deref(), Some("custom.zip"));
        }
        other => panic!("unexpected cmd: {:?}", other),
    }

    server_handle.abort();
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delete_active_download_cleans_part_file_on_windows() {
    let dir = make_temp_dir("delete_active");
    let db_path = dir.join("downx.db");

    let payload = generate_payload(2 * 1024 * 1024, 0x77);
    let state = ServerState {
        payload: Arc::new(RwLock::new(payload)),
        etag: Arc::new(RwLock::new("\"del-v1\"".to_string())),
        supports_ranges: true,
        allow_head: true,
        chunk_delay: Duration::from_millis(12),
        range_requests: Arc::new(AtomicUsize::new(0)),
    };
    let addr = spawn_test_server(state).await;
    let url = format!("http://{}/get?id=42", addr);

    let db = Database::open(&db_path).unwrap();
    let cfg = AppConfig {
        default_save_dir: dir.clone(),
        default_chunks: 4,
        ..AppConfig::default()
    };
    let snapshot = Arc::new(RwLock::new(AppSnapshot::default()));
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let mgr = DownloadManager::new(db.clone(), cfg, Arc::clone(&snapshot), RepaintHandle::new());
    let mgr_task = tokio::spawn(mgr.run(cmd_rx));

    cmd_tx
        .send(UiCommand::AddDownload(AddDownloadRequest {
            url,
            filename: None,
            save_dir: Some(dir.clone()),
            chunk_count: Some(4),
            referer: None,
            user_agent: None,
            cookies: None,
            start_immediately: true,
            probed: None,
        }))
        .unwrap();

    // Wait until InitialProbeReady resolves filename from Content-Disposition ("payload.bin") and begins writing
    let id = loop {
        let maybe = snapshot.read().tasks.first().and_then(|t| {
            if matches!(t.status, DownloadStatus::Downloading) && t.downloaded_bytes > 0 {
                assert_eq!(t.filename, "payload.bin");
                Some(t.id)
            } else {
                None
            }
        });
        if let Some(id) = maybe {
            break id;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };

    assert!(dir.join("payload.bin.downx.part").exists());
    cmd_tx
        .send(UiCommand::Delete {
            id,
            delete_file: true,
        })
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, ".part file was not cleaned up after delete");
        if snapshot.read().tasks.is_empty() && !dir.join("payload.bin.downx.part").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    assert!(db.load_all().unwrap().is_empty());

    let _ = cmd_tx.send(UiCommand::Shutdown);
    let _ = mgr_task.await;
    let _ = fs::remove_dir_all(dir);
}
