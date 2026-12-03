//! Generic resumable HTTP downloader: `<dest>.partial` + `Range: bytes=N-` resume, retries with
//! backoff, optional SHA-256 verification, atomic rename on success, throttled progress.

use futures_util::StreamExt;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DlState {
    Running,
    Verifying,
    Done,
    Error,
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgress {
    pub id: String,
    pub label: String,
    pub received: u64,
    pub total: u64,
    pub state: DlState,
    pub error: Option<String>,
}

pub struct DownloadSpec {
    pub id: String,
    pub label: String,
    pub url: String,
    pub dest: PathBuf,
    /// Expected size if known (approximate unless `exact_size`).
    pub size: Option<u64>,
    pub exact_size: bool,
    pub sha256: Option<String>,
}

pub const MAX_RETRIES: u32 = 5;
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

#[derive(Debug)]
pub enum DlError {
    Cancelled,
    Failed(String),
}

impl std::fmt::Display for DlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DlError::Cancelled => write!(f, "Download cancelled"),
            DlError::Failed(m) => write!(f, "{m}"),
        }
    }
}
impl std::error::Error for DlError {}

pub fn partial_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_owned();
    s.push(".partial");
    PathBuf::from(s)
}

/// `Range` header to send when `offset` bytes are already on disk.
pub fn range_header(offset: u64) -> Option<String> {
    (offset > 0).then(|| format!("bytes={offset}-"))
}

/// Start offset of a `Content-Range: bytes START-END/TOTAL` header.
pub fn content_range_start(v: &str) -> Option<u64> {
    let rest = v.trim().strip_prefix("bytes")?.trim_start();
    let start = rest.split('-').next()?.trim();
    start.parse().ok()
}

/// Total of `Content-Range: bytes START-END/TOTAL` (None for `*`).
pub fn content_range_total(v: &str) -> Option<u64> {
    v.rsplit('/').next()?.trim().parse().ok()
}

/// What to do with a response, given the bytes we already have.
#[derive(Debug, PartialEq, Eq)]
pub enum ResumeAction {
    /// Append from `offset`.
    Append,
    /// Server ignored the range: truncate and write from 0.
    Restart,
    /// 416 and the file already has the full size.
    AlreadyComplete,
    /// 416 otherwise: delete partial and retry from scratch.
    DiscardPartial,
    Retry,
    Fatal,
}

pub fn resume_action(status: u16, offset: u64, content_range: Option<&str>, expected: Option<u64>) -> ResumeAction {
    match status {
        206 => match content_range.and_then(content_range_start) {
            Some(s) if s == offset => ResumeAction::Append,
            _ => ResumeAction::Restart,
        },
        200 => ResumeAction::Restart,
        416 => {
            let total = content_range.and_then(content_range_total).or(expected);
            if offset > 0 && total == Some(offset) {
                ResumeAction::AlreadyComplete
            } else {
                ResumeAction::DiscardPartial
            }
        }
        408 | 425 | 429 | 500..=599 => ResumeAction::Retry,
        _ => ResumeAction::Fatal,
    }
}

pub fn backoff_secs(failures: u32) -> u64 {
    std::cmp::min(60, 1u64 << failures.min(6))
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60))
        .user_agent("OfficeBuddy/0.1")
        .build()
        .unwrap_or_default()
}

/// Hash a file in 8 MB chunks (blocking thread).
pub async fn sha256_file(path: &Path) -> std::io::Result<String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut f = std::fs::File::open(&path)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 8 * 1024 * 1024];
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        Ok(hex::encode(h.finalize()))
    })
    .await
    .map_err(std::io::Error::other)?
}

enum Attempt {
    Complete,
    Retry(String, bool), // message, made progress
}

/// Download `spec` to `spec.dest`. `report` receives throttled progress (and every state change).
pub async fn download(
    http: &reqwest::Client,
    spec: &DownloadSpec,
    cancel: &CancellationToken,
    report: &(dyn Fn(DownloadProgress) + Send + Sync),
) -> Result<PathBuf, DlError> {
    let partial = partial_path(&spec.dest);
    if let Some(dir) = spec.dest.parent() {
        tokio::fs::create_dir_all(dir).await.map_err(|e| DlError::Failed(e.to_string()))?;
    }
    let mut total = spec.size.unwrap_or(0);
    let send = |received: u64, total: u64, state: DlState, error: Option<String>| {
        report(DownloadProgress { id: spec.id.clone(), label: spec.label.clone(), received, total, state, error })
    };

    let mut failures = 0u32;
    let mut bad_checksums = 0u32;
    loop {
        let res = attempt(http, spec, &partial, &mut total, cancel, &send).await?;
        match res {
            Attempt::Complete => {
                let have = tokio::fs::metadata(&partial).await.map(|m| m.len()).unwrap_or(0);
                send(have, total.max(have), DlState::Verifying, None);
                if spec.exact_size {
                    if let Some(sz) = spec.size {
                        if have != sz {
                            let _ = tokio::fs::remove_file(&partial).await;
                            return Err(DlError::Failed(format!(
                                "The downloaded file has the wrong size ({have} instead of {sz} bytes). Please try again."
                            )));
                        }
                    }
                }
                if let Some(want) = &spec.sha256 {
                    let got = sha256_file(&partial).await.map_err(|e| DlError::Failed(e.to_string()))?;
                    if !got.eq_ignore_ascii_case(want) {
                        let _ = tokio::fs::remove_file(&partial).await;
                        bad_checksums += 1;
                        if bad_checksums < 3 {
                            continue;
                        }
                        return Err(DlError::Failed(
                            "The downloaded file is damaged (checksum mismatch). Please try again.".into(),
                        ));
                    }
                }
                tokio::fs::rename(&partial, &spec.dest).await.map_err(|e| DlError::Failed(e.to_string()))?;
                send(have, total.max(have), DlState::Done, None);
                return Ok(spec.dest.clone());
            }
            Attempt::Retry(msg, progressed) => {
                if progressed {
                    failures = 0;
                }
                failures += 1;
                if failures > MAX_RETRIES {
                    return Err(DlError::Failed(format!("Download failed: {msg}")));
                }
                let wait = backoff_secs(failures);
                log::warn!("download {} retry {failures} in {wait}s: {msg}", spec.id);
                tokio::select! {
                    _ = cancel.cancelled() => return Err(DlError::Cancelled),
                    _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
                }
            }
        }
    }
}

async fn attempt(
    http: &reqwest::Client,
    spec: &DownloadSpec,
    partial: &Path,
    total: &mut u64,
    cancel: &CancellationToken,
    send: &(dyn Fn(u64, u64, DlState, Option<String>) + Send + Sync),
) -> Result<Attempt, DlError> {
    let fail = |e: std::io::Error| DlError::Failed(e.to_string());
    let mut offset = tokio::fs::metadata(partial).await.map(|m| m.len()).unwrap_or(0);
    if spec.exact_size {
        if let Some(sz) = spec.size {
            if offset > sz {
                tokio::fs::remove_file(partial).await.map_err(fail)?;
                offset = 0;
            }
        }
    }
    let mut req = http.get(&spec.url);
    if let Some(r) = range_header(offset) {
        req = req.header(reqwest::header::RANGE, r);
    }
    let resp = tokio::select! {
        _ = cancel.cancelled() => return Err(DlError::Cancelled),
        r = req.send() => r,
    };
    let resp = match resp {
        Ok(r) => r,
        Err(e) => return Ok(Attempt::Retry(e.to_string(), false)),
    };
    let status = resp.status().as_u16();
    let cr = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let append = match resume_action(status, offset, cr.as_deref(), spec.size.filter(|_| spec.exact_size)) {
        ResumeAction::Append => true,
        ResumeAction::Restart => false,
        ResumeAction::AlreadyComplete => return Ok(Attempt::Complete),
        ResumeAction::DiscardPartial => {
            let _ = tokio::fs::remove_file(partial).await;
            return Ok(Attempt::Retry(format!("server refused resume (HTTP {status})"), true));
        }
        ResumeAction::Retry => return Ok(Attempt::Retry(format!("server busy (HTTP {status})"), false)),
        ResumeAction::Fatal => {
            return Err(DlError::Failed(if status == 404 {
                "The file was not found on the download server (HTTP 404).".into()
            } else {
                format!("The download server refused the request (HTTP {status}).")
            }))
        }
    };
    if !append {
        offset = 0;
    }
    // Total size: Content-Range total, else offset + Content-Length.
    if let Some(t) = cr.as_deref().and_then(content_range_total) {
        *total = t;
    } else if let Some(len) = resp.content_length() {
        *total = offset + len;
    }
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(append)
        .truncate(!append)
        .open(partial)
        .await
        .map_err(fail)?;

    let mut received = offset;
    let start_received = offset;
    let mut last = Instant::now() - PROGRESS_EVERY;
    send(received, *total, DlState::Running, None);
    let mut stream = resp.bytes_stream();
    loop {
        let next = tokio::select! {
            _ = cancel.cancelled() => {
                let _ = file.flush().await;
                return Err(DlError::Cancelled);
            }
            n = stream.next() => n,
        };
        match next {
            None => break,
            Some(Ok(bytes)) => {
                file.write_all(&bytes).await.map_err(fail)?;
                received += bytes.len() as u64;
                if last.elapsed() >= PROGRESS_EVERY {
                    last = Instant::now();
                    send(received, (*total).max(received), DlState::Running, None);
                }
            }
            Some(Err(e)) => {
                let _ = file.flush().await;
                return Ok(Attempt::Retry(e.to_string(), received > start_received));
            }
        }
    }
    file.flush().await.map_err(fail)?;
    drop(file);
    if *total > 0 && received < *total {
        return Ok(Attempt::Retry("connection closed early".into(), received > start_received));
    }
    Ok(Attempt::Complete)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_headers() {
        assert_eq!(range_header(0), None);
        assert_eq!(range_header(1234).as_deref(), Some("bytes=1234-"));
        assert_eq!(content_range_start("bytes 1234-9999/10000"), Some(1234));
        assert_eq!(content_range_total("bytes 1234-9999/10000"), Some(10000));
        assert_eq!(content_range_total("bytes */10000"), Some(10000));
        assert_eq!(content_range_total("bytes 0-1/*"), None);
        assert_eq!(content_range_start("garbage"), None);
    }

    #[test]
    fn resume_decisions() {
        assert_eq!(resume_action(206, 100, Some("bytes 100-199/200"), None), ResumeAction::Append);
        assert_eq!(resume_action(206, 100, Some("bytes 0-199/200"), None), ResumeAction::Restart);
        assert_eq!(resume_action(200, 100, None, None), ResumeAction::Restart);
        assert_eq!(resume_action(416, 200, Some("bytes */200"), None), ResumeAction::AlreadyComplete);
        assert_eq!(resume_action(416, 200, None, Some(200)), ResumeAction::AlreadyComplete);
        assert_eq!(resume_action(416, 150, Some("bytes */200"), None), ResumeAction::DiscardPartial);
        assert_eq!(resume_action(503, 0, None, None), ResumeAction::Retry);
        assert_eq!(resume_action(429, 0, None, None), ResumeAction::Retry);
        assert_eq!(resume_action(404, 0, None, None), ResumeAction::Fatal);
    }

    #[test]
    fn backoff() {
        assert_eq!(backoff_secs(1), 2);
        assert_eq!(backoff_secs(5), 32);
        assert_eq!(backoff_secs(6), 60);
        assert_eq!(backoff_secs(20), 60);
    }

    #[test]
    fn partial_name() {
        assert_eq!(partial_path(Path::new("/a/b/m.gguf")), PathBuf::from("/a/b/m.gguf.partial"));
    }
}
