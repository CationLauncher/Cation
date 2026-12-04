//! HTTP client pools and external API integrations.
//!
//! Every request takes the [`client::Clients`] it should use; the application
//! keeps one, a test builds its own.

pub mod auth;
pub mod client;
pub mod curseforge;
pub mod download;
pub mod forge;
pub mod java_runtime;
pub mod jobs;
pub mod minecraft;
pub mod runtime;

use thiserror::Error;

/// Unified error type; the two-parameter form remains available.
pub type Result<T, E = ApiError> = std::result::Result<T, E>;

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("unexpected status {0}: {1}")]
    Status(reqwest::StatusCode, String),
    #[error("failed to parse response: {0}")]
    Parse(#[from] serde_json::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("SHA1 mismatch: expected {expected}, got {actual}")]
    Sha1Mismatch { expected: String, actual: String },
    #[error("resource not found: {0}")]
    NotFound(String),
    #[error("{0}")]
    Other(String),
}
