use crate::config::AppConfig;
use crate::models::{AddDownloadRequest, UiCommand};
use serde::Deserialize;
use std::fs;
use std::path::Path;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use url::Url;
use uuid::Uuid;

pub const BRIDGE_ADDR: &str = "127.0.0.1:47291";
const MAX_REQUEST_BYTES: usize = 64 * 1024;

#[derive(Debug, Deserialize)]
struct BridgeAddPayload {
    url: String,
    filename: Option<String>,
    referer: Option<String>,
    user_agent: Option<String>,
    cookies: Option<String>,
}

pub fn load_or_create_token(path: &Path) -> std::io::Result<String> {
    if let Ok(existing) = fs::read_to_string(path) {
        let trimmed = existing.trim();
        if trimmed.len() >= 16 {
            return Ok(trimmed.to_string());
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    fs::write(path, &token)?;
    Ok(token)
}

pub async fn run_bridge(cmd_tx: mpsc::UnboundedSender<UiCommand>) {
    let Ok(token) = load_or_create_token(&AppConfig::bridge_token_path()) else {
        return;
    };
    let Ok(listener) = TcpListener::bind(BRIDGE_ADDR).await else {
        return;
    };
    run_bridge_with_listener(listener, token, cmd_tx).await;
}

pub async fn run_bridge_with_listener(
    listener: TcpListener,
    token: String,
    cmd_tx: mpsc::UnboundedSender<UiCommand>,
) {
    loop {
        let Ok((stream, _addr)) = listener.accept().await else {
            continue;
        };
        let token = token.clone();
        let cmd_tx = cmd_tx.clone();
        tokio::spawn(async move {
            let _ = handle_connection(stream, &token, &cmd_tx).await;
        });
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    expected_token: &str,
    cmd_tx: &mpsc::UnboundedSender<UiCommand>,
) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let header_end;

    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_double_crlf(&buf) {
            header_end = pos;
            break;
        }
        if buf.len() > MAX_REQUEST_BYTES {
            return write_json_response(&mut stream, 413, "Payload Too Large", r#"{"error":"request too large"}"#).await;
        }
    }

    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    if method.eq_ignore_ascii_case("OPTIONS") {
        let resp = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Authorization, X-DownX-Token, Content-Type\r\nAccess-Control-Allow-Methods: POST, OPTIONS\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        stream.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    let mut content_length: usize = 0;
    let mut provided_token: Option<String> = None;

    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("content-length") {
                content_length = val.parse().unwrap_or(0);
            } else if key.eq_ignore_ascii_case("x-downx-token") {
                provided_token = Some(val.to_string());
            } else if key.eq_ignore_ascii_case("authorization") {
                if let Some(bearer) = val.strip_prefix("Bearer ").or_else(|| val.strip_prefix("bearer ")) {
                    provided_token = Some(bearer.trim().to_string());
                }
            }
        }
    }

    if !provided_token
        .as_deref()
        .is_some_and(|t| constant_time_eq(t.as_bytes(), expected_token.as_bytes()))
    {
        return write_json_response(&mut stream, 401, "Unauthorized", r#"{"error":"invalid token"}"#).await;
    }

    if !method.eq_ignore_ascii_case("POST") || path != "/add" {
        return write_json_response(&mut stream, 404, "Not Found", r#"{"error":"not found"}"#).await;
    }

    if content_length > MAX_REQUEST_BYTES {
        return write_json_response(&mut stream, 413, "Payload Too Large", r#"{"error":"payload too large"}"#).await;
    }

    let body_start = header_end + 4;
    while buf.len() - body_start < content_length {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.len() - body_start > MAX_REQUEST_BYTES {
            return write_json_response(&mut stream, 413, "Payload Too Large", r#"{"error":"payload too large"}"#).await;
        }
    }

    let body_end = (body_start + content_length).min(buf.len());
    let body = &buf[body_start..body_end];

    let payload: BridgeAddPayload = match serde_json::from_slice(body) {
        Ok(p) => p,
        Err(_) => {
            return write_json_response(&mut stream, 400, "Bad Request", r#"{"error":"invalid json"}"#).await;
        }
    };

    let Ok(parsed) = Url::parse(payload.url.trim()) else {
        return write_json_response(&mut stream, 400, "Bad Request", r#"{"error":"invalid url"}"#).await;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return write_json_response(&mut stream, 400, "Bad Request", r#"{"error":"unsupported scheme"}"#).await;
    }

    let _ = cmd_tx.send(UiCommand::AddDownload(AddDownloadRequest {
        url: parsed.to_string(),
        filename: payload.filename,
        save_dir: None,
        chunk_count: None,
        referer: payload.referer,
        user_agent: payload.user_agent,
        cookies: payload.cookies,
        start_immediately: true,
        probed: None,
    }));

    write_json_response(&mut stream, 202, "Accepted", r#"{"ok":true}"#).await
}

fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn write_json_response(
    stream: &mut TcpStream,
    code: u16,
    reason: &str,
    body: &str,
) -> std::io::Result<()> {
    let resp = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        code,
        reason,
        body.len(),
        body
    );
    stream.write_all(resp.as_bytes()).await
}
