//! Mojang version manifest, version JSON and asset index with SHA1 verification.

use crate::models::minecraft::{AssetIndexFile, Client, VersionInfo, VersionManifest};

use crate::net::download;
use crate::net::runtime;
use crate::net::{ApiError, Result, client};

pub const VERSION_MANIFEST_URL: &str =
    "https://launchermeta.mojang.com/mc/game/version_manifest_v2.json";

/// Fetches the manifest once per pool and sorts it by release time.
pub async fn version_manifest(clients: &client::Clients) -> Result<&VersionManifest> {
    clients
        .manifest_cache()
        .get_or_try_init(|| async {
            let clients = clients.clone();
            runtime::run(async move {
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

pub async fn latest_version_id(clients: &client::Clients) -> Result<&str> {
    Ok(&version_manifest(clients).await?.latest.release)
}

pub async fn version_info<'a>(
    clients: &'a client::Clients,
    id: &str,
) -> Result<Option<&'a VersionInfo>> {
    Ok(version_manifest(clients).await?.find(id))
}

/// Downloads version JSON and verifies its SHA1.
pub async fn client_json(clients: &client::Clients, id: &str) -> Result<Client> {
    let info = version_info(clients, id)
        .await?
        .ok_or_else(|| ApiError::NotFound(id.to_owned()))?;
    let url = info.url.clone();
    let expected_sha1 = info.sha1.clone();
    let clients = clients.clone();
    runtime::run(async move {
        let bytes = download::fetch(&clients, &url, &expected_sha1).await?;
        Ok(serde_json::from_slice(&bytes)?)
    })
    .await
}

/// Downloads an asset index and verifies its SHA1.
pub async fn asset_index(
    clients: &client::Clients,
    index: &crate::models::minecraft::AssetIndex,
) -> Result<AssetIndexFile> {
    let url = index.url.clone();
    let expected_sha1 = index.sha1.clone();
    let clients = clients.clone();
    runtime::run(async move {
        let bytes = download::fetch(&clients, &url, &expected_sha1).await?;
        Ok(serde_json::from_slice(&bytes)?)
    })
    .await
}
