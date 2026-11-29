//! Mojang version manifest, version JSON and asset index with SHA1 verification.

use crate::models::minecraft::{AssetIndexFile, Client, VersionInfo, VersionManifest};

use crate::net::download;
use crate::net::runtime;
use crate::net::{ApiError, Result, client};
use tokio::sync::OnceCell;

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
        let bytes = download::fetch(&url, &expected_sha1).await?;
        Ok(serde_json::from_slice(&bytes)?)
    })
    .await
}

/// Downloads an asset index and verifies its SHA1.
pub async fn asset_index(index: &crate::models::minecraft::AssetIndex) -> Result<AssetIndexFile> {
    let url = index.url.clone();
    let expected_sha1 = index.sha1.clone();
    runtime::run(async move {
        let bytes = download::fetch(&url, &expected_sha1).await?;
        Ok(serde_json::from_slice(&bytes)?)
    })
    .await
}
