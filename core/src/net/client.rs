//! Shared reqwest clients with common User-Agent / Accept headers.
//!
//! `CATION_API_BASE_URL` redirects every endpoint to a mock server in tests.

use std::sync::OnceLock;

use reqwest::header::{ACCEPT, HeaderMap, HeaderValue, USER_AGENT};

use crate::net::Result;

/// Client pool, initialized once per process.
static CLIENTS: OnceLock<Clients> = OnceLock::new();

/// Environment variable that points endpoints at a wiremock server.
pub const ENV_API_BASE_URL: &str = "CATION_API_BASE_URL";

pub struct Clients {
    pub minecraft: reqwest::Client,
    pub forge: reqwest::Client,
    pub curseforge: reqwest::Client,
    pub microsoft: reqwest::Client,
    /// Overrides the API origin (scheme and host); official endpoints are used when unset.
    pub base_url: Option<String>,
}

impl Clients {
    /// Builds the full URL for a service.
    pub fn url(&self, path: &str) -> String {
        build_url(self.base_url.as_deref(), path)
    }
}

/// Builds the full URL for `path`.
///
/// Without an override, absolute URLs are used as-is and relative paths are
/// prefixed with the CurseForge host. With `CATION_API_BASE_URL`, the origin is
/// replaced with the mock server while the path is preserved.
fn build_url(base_url: Option<&str>, path: &str) -> String {
    let Some(base) = base_url.map(|base| base.trim_end_matches('/')) else {
        return if path.starts_with("http://") || path.starts_with("https://") {
            path.to_owned()
        } else {
            format!("https://api.curseforge.com{path}")
        };
    };
    // The override keeps the path and replaces the scheme and host.
    for scheme in ["https://", "http://"] {
        if let Some(rest) = path.strip_prefix(scheme) {
            return match rest.find('/') {
                Some(index) => format!("{base}{}", &rest[index..]),
                // No slash after the host means the URL names the origin only.
                None => base.to_owned(),
            };
        }
    }
    format!("{base}{path}")
}

fn default_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static("Cation/1.0"));
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    headers
}

fn build_clients(curseforge_api_key: &str) -> Result<Clients> {
    // Building a reqwest client can create Tokio timers; do it inside the runtime.
    let _guard = super::runtime::handle().enter();
    let mut cf_headers = default_headers();
    if !curseforge_api_key.is_empty() {
        let value = HeaderValue::from_str(curseforge_api_key)
            .map_err(|err| super::ApiError::Other(err.to_string()))?;
        cf_headers.insert("x-api-key", value);
    }
    let client = |headers| reqwest::Client::builder().default_headers(headers).build();
    Ok(Clients {
        minecraft: client(default_headers())?,
        forge: client(default_headers())?,
        curseforge: client(cf_headers)?,
        microsoft: client(default_headers())?,
        base_url: std::env::var(ENV_API_BASE_URL).ok(),
    })
}

/// Initializes the client pool from runtime config; call before any request.
/// An empty `curseforge_api_key` still builds the client but requests are rejected.
pub fn init(curseforge_api_key: &str) -> Result<()> {
    let clients = build_clients(curseforge_api_key)?;
    // OnceLock keeps the first configuration; startup stays idempotent.
    let _ = CLIENTS.set(clients);
    Ok(())
}

/// Lazy fallback with an empty key when `init` was not called.
pub fn get() -> &'static Clients {
    CLIENTS.get_or_init(|| {
        tracing::warn!("HTTP clients used before `client::init`; requests carry no API key");
        build_clients("").expect("failed to build HTTP clients")
    })
}

/// Returns an error with the body for non-2xx responses.
pub async fn check_status(response: reqwest::Response) -> Result<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body = response.text().await.unwrap_or_default();
    Err(super::ApiError::Status(status, body))
}

#[cfg(test)]
mod tests {
    use super::build_url;

    #[test]
    fn without_an_override_endpoints_keep_their_own_host() {
        for path in [
            "https://api.minecraftservices.com/minecraft/profile",
            "https://login.microsoftonline.com/consumers/oauth2/v2.0/token",
            "http://127.0.0.1:9000/object",
        ] {
            assert_eq!(build_url(None, path), path);
        }
        // A bare path has no host of its own, so it belongs to CurseForge.
        assert_eq!(
            build_url(None, "/v1/mods/search"),
            "https://api.curseforge.com/v1/mods/search"
        );
    }

    #[test]
    fn an_override_replaces_the_origin_and_keeps_the_path() {
        let base = Some("http://127.0.0.1:8080");
        assert_eq!(
            build_url(base, "https://login.microsoftonline.com/consumers/x"),
            "http://127.0.0.1:8080/consumers/x"
        );
        assert_eq!(
            build_url(base, "http://example.invalid/a/b"),
            "http://127.0.0.1:8080/a/b"
        );
        assert_eq!(
            build_url(base, "/v1/mods/search"),
            "http://127.0.0.1:8080/v1/mods/search"
        );
        // A URL that names only the origin carries no path to keep.
        assert_eq!(
            build_url(base, "https://resources.download.minecraft.net"),
            "http://127.0.0.1:8080"
        );
        // A trailing slash on the override does not double up.
        assert_eq!(
            build_url(Some("http://127.0.0.1:8080/"), "/v1/x"),
            "http://127.0.0.1:8080/v1/x"
        );
    }
}
