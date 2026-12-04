//! Azul Zulu runtimes from the Foojay Disco API.
//!
//! A listing costs one request; a build's download link and digest come from
//! its own endpoint, so an install costs one more.

use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use super::{Offer, OfferList, Provider};
use crate::java::archive::Format;
use crate::java::managed;
use crate::java::version::Version;
use crate::launcher::HostInfo;
use crate::net::jobs::OnProgress;
use crate::net::{ApiError, Result, client, runtime};

const PACKAGES_URL: &str = "https://api.foojay.io/disco/v3.0/packages";

const PACKAGE_URL: &str = "https://api.foojay.io/disco/v3.0/ids";

const MAJORS: [u32; 5] = [8, 16, 17, 21, 25];

/// Where to fetch a build and what to check it against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZuluArchive {
    pub url: String,
    pub sha256: String,
    pub filename: String,
}

/// Azul Zulu: one archive per build.
pub struct ZuluProvider;

impl Provider for ZuluProvider {
    fn id(&self) -> &'static str {
        "zulu"
    }

    fn name(&self) -> &'static str {
        "Azul Zulu"
    }

    fn available<'a>(
        &'a self,
        clients: &'a crate::net::client::Clients,
        game_dir: &'a Path,
        host: &'a HostInfo,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = OfferList> + Send + 'a>> {
        Box::pin(async move { list(clients, game_dir, host).await })
    }

    fn install<'a>(
        &'a self,
        clients: &'a crate::net::client::Clients,
        game_dir: &'a Path,
        offer: &'a Offer,
        host: &'a HostInfo,
        on_progress: Option<OnProgress>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<super::Installed>> + Send + 'a>>
    {
        Box::pin(async move {
            let resolved = archive(clients, &offer.reference).await?;
            let files = install(clients, game_dir, offer, host, &resolved, on_progress).await?;
            Ok(super::Installed {
                files,
                bytes: offer.size,
            })
        })
    }
}

/// Lists the Zulu builds this host can run.
///
/// One request covers every feature release; narrowing it to the majors
/// Minecraft needs happens here.
async fn list(
    clients: &crate::net::client::Clients,
    game_dir: &Path,
    host: &HostInfo,
) -> OfferList {
    // A host with no platform key cannot run what it installs, so nothing is
    // offered rather than a build the launcher would never find.
    let platform_key = managed::platform_for(host);
    if platform_key == managed::UNKNOWN_PLATFORM {
        return OfferList::default();
    }
    let root = managed::runtime_root(game_dir);
    let archive_kind = Format::zulu(host);
    let (Ok(os_name), Ok(arch)) = (foojay_os(host.os_name), foojay_arch(host.os_arch)) else {
        return OfferList::default();
    };
    let query = format!(
        "{PACKAGES_URL}?distribution=zulu&package_type=jre&release_status=ga\
         &latest=available&javafx_bundled=false&archive_type={}\
         &operating_system={os_name}&architecture={arch}",
        archive_kind.as_str(),
    );

    let clients_for_fetch = clients.clone();
    let Ok(body) = runtime::run(async move { fetch_json(&clients_for_fetch, &query).await }).await
    else {
        return OfferList {
            offers: Vec::new(),
            failed: true,
        };
    };
    let Ok(listing) = serde_json::from_value::<Listing>(body) else {
        return OfferList {
            offers: Vec::new(),
            failed: true,
        };
    };

    let mut offers: Vec<Offer> = listing
        .result
        .into_iter()
        .filter(|row| MAJORS.contains(&row.major_version))
        .filter(|row| !row.javafx_bundled && row.release_status == "ga")
        // `-1` marks a build with no archive behind it.
        .filter(|row| row.size > 0)
        .map(|row| {
            let id = component(row.major_version);
            Offer {
                installed: managed::is_installed(&root, &id, &platform_key),
                native: true,
                major: row.major_version,
                version: row.java_version,
                size: row.size.unsigned_abs(),
                reference: row.id,
                id,
            }
        })
        .collect();
    offers.sort_by(|a, b| {
        b.major.cmp(&a.major).then_with(|| {
            let left = Version::parse(&b.version).ok();
            let right = Version::parse(&a.version).ok();
            left.cmp(&right)
        })
    });
    OfferList {
        offers,
        failed: false,
    }
}

/// Resolves the download link and digest of one build.
async fn archive(clients: &crate::net::client::Clients, id: &str) -> Result<ZuluArchive> {
    let id = id.to_owned();
    let clients = clients.clone();
    let body = runtime::run(async move {
        let url = format!("{PACKAGE_URL}/{id}");
        fetch_json(&clients, &url).await
    })
    .await?;
    let detail: Detail = serde_json::from_value(body)?;
    let Some(first) = detail.result.into_iter().next() else {
        return Err(ApiError::NotFound("this Zulu build".to_owned()));
    };
    if !first.checksum_type.eq_ignore_ascii_case("sha256") {
        return Err(ApiError::Other(
            "this Zulu build has no SHA-256 digest".to_owned(),
        ));
    }
    Ok(ZuluArchive {
        url: first.direct_download_uri,
        sha256: first.checksum,
        filename: first.filename,
    })
}

/// Unpacks one build under the game directory's runtime folder.
async fn install(
    clients: &crate::net::client::Clients,
    game_dir: &Path,
    offer: &Offer,
    host: &HostInfo,
    archive: &ZuluArchive,
    on_progress: Option<OnProgress>,
) -> Result<usize> {
    let platform = managed::platform_for(host);
    let Some(install_root) =
        managed::install_root(&managed::runtime_root(game_dir), &offer.id, &platform)
    else {
        return Err(ApiError::Other("unsafe runtime name".to_owned()));
    };
    let archive = archive.clone();
    let archive_kind = Format::zulu(host);
    let clients = clients.clone();
    let size = offer.size;
    runtime::run(async move {
        // Swapped in one step, so a failure leaves nothing under the final
        // name.
        let staging = install_root.with_extension("tmp");
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging)?;

        let Some(file) = crate::java::fs::join_below(&staging, Path::new(&archive.filename)) else {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(ApiError::Other(format!(
                "unsafe archive filename: {}",
                archive.filename
            )));
        };
        let unpacked = staging.join("unpacked");
        let prepared = async {
            download_archive(&clients, &file, &archive, size, on_progress).await?;
            crate::java::archive::extract(&file, archive_kind, &unpacked).await?;
            let _ = std::fs::remove_file(&file);
            Ok::<_, ApiError>(())
        }
        .await;
        if let Err(err) = prepared {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(err);
        }

        // The whole tree is kept, not just the home, so the layout matches
        // what the publisher shipped.
        let _ = std::fs::remove_dir_all(&install_root);
        if let Some(parent) = install_root.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let files = crate::java::fs::walk(&unpacked)
            .iter()
            .filter(|path| path.is_file())
            .count();
        std::fs::rename(&unpacked, &install_root)?;
        let _ = std::fs::remove_dir_all(&staging);
        Ok::<_, ApiError>(files)
    })
    .await
}

/// Fetches the archive, checking it against its SHA-256.
async fn download_archive(
    clients: &crate::net::client::Clients,
    path: &Path,
    archive: &ZuluArchive,
    size: u64,
    on_progress: Option<OnProgress>,
) -> Result<()> {
    let object = crate::net::download::Object::raw_sha256(&archive.sha256, size);
    let budget = std::sync::Arc::new(tokio::sync::Semaphore::new(8));
    let on_bytes: crate::net::download::OnBytes = {
        std::sync::Arc::new(move |done| {
            if let Some(report) = &on_progress {
                report(done, size);
            }
        })
    };
    crate::net::download::download(clients, &archive.url, path, &object, &budget, &on_bytes).await
}

pub fn component(major: u32) -> String {
    format!("zulu-{major}")
}

fn foojay_os(os_name: &str) -> Result<&'static str> {
    match os_name {
        "osx" => Ok("macos"),
        "windows" => Ok("windows"),
        "linux" => Ok("linux"),
        other => Err(ApiError::Other(format!("no Zulu runtime for {other}"))),
    }
}

fn foojay_arch(os_arch: &str) -> Result<&'static str> {
    match os_arch {
        "amd64" => Ok("x64"),
        "aarch64" => Ok("aarch64"),
        "x86" => Ok("x86"),
        other => Err(ApiError::Other(format!("no Zulu runtime for {other}"))),
    }
}

async fn fetch_json(clients: &crate::net::client::Clients, url: &str) -> Result<Value> {
    let response = clients
        .minecraft
        .get(clients.url(url))
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await?;
    let bytes = client::check_status(response).await?.bytes().await?;
    Ok(serde_json::from_slice(&bytes)?)
}

#[derive(Debug, Deserialize)]
struct Listing {
    #[serde(default)]
    result: Vec<Row>,
}

#[derive(Debug, Deserialize)]
struct Row {
    id: String,
    major_version: u32,
    java_version: String,
    #[serde(default)]
    size: i64,
    #[serde(default)]
    javafx_bundled: bool,
    release_status: String,
}

#[derive(Debug, Deserialize)]
struct Detail {
    #[serde(default)]
    result: Vec<DetailRow>,
}

#[derive(Debug, Deserialize)]
struct DetailRow {
    filename: String,
    direct_download_uri: String,
    checksum: String,
    checksum_type: String,
}
