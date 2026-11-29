//! Streaming downloads with SHA1 verification and retries.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use sha1::{Digest, Sha1};

use crate::net::{ApiError, Result, client};

/// Attempts per file before giving up.
const ATTEMPTS: u32 = 3;

/// First backoff delay, doubled per attempt.
const BACKOFF: std::time::Duration = std::time::Duration::from_millis(500);

/// Lowercase hex SHA1 of `bytes`.
pub fn sha1_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in &digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Whether `path` already holds a file of the expected size.
pub fn is_current(path: &Path, size: u64) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() == size)
}

/// Fetches a URL into memory, verifying its SHA1.
pub async fn fetch(url: &str, sha1: &str) -> Result<Vec<u8>> {
    let clients = client::get();
    let response = clients.minecraft.get(clients.url(url)).send().await?;
    let bytes = client::check_status(response).await?.bytes().await?;
    let actual = sha1_hex(&bytes);
    if !actual.eq_ignore_ascii_case(sha1) {
        return Err(ApiError::Sha1Mismatch {
            expected: sha1.to_owned(),
            actual,
        });
    }
    Ok(bytes.to_vec())
}

/// Streams a URL into `path`, verifying its SHA1, retrying transient failures.
///
/// The body lands in a sibling `.part` file first, so an interrupted run never
/// leaves a truncated file under the final name.
pub async fn download(url: &str, path: &Path, sha1: &str) -> Result<()> {
    let mut delay = BACKOFF;
    let mut attempt = 1;
    loop {
        match download_once(url, path, sha1).await {
            Ok(()) => return Ok(()),
            Err(err) if attempt < ATTEMPTS && is_retryable(&err) => {
                tracing::warn!("download of {url} failed (attempt {attempt}): {err}");
                tokio::time::sleep(delay).await;
                delay *= 2;
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

/// Whether a retry could plausibly succeed; a bad checksum or a 404 will not
/// change.
fn is_retryable(err: &ApiError) -> bool {
    match err {
        ApiError::Http(err) => err.is_timeout() || err.is_connect() || err.is_request(),
        ApiError::Status(status, _) => status.is_server_error() || *status == 429,
        ApiError::Io(_) => true,
        _ => false,
    }
}

async fn download_once(url: &str, path: &Path, sha1: &str) -> Result<()> {
    let clients = client::get();
    let response = clients.minecraft.get(clients.url(url)).send().await?;
    let mut response = client::check_status(response).await?;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let part = part_path(path);
    let mut file = std::fs::File::create(&part)?;
    let mut hasher = Sha1::new();
    while let Some(chunk) = response.chunk().await? {
        hasher.update(&chunk);
        file.write_all(&chunk)?;
    }
    file.flush()?;
    drop(file);

    let digest = hasher.finalize();
    let mut actual = String::with_capacity(digest.len() * 2);
    for byte in &digest {
        let _ = write!(actual, "{byte:02x}");
    }
    if !actual.eq_ignore_ascii_case(sha1) {
        let _ = std::fs::remove_file(&part);
        return Err(ApiError::Sha1Mismatch {
            expected: sha1.to_owned(),
            actual,
        });
    }
    std::fs::rename(&part, path)?;
    Ok(())
}

fn part_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_matches_known_digest() {
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    #[test]
    fn current_file_requires_a_matching_size() {
        let path = std::env::temp_dir().join(format!("cation-dl-{}", std::process::id()));
        std::fs::write(&path, b"abc").unwrap();
        assert!(is_current(&path, 3));
        assert!(!is_current(&path, 4));
        assert!(!is_current(&path.with_file_name("missing"), 3));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn part_path_keeps_the_extension() {
        assert_eq!(
            part_path(Path::new("/tmp/a/b.jar")),
            PathBuf::from("/tmp/a/b.jar.part")
        );
    }
}
