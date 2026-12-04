//! Helpers shared by the integration tests.
//!
//! Every integration test file is compiled as its own binary, so this module is
//! built once per binary and each one uses only part of it.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use cation_core::net::client;
use cation_core::net::download::OnBytes;
use wiremock::ResponseTemplate;

/// Lowercase hex SHA1, the digest the launcher verifies downloads against.
#[allow(unused_imports)] // Only some binaries of the shared helper module hash with SHA1.
pub use cation_core::net::download::sha1_hex;

/// Lowercase hex SHA256, the digest the Zulu provider publishes instead.
pub fn sha256_hex(input: &[u8]) -> String {
    use sha2::Digest as _;
    use std::fmt::Write as _;
    let digest = sha2::Sha256::digest(input);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in &digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Deterministic bytes, so a downloaded body can be compared exactly.
pub fn body(len: usize) -> Vec<u8> {
    (0..len)
        .map(|index| {
            u8::try_from(index % 251)
                .unwrap_or(0)
                .wrapping_mul(31)
                .wrapping_add(7)
        })
        .collect()
}

pub fn noop() -> OnBytes {
    Arc::new(|_| {})
}

/// Records the highest byte count reported and how often it went backwards.
pub fn recorder() -> (OnBytes, Arc<AtomicUsize>, Arc<AtomicUsize>) {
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

pub fn json(body: serde_json::Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

/// Serializes tests: the HTTP client pool latches the first base URL it sees,
/// so two servers alive at once would answer for each other.
pub async fn serial() -> tokio::sync::MutexGuard<'static, ()> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    LOCK.lock().await
}

/// Points the shared HTTP client pool at `uri`, the first time only.
///
/// `client::init` keeps the first configuration it is given and reads
/// `CATION_API_BASE_URL` only when it builds the pool, so the origin is latched
/// for the rest of the process: later calls cannot redirect anything.
///
/// Tests that need a server of their own therefore depend on two things that
/// are not obvious from the call sites: `serial()` keeps at most one mock
/// server alive at a time, and wiremock hands a dropped server back from its
/// pool on the same port, so the latched origin keeps answering.
pub fn set_api_base(uri: &str, api_key: &str) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        override_env(uri);
        client::init(api_key).unwrap();
    });
}

/// The environment is the only way into a pool that is built once per process.
#[expect(unsafe_code, reason = "test-only override of a process-global origin")]
fn override_env(uri: &str) {
    unsafe {
        std::env::set_var(client::ENV_API_BASE_URL, uri);
    }
}

/// A scratch directory removed when it goes out of scope, so a panicking test
/// does not leave anything behind.
pub struct TempDir(PathBuf);

impl TempDir {
    /// Reserves a path named after the process, clearing anything an
    /// interrupted run left there. The directory itself is not created: a test
    /// that asserts nothing was written needs it to stay absent.
    pub fn new(prefix: &str, name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// The single file most download tests work on.
    pub fn file(&self) -> PathBuf {
        self.0.join("file.bin")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
