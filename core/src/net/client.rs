//! Shared reqwest clients with common User-Agent / Accept headers.
//!
//! A [`Clients`] owns the connection pools, the origin every endpoint is built
//! from, and the responses worth fetching once. Tests build their own for the
//! server they brought, so no cache is ever shared between them; several tests
//! may still point at the same mock server, which is a choice rather than the
//! only possibility it used to be. The application keeps one instance behind
//! [`init`] and [`get`].

use std::sync::{Arc, OnceLock};

use reqwest::header::{ACCEPT, HeaderMap, HeaderValue, USER_AGENT};
use tokio::sync::OnceCell;

use crate::models::java_runtime::RuntimeIndex;
use crate::models::minecraft::VersionManifest;
use crate::net::Result;

/// The application's pool, built once by [`init`].
static CLIENTS: OnceLock<Clients> = OnceLock::new();

/// Connection pools for one origin.
///
/// Cheap to clone: the pools are reference counted and the caches are shared,
/// so a task can take its own copy into a `'static` future.
#[derive(Clone)]
pub struct Clients {
    pub minecraft: reqwest::Client,
    pub forge: reqwest::Client,
    pub curseforge: reqwest::Client,
    pub microsoft: reqwest::Client,
    /// Replaces the API origin (scheme and host); official endpoints are used
    /// when unset.
    base_url: Option<String>,
    cache: Arc<Cache>,
}

/// Responses that are worth fetching once per pool.
#[derive(Default)]
struct Cache {
    manifest: OnceCell<VersionManifest>,
    runtime_index: OnceCell<RuntimeIndex>,
}

impl Clients {
    /// Builds the full URL for a service.
    pub fn url(&self, path: &str) -> String {
        build_url(self.base_url.as_deref(), path)
    }

    /// Pools for the official endpoints.
    pub fn new(curseforge_api_key: &str) -> Result<Self> {
        Self::build(None, curseforge_api_key)
    }

    /// Pools that answer every endpoint from `origin`, for tests and a local
    /// mock server.
    pub fn at(origin: impl Into<String>, curseforge_api_key: &str) -> Result<Self> {
        Self::build(Some(origin.into()), curseforge_api_key)
    }

    fn build(base_url: Option<String>, curseforge_api_key: &str) -> Result<Self> {
        // Building a reqwest client can create Tokio timers; do it in the runtime.
        let _guard = super::runtime::handle().enter();
        let mut cf_headers = default_headers();
        if !curseforge_api_key.is_empty() {
            let value = HeaderValue::from_str(curseforge_api_key)
                .map_err(|err| super::ApiError::Other(err.to_string()))?;
            cf_headers.insert("x-api-key", value);
        }
        let client = |headers| reqwest::Client::builder().default_headers(headers).build();
        Ok(Self {
            minecraft: client(default_headers())?,
            forge: client(default_headers())?,
            curseforge: client(cf_headers)?,
            microsoft: client(default_headers())?,
            base_url,
            cache: Arc::default(),
        })
    }

    /// Version manifest, fetched at most once for this origin.
    pub(crate) fn manifest_cache(&self) -> &OnceCell<VersionManifest> {
        &self.cache.manifest
    }

    /// Java runtime index, fetched at most once for this origin.
    pub(crate) fn runtime_index_cache(&self) -> &OnceCell<RuntimeIndex> {
        &self.cache.runtime_index
    }
}

/// Builds the full URL for `path`.
///
/// Without an override, absolute URLs are used as-is and relative paths are
/// prefixed with the CurseForge host. With an override, the origin is replaced
/// with the mock server while the path is preserved.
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

/// Builds the application's pool; call before any request.
/// An empty `curseforge_api_key` still builds the pools but requests are rejected.
pub fn init(curseforge_api_key: &str) -> Result<()> {
    let clients = Clients::new(curseforge_api_key)?;
    // OnceLock keeps the first configuration; startup stays idempotent.
    let _ = CLIENTS.set(clients);
    Ok(())
}

/// The application's pool, with an empty key when [`init`] was not called.
pub fn get() -> &'static Clients {
    CLIENTS.get_or_init(|| {
        tracing::warn!("HTTP clients used before `client::init`; requests carry no API key");
        Clients::new("").expect("failed to build HTTP clients")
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
