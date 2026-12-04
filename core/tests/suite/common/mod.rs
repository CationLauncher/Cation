//! Helpers shared by the integration tests.
//!
//! All of them live in one binary, so every helper here is reachable from every
//! test module.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use cation_core::net::client::Clients;
use cation_core::net::download::OnBytes;
use wiremock::MockServer;
use wiremock::ResponseTemplate;

/// Pools that answer every endpoint on `server`, one per test.
///
/// Nothing is shared: the origin lives in the returned value, so two tests can
/// hold different servers at the same time and run in parallel.
pub fn clients_for(server: &MockServer, api_key: &str) -> Clients {
    clients_at(&server.uri(), api_key)
}

/// Pools for a bare origin, for a test that runs its own server.
pub fn clients_at(origin: &str, api_key: &str) -> Clients {
    Clients::at(origin, api_key).expect("failed to build test clients")
}

/// Lowercase hex SHA1, the digest the launcher verifies downloads against.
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
