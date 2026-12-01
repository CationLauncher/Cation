//! Range downloads over a chunked (no `Content-Length`) response.
//!
//! wiremock always sets a length, so this uses a hand-written TCP server that
//! frames each piece as `Transfer-Encoding: chunked`. One test, because the
//! HTTP client pool latches the first base URL it sees.

#![allow(unsafe_code)]

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use cation_core::net::client;
use cation_core::net::download::{self, OnBytes};
use tokio::sync::Semaphore;

fn sha1_hex(input: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    use std::fmt::Write as _;
    let mut hasher = Sha1::new();
    hasher.update(input);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in &digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn body(len: usize) -> Vec<u8> {
    (0..len)
        .map(|index| {
            u8::try_from(index % 251)
                .unwrap_or(0)
                .wrapping_mul(31)
                .wrapping_add(7)
        })
        .collect()
}

fn noop() -> OnBytes {
    Arc::new(|_| {})
}

/// Records the highest byte count reported.
fn recorder() -> (OnBytes, Arc<AtomicUsize>) {
    let highest = Arc::new(AtomicUsize::new(0));
    let on_bytes: OnBytes = {
        let highest = Arc::clone(&highest);
        Arc::new(move |bytes| {
            highest.fetch_max(
                usize::try_from(bytes).unwrap_or(usize::MAX),
                Ordering::Relaxed,
            );
        })
    };
    (on_bytes, highest)
}

/// Parses `bytes=start-end`; `end` is inclusive.
/// Parses `bytes=start-end` or the open-ended `bytes=start-`, which runs to the
/// end of the body.
fn parse_range(value: &str) -> Option<(usize, Option<usize>)> {
    let spec = value.strip_prefix("bytes=")?;
    let (start, end) = spec.split_once('-')?;
    let start = start.parse().ok()?;
    Some((start, end.parse().ok()))
}

/// A chunked-only origin that never sends `Content-Length`.
///
/// `/honoured` answers a 206 per range, `/ignored` a whole body with a 200,
/// and the first `/flaky` request is cut short.
struct Origin {
    honoured: Vec<u8>,
    whole: Vec<u8>,
    honoured_requests: Arc<AtomicUsize>,
    whole_requests: Arc<AtomicUsize>,
    /// Answers the first request for `/flaky` with half a body, then serves
    /// `/flaky` normally, so the download has to retry the range.
    flaky_cut: Arc<AtomicUsize>,
}

struct Served {
    url: String,
    honoured: Arc<AtomicUsize>,
    whole: Arc<AtomicUsize>,
}

fn serve(honoured: Vec<u8>, whole: Vec<u8>) -> Served {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let honoured_requests = Arc::new(AtomicUsize::new(0));
    let whole_requests = Arc::new(AtomicUsize::new(0));
    let origin = Arc::new(Origin {
        honoured,
        whole,
        honoured_requests: Arc::clone(&honoured_requests),
        whole_requests: Arc::clone(&whole_requests),
        flaky_cut: Arc::new(AtomicUsize::new(0)),
    });
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let origin = Arc::clone(&origin);
            std::thread::spawn(move || origin.answer(stream));
        }
    });
    Served {
        url: format!("http://{addr}"),
        honoured: honoured_requests,
        whole: whole_requests,
    }
}

impl Origin {
    fn answer(&self, mut stream: std::net::TcpStream) {
        let mut buffer = [0u8; 8192];
        let read = stream.read(&mut buffer).unwrap_or(0);
        let request = String::from_utf8_lossy(&buffer[..read]).to_lowercase();

        let path = request
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or("/");
        let flaky = path.starts_with("/flaky");
        let ranged = path.starts_with("/honoured") || flaky;
        let (data, counter, honour) = if ranged {
            (&self.honoured, &self.honoured_requests, true)
        } else {
            (&self.whole, &self.whole_requests, false)
        };
        // Cut the first `/flaky` answer short so the rest is re-requested.
        let cut = flaky && self.flaky_cut.fetch_add(1, Ordering::SeqCst) == 0;
        counter.fetch_add(1, Ordering::SeqCst);

        let requested = request
            .lines()
            .find_map(|line| line.strip_prefix("range:").map(str::trim))
            .and_then(parse_range);
        let ranged = honour && requested.is_some();
        let (start, end) = if ranged {
            let (start, end) = requested.unwrap_or((0, None));
            let end = end.unwrap_or(data.len() - 1);
            (start.min(data.len() - 1), end.min(data.len() - 1))
        } else {
            (0, data.len() - 1)
        };
        assert!(
            start <= end && end < data.len(),
            "range {start}-{end} of {}",
            data.len()
        );
        // A truncated answer declares only what it sends, like a dropped
        // connection.
        let end = if cut { start + (end - start) / 2 } else { end };
        let piece = &data[start..=end];

        let status = if ranged {
            format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\n",
                data.len()
            )
        } else {
            "HTTP/1.1 200 OK\r\n".to_owned()
        };
        let head = format!("{status}Transfer-Encoding: chunked\r\n\r\n");
        eprintln!(
            "RESP status={status:?} start={start} end={end} len={}",
            data.len()
        );
        let _ = stream.write_all(head.as_bytes());
        // Two chunks, so a decoder that mis-frames the body would corrupt it.
        let middle = piece.len() / 2;
        for part in [&piece[..middle], &piece[middle..]] {
            if part.is_empty() {
                continue;
            }
            let _ = write!(stream, "{:x}\r\n", part.len());
            let _ = stream.write_all(part);
            let _ = stream.write_all(b"\r\n");
        }
        let _ = stream.write_all(b"0\r\n\r\n");
    }
}

/// A scratch directory removed when it goes out of scope.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(prefix: &str, name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }

    fn file(&self) -> std::path::PathBuf {
        self.0.join("file.bin")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn chunked_bodies_fill_ranges_and_fall_back() {
    let honoured = body(4 * 1024 * 1024);
    let whole = body(1024 * 1024);
    let served = serve(honoured.clone(), whole.clone());
    let url = served.url.clone();
    // SAFETY: set before any request is made in this test binary.
    unsafe {
        std::env::set_var(client::ENV_API_BASE_URL, url.clone());
    }
    client::init("").unwrap();
    let budget = Arc::new(Semaphore::new(8));

    // A chunked 206 still fills each piece at its own offset.
    let dir = TempDir::new("cation-chunked", "split");
    let split = dir.file();
    download::download(
        &format!("{url}/honoured"),
        &split,
        &download::Object::raw(sha1_hex(&honoured), honoured.len() as u64),
        &budget,
        &noop(),
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(&split).unwrap(),
        honoured,
        "chunked framing must not shift the bytes"
    );
    assert!(
        served.honoured.load(Ordering::SeqCst) > 1,
        "the file was spread over several chunked pieces"
    );

    // A chunked 200 carries the whole body, so it is streamed over one
    // connection rather than spliced at a range offset.
    let dir = TempDir::new("cation-chunked", "ignored");
    let ignored = dir.file();
    download::download(
        &format!("{url}/ignored"),
        &ignored,
        &download::Object::raw(sha1_hex(&whole), whole.len() as u64),
        &budget,
        &noop(),
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(&ignored).unwrap(),
        whole,
        "the fallback stream still lands the whole file"
    );
    assert!(
        served.whole.load(Ordering::SeqCst) >= 1,
        "the origin was reached"
    );

    // A cut range is re-requested. Progress is absolute, so the retried bytes
    // must not inflate it.
    let dir = TempDir::new("cation-chunked", "flaky");
    let flaky = dir.file();
    let (on_bytes, highest) = recorder();
    download::download(
        &format!("{url}/flaky"),
        &flaky,
        &download::Object::raw(sha1_hex(&honoured), honoured.len() as u64),
        &Arc::new(Semaphore::new(1)),
        &on_bytes,
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(&flaky).unwrap(),
        honoured,
        "the truncated range is completed by a second request"
    );
    assert_eq!(
        highest.load(Ordering::SeqCst),
        honoured.len(),
        "a retried range does not inflate the byte count"
    );
}
