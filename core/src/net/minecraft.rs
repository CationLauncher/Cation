//! Mojang version manifest and version JSON with SHA1 verification.

use std::fmt::Write as _;

use crate::models::minecraft::{Client, VersionInfo, VersionManifest};
use sha1::{Digest, Sha1};
use tokio::sync::OnceCell;

use crate::net::runtime;
use crate::net::{ApiError, Result, client};

pub const VERSION_MANIFEST_URL: &str =
    "https://launchermeta.mojang.com/mc/game/version_manifest_v2.json";

static CACHE: OnceCell<VersionManifest> = OnceCell::const_new();

/// Fetches and caches the manifest, sorted by release time descending.
pub async fn version_manifest() -> Result<&'static VersionManifest> {
    CACHE
        .get_or_try_init(|| async {
            runtime::run(async {
                let clients = client::get();
                let response = clients
                    .minecraft
                    .get(clients.url(VERSION_MANIFEST_URL))
                    .send()
                    .await?;
                let mut manifest: VersionManifest =
                    client::check_status(response).await?.json().await?;
                manifest.sort_by_release();
                Ok(manifest)
            })
            .await
        })
        .await
}

pub async fn latest_version_id() -> Result<&'static str> {
    Ok(&version_manifest().await?.latest.release)
}

pub async fn version_info(id: &str) -> Result<Option<&'static VersionInfo>> {
    Ok(version_manifest().await?.find(id))
}

/// Downloads version JSON and verifies its SHA1.
pub async fn client_json(id: &str) -> Result<Client> {
    let info = version_info(id)
        .await?
        .ok_or_else(|| ApiError::NotFound(id.to_owned()))?;
    let url = info.url.clone();
    let expected_sha1 = info.sha1.clone();
    runtime::run(async move {
        let clients = client::get();
        let response = clients.minecraft.get(clients.url(&url)).send().await?;
        let bytes = client::check_status(response).await?.bytes().await?;

        let mut hasher = Sha1::new();
        hasher.update(&bytes);
        let digest = hasher.finalize();
        let mut actual = String::with_capacity(digest.len() * 2);
        for byte in &digest {
            let _ = write!(actual, "{byte:02x}");
        }
        if !actual.eq_ignore_ascii_case(&expected_sha1) {
            return Err(ApiError::Sha1Mismatch {
                expected: expected_sha1,
                actual,
            });
        }
        Ok(serde_json::from_slice(&bytes)?)
    })
    .await
}
