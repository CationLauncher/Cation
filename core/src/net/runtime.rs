//! Shared Tokio runtime.
//!
//! `reqwest` needs a Tokio 1.x reactor for DNS, timers, and connection pooling.
//! The GUI polls futures on a different executor, so every network future is run
//! here and awaited through its join handle.

use std::future::Future;
use std::sync::OnceLock;

use tokio::runtime::{Builder, Handle, Runtime};

use crate::net::ApiError;

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(|| {
        Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("cation-net")
            .build()
            .expect("failed to build Tokio runtime")
    })
}

/// Handle for constructing Tokio-bound resources.
pub fn handle() -> &'static Handle {
    runtime().handle()
}

/// Runs a network future on the Tokio runtime.
///
/// The returned future is executor-agnostic and can be awaited from any async
/// context. A panicking or cancelled task is surfaced as `ApiError`.
pub async fn run<F, T>(future: F) -> Result<T, ApiError>
where
    F: Future<Output = Result<T, ApiError>> + Send + 'static,
    T: Send + 'static,
{
    runtime()
        .spawn(future)
        .await
        .map_err(|err| ApiError::Other(format!("network task failed: {err}")))?
}
