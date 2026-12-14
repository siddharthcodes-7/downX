use crate::models::{FileCategory, ProbeResult};
use reqwest::header::{
    HeaderMap, HeaderValue, ACCEPT_ENCODING, ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH,
    CONTENT_RANGE, COOKIE, ETAG, LAST_MODIFIED, RANGE, REFERER, USER_AGENT,
};
use reqwest::{Client, StatusCode};
use std::collections::HashSet;
use std::path::Path;
use thiserror::Error;
use url::Url;

pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Debug, Error)]
pub enum ProbeError {
    #[error("Invalid URL: {0}")]
    InvalidUrl(String),
    #[error("HTTP error {0}")]
    HttpStatus(StatusCode),
    #[error("Network request failed: {0}")]
    Request(#[from] reqwest::Error),
}

pub async fn probe_url(
    client: &Client,
    raw_url: &str,
    referer: Option<&str>,
    user_agent: Option<&str>,
    cookies: Option<&str>,
) -> Result<ProbeResult, ProbeError> {
    let parsed = Url::parse(raw_url.trim()).map_err(|e| ProbeError::InvalidUrl(e.to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(ProbeError::InvalidUrl(
            "Only http:// and https:// URLs are supported".to_string(),
        ));
    }

    let headers = build_request_headers(referer, user_agent, cookies);

    // Try HEAD first
    let head_resp = client
        .head(parsed.clone())
        .headers(headers.clone())
        .header(ACCEPT_ENCODING, "identity")
        .send()
        .await;

    if let Ok(resp) = head_resp {
        let status = resp.status();
        let has_length = parse_content_length(resp.headers()).is_some();

        if status.is_success() && has_length {
            let supports_ranges = resp
                .headers()
                .get(ACCEPT_RANGES)
                .and_then(|v| v.to_str().ok())
                .map(|v| v.to_ascii_lowercase().contains("bytes"))
                .unwrap_or(false);

            let total_size = parse_content_length(resp.headers());
            let final_url = resp.url().to_string();
            let filename = extract_filename(resp.headers(), resp.url());
            let category = FileCategory::from_filename(&filename);

            return Ok(ProbeResult {
                url: raw_url.trim().to_string(),
                final_url,
                filename,
                total_size,
                supports_ranges,
                etag: header_string(resp.headers(), ETAG),
                last_modified: header_string(resp.headers(), LAST_MODIFIED),
                category,
            });
        }

        // Fall through to GET Range: bytes=0-0 if HEAD returned 403/405/501 or lacked Content-Length
        if !status.is_success()
            && status != StatusCode::METHOD_NOT_ALLOWED
            && status != StatusCode::FORBIDDEN
            && status != StatusCode::NOT_IMPLEMENTED
            && status != StatusCode::BAD_REQUEST
        {
            return Err(ProbeError::HttpStatus(status));
        }
    }

    // Fallback: GET with Range: bytes=0-0
    let get_resp = client
        .get(parsed)
        .headers(headers)
        .header(ACCEPT_ENCODING, "identity")
        .header(RANGE, "bytes=0-0")
        .send()
        .await?;

    let status = get_resp.status();
    if !status.is_success() {
        return Err(ProbeError::HttpStatus(status));
    }

    let final_url = get_resp.url().to_string();
    let filename = extract_filename(get_resp.headers(), get_resp.url());
    let category = FileCategory::from_filename(&filename);
    let etag = header_string(get_resp.headers(), ETAG);
    let last_modified = header_string(get_resp.headers(), LAST_MODIFIED);

    let (supports_ranges, total_size) = if status == StatusCode::PARTIAL_CONTENT {
        let total = get_resp
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range_total);
        (true, total)
    } else {
        let total = parse_content_length(get_resp.headers());
        (false, total)
    };

    // Drop get_resp without reading body so single-stream fallback closes immediately.
    drop(get_resp);

    Ok(ProbeResult {
        url: raw_url.trim().to_string(),
        final_url,
        filename,
        total_size,
        supports_ranges,
        etag,
        last_modified,
        category,
    })
}

pub fn build_request_headers(
    referer: Option<&str>,
    user_agent: Option<&str>,
    cookies: Option<&str>,
) -> HeaderMap {
    let mut headers = HeaderMap::new();
    let ua = user_agent
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_USER_AGENT);
    if let Ok(val) = HeaderValue::from_str(ua) {
        headers.insert(USER_AGENT, val);
    }
    if let Some(ref_str) = referer.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(val) = HeaderValue::from_str(ref_str) {
            headers.insert(REFERER, val);
        }
    }
    if let Some(cookie_str) = cookies.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(val) = HeaderValue::from_str(cookie_str) {
            headers.insert(COOKIE, val);
        }
    }
    headers
}

pub fn parse_content_length(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

/// Parses `bytes 0-0/12345` or `bytes 0-100/*`.
pub fn parse_content_range_total(header_val: &str) -> Option<u64> {
    let (_, total_part) = header_val.trim().split_once('/')?;
    let total_part = total_part.trim();
    if total_part == "*" {
        None
    } else {
        total_part.parse::<u64>().ok()
    }
}

fn header_string(headers: &HeaderMap, key: reqwest::header::HeaderName) -> Option<String> {
    headers
        .get(key)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn extract_filename(headers: &HeaderMap, url: &Url) -> String {
    if let Some(cd) = headers
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(name) = parse_content_disposition_filename(cd) {
            let sanitized = sanitize_filename(&name);
            if !sanitized.is_empty() && sanitized != "download.bin" {
                return sanitized;
            }
        }
    }

    if let Some(segments) = url.path_segments() {
        if let Some(last) = segments.rev().find(|s| !s.trim().is_empty()) {
            let decoded = percent_decode(last);
            let sanitized = sanitize_filename(&decoded);
            if !sanitized.is_empty() {
                return sanitized;
            }
        }
    }

    "download.bin".to_string()
}

fn parse_content_disposition_filename(cd: &str) -> Option<String> {
    // Prefer RFC 5987 filename*=UTF-8''...
    for part in cd.split(';') {
        let trimmed = part.trim();
        if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "filename*=") {
            let unquoted = rest.trim_matches('"').trim();
            if let Some((_, encoded)) = unquoted.split_once("''") {
                return Some(percent_decode(encoded));
            }
            return Some(percent_decode(unquoted));
        }
    }

    for part in cd.split(';') {
        let trimmed = part.trim();
        if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "filename=") {
            let unquoted = rest.trim().trim_matches('"').trim();
            if !unquoted.is_empty() {
                return Some(percent_decode(unquoted));
            }
        }
    }
    None
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Sanitizes path traversal and Windows-forbidden filename characters (`<>:"/\|?*`).
pub fn sanitize_filename(raw: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(raw)
        .trim();

    let mut cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();

    cleaned = cleaned.trim_matches(|c: char| c == ' ' || c == '.').to_string();
    if cleaned.is_empty() {
        return "download.bin".to_string();
    }

    // Prevent Windows reserved device names (CON, PRN, AUX, NUL, COM1..9, LPT1..9)
    let stem = cleaned.split('.').next().unwrap_or(&cleaned);
    let upper = stem.to_ascii_uppercase();
    let is_reserved = matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_reserved {
        cleaned.insert(0, '_');
    }

    // Keep filename comfortably within Windows path component limits.
    if cleaned.chars().count() > 200 {
        cleaned = cleaned.chars().take(200).collect();
    }
    cleaned
}

/// Resolves filename collisions cleanly by appending ` (1)`, ` (2)`, etc. before the extension.
pub fn resolve_unique_filename(
    save_dir: &Path,
    desired_filename: &str,
    reserved_names: &HashSet<String>,
) -> String {
    let sanitized = sanitize_filename(desired_filename);
    let exists_anywhere = |name: &str| -> bool {
        if reserved_names.contains(&name.to_ascii_lowercase()) {
            return true;
        }
        let target = save_dir.join(name);
        let part = save_dir.join(format!("{}.downx.part", name));
        target.exists() || part.exists()
    };

    if !exists_anywhere(&sanitized) {
        return sanitized;
    }

    let (stem, ext) = match sanitized.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s.to_string(), Some(e.to_string())),
        _ => (sanitized.clone(), None),
    };

    for idx in 1..10_000u32 {
        let candidate = match &ext {
            Some(e) => format!("{} ({}).{}", stem, idx, e),
            None => format!("{} ({})", stem, idx),
        };
        if !exists_anywhere(&candidate) {
            return candidate;
        }
    }

    format!("{}_{}", uuid::Uuid::new_v4().simple(), sanitized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_replaces_windows_forbidden_chars_and_reserved() {
        assert_eq!(
            sanitize_filename(r#"../../evil<name>:file?.zip"#),
            "evil_name__file_.zip"
        );
        assert_eq!(sanitize_filename("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_filename("   ...  "), "download.bin");
    }

    #[test]
    fn unique_filename_appends_counter_before_extension() {
        let dir = std::env::temp_dir().join(format!("downx_probe_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("setup.exe"), b"x").unwrap();
        std::fs::write(dir.join("setup (1).exe.downx.part"), b"y").unwrap();

        let reserved = HashSet::new();
        let resolved = resolve_unique_filename(&dir, "setup.exe", &reserved);
        assert_eq!(resolved, "setup (2).exe");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_content_range_and_disposition() {
        assert_eq!(parse_content_range_total("bytes 0-0/4194304"), Some(4194304));
        assert_eq!(parse_content_range_total("bytes 0-0/*"), None);
        assert_eq!(
            parse_content_disposition_filename("attachment; filename*=UTF-8''my%20file.tar.gz"),
            Some("my file.tar.gz".to_string())
        );
        assert_eq!(
            parse_content_disposition_filename(r#"attachment; filename="installer.msi""#),
            Some("installer.msi".to_string())
        );
    }
}
