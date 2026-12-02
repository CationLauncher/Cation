//! Range downloads: one file spread over several connections.
//!
//! A separate test binary keeps this from sharing the process-global API base
//! URL latched by `api.rs` and `install.rs`; the tests within it share that
//! global, so `serial()` guards each of them.

#![allow(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use cation_core::net::client;
use cation_core::net::download::{self, OnBytes};
use tokio::sync::Semaphore;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// Serializes tests: the HTTP client pool latches the first base URL it sees,
/// so two servers alive at once would answer for each other.
async fn serial() -> tokio::sync::MutexGuard<'static, ()> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    LOCK.lock().await
}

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

/// Deterministic body big enough to split.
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

/// Records the highest count reported and how often it went backwards.
fn recorder() -> (OnBytes, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let highest = Arc::new(AtomicUsize::new(0));
    let regressions = Arc::new(AtomicUsize::new(0));
    let on_bytes: OnBytes = {
        let (highest, regressions) = (Arc::clone(&highest), Arc::clone(&regressions));
        Arc::new(move |bytes| {
            let bytes = usize::try_from(bytes).unwrap_or(usize::MAX);
            if bytes < highest.fetch_max(bytes, Ordering::Relaxed) {
                regressions.fetch_add(1, Ordering::Relaxed);
            }
        })
    };
    (on_bytes, highest, regressions)
}

/// Serves the body honouring `Range`, counting the requests it answers.
struct Ranged {
    data: Vec<u8>,
    requests: AtomicUsize,
    /// Bytes served so far, which paces the injected failure.
    served: AtomicU64,
    /// Claims the piece starts a byte early, like a buggy origin.
    skew: bool,
    /// Answers every request with the whole body, ignoring `Range`.
    ignores_range: bool,
    /// Bytes served before one request answers 503, mimicking a connection
    /// dropped mid-download. `u64::MAX` never fails.
    fail_after: u64,
    /// Set once the injected failure has been spent.
    failed: AtomicBool,
}

impl Respond for Ranged {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        self.requests.fetch_add(1, Ordering::SeqCst);
        // A dropped connection, once earlier pieces have landed on disk.
        let served = self.served.load(Ordering::SeqCst);
        if served >= self.fail_after && !self.failed.swap(true, Ordering::SeqCst) {
            return ResponseTemplate::new(503);
        }
        let range = request
            .headers
            .get("range")
            .and_then(|value| value.to_str().ok())
            .and_then(parse_range);
        let range = range.filter(|_| !self.ignores_range);
        let (start, end) = range.unwrap_or((0, self.data.len() - 1));
        // The body is always the requested bytes; only the label can lie.
        let claimed = if self.skew && range.is_some() {
            start.saturating_sub(1)
        } else {
            start
        };
        self.served
            .fetch_add((end - start + 1) as u64, Ordering::SeqCst);
        ResponseTemplate::new(if range.is_some() { 206 } else { 200 })
            .insert_header(
                "content-range",
                format!("bytes {claimed}-{end}/{}", self.data.len()),
            )
            .set_body_bytes(self.data[start..=end].to_vec())
    }
}

/// Parses `bytes=start-end`; `end` is inclusive.
fn parse_range(value: &str) -> Option<(usize, usize)> {
    let spec = value.strip_prefix("bytes=")?;
    let (start, end) = spec.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?))
}

async fn serve(data: Vec<u8>) -> (MockServer, Arc<Ranged>) {
    serve_with(data, false, false).await
}

/// A `skew` origin mislabels pieces; `ignores_range` serves whole bodies.
async fn serve_with(data: Vec<u8>, skew: bool, ignores_range: bool) -> (MockServer, Arc<Ranged>) {
    serve_failing(data, skew, ignores_range, u64::MAX).await
}

/// Answers 503 once `fail_after` bytes have been served, dropping one
/// connection's piece partway through the download.
async fn serve_failing(
    data: Vec<u8>,
    skew: bool,
    ignores_range: bool,
    fail_after: u64,
) -> (MockServer, Arc<Ranged>) {
    let server = MockServer::start().await;
    let responder = Arc::new(Ranged {
        data,
        requests: AtomicUsize::new(0),
        skew,
        ignores_range,
        fail_after,
        served: AtomicU64::new(0),
        failed: AtomicBool::new(false),
    });
    let answering = Arc::clone(&responder);
    Mock::given(method("GET"))
        .respond_with(move |request: &Request| answering.respond(request))
        .mount(&server)
        .await;
    // SAFETY: set before any request is made in this test binary.
    unsafe {
        std::env::set_var(client::ENV_API_BASE_URL, server.uri());
    }
    client::init("").unwrap();
    (server, responder)
}

/// A scratch directory removed with itself.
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
async fn a_large_file_is_fetched_in_ranges() {
    let _guard = serial().await;
    let data = body(4 * 1024 * 1024);
    let (server, responder) = serve(data.clone()).await;
    let dir = TempDir::new("cation-range", "split");
    let path = dir.file();
    // Absolute reports: the highest is the size and none may regress.
    let (on_bytes, highest, regressions) = recorder();

    download::download(
        &server.uri(),
        &path,
        &download::Object::raw(sha1_hex(&data), data.len() as u64),
        &Arc::new(Semaphore::new(8)),
        &on_bytes,
    )
    .await
    .unwrap();

    assert_eq!(
        std::fs::read(&path).unwrap(),
        data,
        "the bytes land in order"
    );
    assert!(
        responder.requests.load(Ordering::SeqCst) > 1,
        "the file is spread over several requests, got {}",
        responder.requests.load(Ordering::SeqCst)
    );
    assert_eq!(
        highest.load(Ordering::SeqCst),
        data.len(),
        "reports reach the size"
    );
    assert_eq!(
        regressions.load(Ordering::SeqCst),
        0,
        "progress never regresses"
    );
    assert!(
        !path.with_file_name("file.bin.part").exists(),
        "the part file is renamed away"
    );
}

#[tokio::test]
async fn one_slot_serves_four_files_in_turn() {
    let _guard = serial().await;
    let data = body(1024 * 1024);
    let (server, responder) = serve(data.clone()).await;
    let budget = Arc::new(Semaphore::new(1));
    let mut tasks = Vec::new();
    for index in 0..4 {
        let url = server.uri();
        let hash = sha1_hex(&data);
        let budget = Arc::clone(&budget);
        let dir = TempDir::new("cation-range", &format!("budget-{index}"));
        let path = dir.file();
        let size = data.len() as u64;
        tasks.push(tokio::spawn(async move {
            // `dir` stays alive until this download is done with the path.
            let _dir = dir;
            download::download(
                &url,
                &path,
                &download::Object::raw(&hash, size),
                &budget,
                &noop(),
            )
            .await
        }));
    }
    for task in tasks {
        task.await.unwrap().unwrap();
    }

    // Each file is one whole body, so requests equal files: the budget
    // throttles connections, not work.
    assert_eq!(responder.requests.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn an_empty_budget_holds_the_download() {
    let _guard = serial().await;
    let data = body(1024 * 1024);
    let (server, responder) = serve(data.clone()).await;
    let dir = TempDir::new("cation-range", "exhausted");
    let path = dir.file();
    let budget = Arc::new(Semaphore::new(0));
    let download_path = path.clone();
    let url = server.uri();
    let hash = sha1_hex(&data);
    let size = data.len() as u64;
    let worker = tokio::spawn(async move {
        download::download(
            &url,
            &download_path,
            &download::Object::raw(&hash, size),
            &budget,
            &noop(),
        )
        .await
    });

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        responder.requests.load(Ordering::SeqCst),
        0,
        "no slot means no request"
    );
    assert!(!worker.is_finished(), "the download is still waiting");
    worker.abort();
    // Let the cancelled task stop before its directory is removed.
    let _ = worker.await;
}

#[tokio::test]
async fn a_server_that_ignores_ranges_still_serves_the_file() {
    let _guard = serial().await;
    // Under the split threshold, so this is the streaming path only.
    let data = body(256 * 1024);
    let (server, responder) = serve_with(data.clone(), false, true).await;
    let dir = TempDir::new("cation-range", "ignored");
    let path = dir.file();

    download::download(
        &server.uri(),
        &path,
        &download::Object::raw(sha1_hex(&data), data.len() as u64),
        &Arc::new(Semaphore::new(4)),
        &noop(),
    )
    .await
    .unwrap();

    assert_eq!(
        std::fs::read(&path).unwrap(),
        data,
        "the whole file arrives"
    );
    assert_eq!(
        responder.requests.load(Ordering::SeqCst),
        1,
        "one request serves a small file"
    );
}

#[tokio::test]
async fn a_mislabelled_piece_is_refused() {
    let _guard = serial().await;
    let data = body(1024 * 1024);
    // Real bytes, wrong offsets: writing them would scatter the file.
    let (server, _responder) = serve_with(data.clone(), true, false).await;
    let dir = TempDir::new("cation-range", "skew");
    let path = dir.file();

    let err = download::download(
        &server.uri(),
        &path,
        &download::Object::raw(sha1_hex(&data), data.len() as u64),
        &Arc::new(Semaphore::new(4)),
        &noop(),
    )
    .await
    .unwrap_err();
    assert!(
        err.to_string().contains("bytes"),
        "the mismatch names the ranges, got: {err}"
    );
    assert!(!path.exists(), "nothing is left under the final name");
    assert!(
        !path.with_file_name("file.bin.part").exists(),
        "a failed download leaves no part file"
    );
}

#[tokio::test]
async fn one_failed_piece_does_not_restart_the_file() {
    let _guard = serial().await;
    let data = body(8 * 1024 * 1024);
    // Wide budget, and the flaky answer lands only after most of the file is
    // already on disk: a file-level retry would discard it and start over.
    let (server, responder) = serve_failing(data.clone(), false, false, 6 * 1024 * 1024).await;
    let dir = TempDir::new("cation-range", "one-failure");
    let path = dir.file();
    let (on_bytes, highest, regressions) = recorder();

    download::download(
        &server.uri(),
        &path,
        &download::Object::raw(sha1_hex(&data), data.len() as u64),
        &Arc::new(Semaphore::new(8)),
        &on_bytes,
    )
    .await
    .unwrap();

    assert_eq!(
        std::fs::read(&path).unwrap(),
        data,
        "the file is complete despite the failed piece"
    );
    assert_eq!(
        regressions.load(Ordering::SeqCst),
        0,
        "progress never went backwards, so the file was not restarted"
    );
    assert_eq!(
        highest.load(Ordering::SeqCst),
        data.len(),
        "reports reach the size"
    );
    assert!(
        responder.failed.load(Ordering::SeqCst),
        "the injected failure landed, or this proves nothing"
    );
}

#[tokio::test]
async fn a_checksum_failure_leaves_nothing_behind() {
    let _guard = serial().await;
    let data = body(1024 * 1024);
    let (server, _responder) = serve(data.clone()).await;
    let dir = TempDir::new("cation-range", "badsum");
    let path = dir.file();

    let err = download::download(
        &server.uri(),
        &path,
        &download::Object::raw(sha1_hex(b"something else"), data.len() as u64),
        &Arc::new(Semaphore::new(4)),
        &noop(),
    )
    .await
    .unwrap_err();
    assert!(
        err.to_string().to_lowercase().contains("sha1"),
        "got: {err}"
    );
    assert!(!path.exists(), "the final name never appears");
    assert!(
        !path.with_file_name("file.bin.part").exists(),
        "no part file survives a checksum failure"
    );
}
