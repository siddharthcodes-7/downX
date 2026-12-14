use crate::engine::probe::{build_request_headers, resolve_unique_filename};
use crate::engine::throttle::RateLimiter;
use crate::models::{ChunkState, DownloadTask};
use futures_util::StreamExt;
use parking_lot::Mutex;
use reqwest::header::{ACCEPT_ENCODING, IF_RANGE, RANGE};
use reqwest::{Client, StatusCode};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::sync::watch;

const WORK_STEAL_MIN_REMAINING: u64 = 2 * 1024 * 1024;
const MAX_CHUNK_RETRIES: u32 = 5;

#[derive(Debug, Error)]
pub enum WorkerError {
    #[error("Download paused")]
    Cancelled,
    #[error("Server rejected range validator; restart required")]
    RestartFromZero,
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("HTTP error {0}")]
    Http(StatusCode),
    #[error("Network error: {0}")]
    Network(#[from] reqwest::Error),
}

pub enum DownloadOutcome {
    Completed {
        final_filename: String,
        downloaded_bytes: u64,
        chunks: Vec<ChunkState>,
    },
    Paused {
        downloaded_bytes: u64,
        chunks: Vec<ChunkState>,
    },
    RestartRequired,
}

#[derive(Debug)]
struct SharedCoordinator {
    chunks: Vec<ChunkState>,
    assigned: Vec<bool>,
}

impl SharedCoordinator {
    fn new(chunks: Vec<ChunkState>) -> Self {
        let n = chunks.len();
        Self {
            chunks,
            assigned: vec![false; n],
        }
    }

    /// Assigns the next incomplete chunk or steals half of the largest active chunk >= 2 MB remaining.
    fn acquire_work(&mut self) -> Option<usize> {
        if let Some((idx, _)) = self
            .chunks
            .iter()
            .enumerate()
            .find(|(i, c)| !c.completed && !self.assigned[*i])
        {
            self.assigned[idx] = true;
            return Some(idx);
        }

        // Dynamic work stealing: inspect all active chunks for >= 2 MB remaining.
        let mut best: Option<(usize, u64)> = None;
        for (idx, chunk) in self.chunks.iter().enumerate() {
            if chunk.completed {
                continue;
            }
            if let Some(rem) = chunk.remaining_bytes() {
                if rem >= WORK_STEAL_MIN_REMAINING && best.is_none_or(|(_, b)| rem > b) {
                    best = Some((idx, rem));
                }
            }
        }

        if let Some((victim_idx, remaining)) = best {
            let victim = &mut self.chunks[victim_idx];
            let current = victim.current_offset();
            let old_end = victim.end_byte?;
            let mid = current + (remaining / 2) - 1;
            if mid >= current && mid < old_end {
                victim.end_byte = Some(mid);
                let new_index = self.chunks.len() as u32;
                self.chunks.push(ChunkState {
                    index: new_index,
                    start_byte: mid + 1,
                    end_byte: Some(old_end),
                    downloaded_bytes: 0,
                    completed: false,
                });
                self.assigned.push(true);
                return Some(self.chunks.len() - 1);
            }
        }

        None
    }

    fn release_worker(&mut self, idx: usize) {
        if let Some(flag) = self.assigned.get_mut(idx) {
            *flag = false;
        }
    }

    fn total_downloaded(&self) -> u64 {
        self.chunks.iter().map(|c| c.downloaded_bytes).sum()
    }

    fn all_completed(&self) -> bool {
        !self.chunks.is_empty() && self.chunks.iter().all(|c| c.completed)
    }
}

pub struct LiveProgressHandle {
    coordinator: Arc<Mutex<SharedCoordinator>>,
    bytes_counter: Arc<AtomicU64>,
}

impl LiveProgressHandle {
    pub fn snapshot(&self) -> (u64, Vec<ChunkState>) {
        let guard = self.coordinator.lock();
        (guard.total_downloaded(), guard.chunks.clone())
    }

    pub fn bytes_total(&self) -> u64 {
        self.bytes_counter.load(Ordering::Relaxed)
    }
}

pub fn build_initial_chunks(
    total_size: Option<u64>,
    supports_ranges: bool,
    requested_chunks: u8,
) -> Vec<ChunkState> {
    match (total_size, supports_ranges) {
        (Some(0), _) => Vec::new(),
        (Some(total), true) => {
            let n = (requested_chunks.clamp(1, 16) as u64).min(total).max(1);
            let base = total / n;
            let rem = total % n;
            let mut cursor = 0u64;
            let mut chunks = Vec::with_capacity(n as usize);
            for i in 0..n {
                let len = base + if i < rem { 1 } else { 0 };
                let end = cursor + len - 1;
                chunks.push(ChunkState {
                    index: i as u32,
                    start_byte: cursor,
                    end_byte: Some(end),
                    downloaded_bytes: 0,
                    completed: false,
                });
                cursor += len;
            }
            chunks
        }
        (Some(total), false) => vec![ChunkState {
            index: 0,
            start_byte: 0,
            end_byte: Some(total - 1),
            downloaded_bytes: 0,
            completed: false,
        }],
        (None, _) => vec![ChunkState {
            index: 0,
            start_byte: 0,
            end_byte: None,
            downloaded_bytes: 0,
            completed: false,
        }],
    }
}

pub async fn run_download(
    client: Client,
    task: DownloadTask,
    global_limiter: Arc<RateLimiter>,
    task_limiter: Arc<RateLimiter>,
    cancel_rx: watch::Receiver<bool>,
    on_ready: impl FnOnce(LiveProgressHandle),
) -> Result<DownloadOutcome, WorkerError> {
    fs::create_dir_all(&task.save_dir)?;
    let part_path = task.part_path();

    // Special-case 0-byte empty file
    if task.total_size == Some(0) {
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&part_path)?;
        file.sync_all()?;
        drop(file);
        let final_name = finalize_part_file(&task.save_dir, &part_path, &task.filename)?;
        return Ok(DownloadOutcome::Completed {
            final_filename: final_name,
            downloaded_bytes: 0,
            chunks: Vec::new(),
        });
    }

    let chunks = if !task.supports_ranges || task.chunks.is_empty() {
        build_initial_chunks(task.total_size, task.supports_ranges, task.chunk_count)
    } else {
        task.chunks.clone()
    };

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(!task.supports_ranges)
        .open(&part_path)?;

    if let Some(total) = task.total_size {
        if file.metadata()?.len() != total {
            file.set_len(total)?;
        }
    }

    let file = Arc::new(file);
    let coordinator = Arc::new(Mutex::new(SharedCoordinator::new(chunks)));
    let initial_bytes = coordinator.lock().total_downloaded();
    let bytes_counter = Arc::new(AtomicU64::new(initial_bytes));

    on_ready(LiveProgressHandle {
        coordinator: Arc::clone(&coordinator),
        bytes_counter: Arc::clone(&bytes_counter),
    });

    let worker_count = if task.supports_ranges && task.total_size.is_some() {
        (task.chunk_count.clamp(1, 16) as usize).min(coordinator.lock().chunks.len().max(1))
    } else {
        1
    };

    // Internal cancel signal so if one worker hits RestartFromZero or fatal error, sibling workers stop cleanly.
    let (internal_cancel_tx, internal_cancel_rx) = watch::channel(false);
    let external_cancelled = Arc::new(AtomicBool::new(false));
    let mut forward_rx = cancel_rx.clone();
    let forward_tx = internal_cancel_tx.clone();
    let ext_flag = Arc::clone(&external_cancelled);
    let forward_task = tokio::spawn(async move {
        if *forward_rx.borrow() {
            ext_flag.store(true, Ordering::SeqCst);
            let _ = forward_tx.send(true);
            return;
        }
        while forward_rx.changed().await.is_ok() {
            if *forward_rx.borrow() {
                ext_flag.store(true, Ordering::SeqCst);
                let _ = forward_tx.send(true);
                break;
            }
        }
    });

    let if_range_validator = task
        .etag
        .as_deref()
        .filter(|e| !e.starts_with("W/"))
        .or(task.last_modified.as_deref())
        .map(str::to_string);

    struct AbortOnDrop(Vec<tokio::task::AbortHandle>);
    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            for h in &self.0 {
                h.abort();
            }
        }
    }

    let mut handles = Vec::with_capacity(worker_count);
    let mut abort_guard = AbortOnDrop(vec![forward_task.abort_handle()]);
    for _ in 0..worker_count {
        let client = client.clone();
        let url = task.url.clone();
        let referer = task.referer.clone();
        let user_agent = task.user_agent.clone();
        let cookies = task.cookies.clone();
        let if_range = if_range_validator.clone();
        let supports_ranges = task.supports_ranges && task.total_size.is_some();
        let file = Arc::clone(&file);
        let coordinator = Arc::clone(&coordinator);
        let bytes_counter = Arc::clone(&bytes_counter);
        let global_limiter = Arc::clone(&global_limiter);
        let task_limiter = Arc::clone(&task_limiter);
        let mut rx = internal_cancel_rx.clone();

        let h = tokio::spawn(async move {
            worker_loop(
                &client,
                &url,
                referer.as_deref(),
                user_agent.as_deref(),
                cookies.as_deref(),
                if_range.as_deref(),
                supports_ranges,
                file,
                coordinator,
                bytes_counter,
                global_limiter,
                task_limiter,
                &mut rx,
            )
            .await
        });
        abort_guard.0.push(h.abort_handle());
        handles.push(h);
    }

    let mut first_error: Option<WorkerError> = None;
    let mut restart_needed = false;

    for handle in handles {
        match handle.await {
            Ok(Ok(())) => {}
            Ok(Err(WorkerError::RestartFromZero)) => {
                restart_needed = true;
                let _ = internal_cancel_tx.send(true);
            }
            Ok(Err(WorkerError::Cancelled)) => {}
            Ok(Err(err)) => {
                if first_error.is_none() {
                    first_error = Some(err);
                }
                let _ = internal_cancel_tx.send(true);
            }
            Err(join_err) => {
                if first_error.is_none() {
                    first_error = Some(WorkerError::Io(io::Error::other(join_err.to_string())));
                }
                let _ = internal_cancel_tx.send(true);
            }
        }
    }
    abort_guard.0.clear();

    forward_task.abort();
    let _ = file.sync_data();
    drop(file);

    if restart_needed {
        let _ = fs::remove_file(&part_path);
        return Ok(DownloadOutcome::RestartRequired);
    }

    if external_cancelled.load(Ordering::SeqCst) || *cancel_rx.borrow() {
        let guard = coordinator.lock();
        return Ok(DownloadOutcome::Paused {
            downloaded_bytes: guard.total_downloaded(),
            chunks: guard.chunks.clone(),
        });
    }

    if let Some(err) = first_error {
        return Err(err);
    }

    let (all_done, total_dl, final_chunks) = {
        let guard = coordinator.lock();
        (
            guard.all_completed(),
            guard.total_downloaded(),
            guard.chunks.clone(),
        )
    };

    if !all_done {
        return Ok(DownloadOutcome::Paused {
            downloaded_bytes: total_dl,
            chunks: final_chunks,
        });
    }

    let final_filename = finalize_part_file(&task.save_dir, &part_path, &task.filename)?;
    Ok(DownloadOutcome::Completed {
        final_filename,
        downloaded_bytes: total_dl,
        chunks: final_chunks,
    })
}

#[allow(clippy::too_many_arguments)]
async fn worker_loop(
    client: &Client,
    url: &str,
    referer: Option<&str>,
    user_agent: Option<&str>,
    cookies: Option<&str>,
    if_range: Option<&str>,
    supports_ranges: bool,
    file: Arc<File>,
    coordinator: Arc<Mutex<SharedCoordinator>>,
    bytes_counter: Arc<AtomicU64>,
    global_limiter: Arc<RateLimiter>,
    task_limiter: Arc<RateLimiter>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<(), WorkerError> {
    loop {
        if *cancel_rx.borrow() {
            return Err(WorkerError::Cancelled);
        }

        let chunk_idx = {
            let mut guard = coordinator.lock();
            guard.acquire_work()
        };

        let Some(chunk_idx) = chunk_idx else {
            return Ok(());
        };

        let result = download_chunk_with_retries(
            client,
            url,
            referer,
            user_agent,
            cookies,
            if_range,
            supports_ranges,
            &file,
            &coordinator,
            &bytes_counter,
            &global_limiter,
            &task_limiter,
            cancel_rx,
            chunk_idx,
        )
        .await;

        coordinator.lock().release_worker(chunk_idx);
        result?;
    }
}

#[allow(clippy::too_many_arguments)]
async fn download_chunk_with_retries(
    client: &Client,
    url: &str,
    referer: Option<&str>,
    user_agent: Option<&str>,
    cookies: Option<&str>,
    if_range: Option<&str>,
    supports_ranges: bool,
    file: &Arc<File>,
    coordinator: &Arc<Mutex<SharedCoordinator>>,
    bytes_counter: &Arc<AtomicU64>,
    global_limiter: &Arc<RateLimiter>,
    task_limiter: &Arc<RateLimiter>,
    cancel_rx: &mut watch::Receiver<bool>,
    chunk_idx: usize,
) -> Result<(), WorkerError> {
    let mut attempt = 0u32;
    loop {
        if *cancel_rx.borrow() {
            return Err(WorkerError::Cancelled);
        }

        match download_chunk_once(
            client,
            url,
            referer,
            user_agent,
            cookies,
            if_range,
            supports_ranges,
            file,
            coordinator,
            bytes_counter,
            global_limiter,
            task_limiter,
            cancel_rx,
            chunk_idx,
        )
        .await
        {
            Ok(()) => return Ok(()),
            Err(err @ (WorkerError::Cancelled | WorkerError::RestartFromZero)) => return Err(err),
            Err(WorkerError::Http(status))
                if !status.is_server_error()
                    && status != StatusCode::TOO_MANY_REQUESTS
                    && status != StatusCode::REQUEST_TIMEOUT =>
            {
                return Err(WorkerError::Http(status));
            }
            Err(err) => {
                attempt += 1;
                if attempt >= MAX_CHUNK_RETRIES {
                    return Err(err);
                }
                let backoff = Duration::from_millis(250 * (1u64 << (attempt - 1)));
                tokio::select! {
                    _ = tokio::time::sleep(backoff) => {}
                    _ = cancel_rx.changed() => {
                        if *cancel_rx.borrow() {
                            return Err(WorkerError::Cancelled);
                        }
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn download_chunk_once(
    client: &Client,
    url: &str,
    referer: Option<&str>,
    user_agent: Option<&str>,
    cookies: Option<&str>,
    if_range: Option<&str>,
    supports_ranges: bool,
    file: &Arc<File>,
    coordinator: &Arc<Mutex<SharedCoordinator>>,
    bytes_counter: &Arc<AtomicU64>,
    global_limiter: &Arc<RateLimiter>,
    task_limiter: &Arc<RateLimiter>,
    cancel_rx: &mut watch::Receiver<bool>,
    chunk_idx: usize,
) -> Result<(), WorkerError> {
    let (current_offset, end_byte) = {
        let mut guard = coordinator.lock();
        let chunk = &mut guard.chunks[chunk_idx];
        if chunk.completed {
            return Ok(());
        }
        if let Some(end) = chunk.end_byte {
            if chunk.current_offset() > end {
                chunk.completed = true;
                return Ok(());
            }
        }
        (chunk.current_offset(), chunk.end_byte)
    };

    let headers = build_request_headers(referer, user_agent, cookies);
    let mut req = client
        .get(url)
        .headers(headers)
        .header(ACCEPT_ENCODING, "identity");

    if supports_ranges {
        let end = end_byte.expect("ranged chunks always have an inclusive end_byte");
        req = req.header(RANGE, format!("bytes={}-{}", current_offset, end));
        if let Some(validator) = if_range {
            req = req.header(IF_RANGE, validator);
        }
    }

    let resp = tokio::select! {
        res = req.send() => res?,
        _ = cancel_rx.changed() => {
            if *cancel_rx.borrow() {
                return Err(WorkerError::Cancelled);
            }
            return Err(WorkerError::Cancelled);
        }
    };

    let status = resp.status();
    if supports_ranges {
        if status == StatusCode::OK {
            // Server ignored Range or failed If-Range validation; cleanly restart from byte 0.
            return Err(WorkerError::RestartFromZero);
        }
        if status != StatusCode::PARTIAL_CONTENT {
            return Err(WorkerError::Http(status));
        }
    } else if !status.is_success() {
        return Err(WorkerError::Http(status));
    }

    let mut stream = resp.bytes_stream();

    loop {
        let next_item = tokio::select! {
            biased;
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    return Err(WorkerError::Cancelled);
                }
                continue;
            }
            item = stream.next() => item,
        };

        let Some(packet_res) = next_item else {
            break;
        };

        let packet = packet_res?;
        if packet.is_empty() {
            continue;
        }

        // Determine exact slice still belonging to this chunk (guards against work-stealing shrink!).
        let (write_offset, write_len, reached_end) = {
            let guard = coordinator.lock();
            let chunk = &guard.chunks[chunk_idx];
            if chunk.completed {
                return Ok(());
            }
            let offset = chunk.current_offset();
            match chunk.end_byte {
                Some(end) => {
                    if offset > end {
                        (offset, 0usize, true)
                    } else {
                        let avail = (end - offset + 1) as usize;
                        let len = packet.len().min(avail);
                        (offset, len, len == avail)
                    }
                }
                None => (offset, packet.len(), false),
            }
        };

        if write_len == 0 {
            let mut guard = coordinator.lock();
            guard.chunks[chunk_idx].completed = true;
            return Ok(());
        }

        if !global_limiter.acquire_or_cancel(write_len, cancel_rx).await {
            return Err(WorkerError::Cancelled);
        }
        if !task_limiter.acquire_or_cancel(write_len, cancel_rx).await {
            return Err(WorkerError::Cancelled);
        }

        write_all_at(file, write_offset, &packet[..write_len])?;

        {
            let mut guard = coordinator.lock();
            let chunk = &mut guard.chunks[chunk_idx];
            chunk.downloaded_bytes += write_len as u64;
            bytes_counter.fetch_add(write_len as u64, Ordering::Relaxed);
            if let Some(end) = chunk.end_byte {
                if chunk.current_offset() > end {
                    chunk.completed = true;
                }
            }
        }

        if reached_end {
            return Ok(());
        }
    }

    // Stream reached EOF: verify completion for bounded chunks or mark done for unbounded stream.
    let mut guard = coordinator.lock();
    let chunk = &mut guard.chunks[chunk_idx];
    match chunk.end_byte {
        None => {
            chunk.completed = true;
            Ok(())
        }
        Some(end) => {
            if chunk.current_offset() > end {
                chunk.completed = true;
                Ok(())
            } else {
                Err(WorkerError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!(
                        "Chunk {} ended early at {} of {}",
                        chunk_idx,
                        chunk.current_offset(),
                        end
                    ),
                )))
            }
        }
    }
}

#[cfg(windows)]
fn write_all_at(file: &File, mut offset: u64, mut buf: &[u8]) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let written = file.seek_write(buf, offset)?;
        if written == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "seek_write returned 0 bytes",
            ));
        }
        offset += written as u64;
        buf = &buf[written..];
    }
    Ok(())
}

#[cfg(not(windows))]
fn write_all_at(file: &File, offset: u64, buf: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.write_all_at(buf, offset)
}

fn finalize_part_file(
    save_dir: &Path,
    part_path: &Path,
    preferred_filename: &str,
) -> io::Result<String> {
    let mut reserved = HashSet::new();
    // Do not treat our own `.part` file as a collision during finalization.
    let target = save_dir.join(preferred_filename);
    let final_filename = if target.exists() {
        let candidate = resolve_unique_filename(save_dir, preferred_filename, &reserved);
        reserved.insert(candidate.to_ascii_lowercase());
        candidate
    } else {
        preferred_filename.to_string()
    };

    let final_path = save_dir.join(&final_filename);
    fs::rename(part_path, final_path)?;
    Ok(final_filename)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_stealing_splits_remaining_range_without_overlap() {
        let chunks = build_initial_chunks(Some(8 * 1024 * 1024), true, 2);
        assert_eq!(chunks.len(), 2);
        let mut coord = SharedCoordinator::new(chunks);

        let w0 = coord.acquire_work().unwrap();
        assert_eq!(w0, 0);
        // Simulate worker 0 downloaded 512 KB out of 4 MB
        coord.chunks[0].downloaded_bytes = 512 * 1024;

        let w1 = coord.acquire_work().unwrap();
        assert_eq!(w1, 1);

        // Now worker 1 finishes immediately while worker 0 still has > 2 MB remaining
        coord.chunks[1].downloaded_bytes = coord.chunks[1].total_len().unwrap();
        coord.chunks[1].completed = true;
        coord.release_worker(1);

        let stolen = coord.acquire_work().expect("should steal half of chunk 0");
        assert_eq!(stolen, 2);

        let c0 = &coord.chunks[0];
        let c2 = &coord.chunks[2];
        assert_eq!(c0.end_byte.unwrap() + 1, c2.start_byte);
        assert_eq!(c2.end_byte, Some(4 * 1024 * 1024 - 1));
    }
}
