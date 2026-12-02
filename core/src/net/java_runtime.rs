//! Mojang Java runtime index, platform mapping and install paths.

use std::path::{Path, PathBuf};

use tokio::sync::OnceCell;

use crate::launcher::HostInfo;
use crate::models::java_runtime::{RuntimeIndex, RuntimeManifest};
use crate::models::minecraft::DownloadInfo;
use crate::net::{ApiError, Result, client, download, runtime};

/// Java runtime index.
pub const RUNTIME_INDEX_URL: &str = "https://launchermeta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json";

static CACHE: OnceCell<RuntimeIndex> = OnceCell::const_new();

/// Fetches and caches the runtime index.
pub async fn index() -> Result<&'static RuntimeIndex> {
    CACHE
        .get_or_try_init(|| async {
            runtime::run(async {
                let clients = client::get();
                let response = clients
                    .minecraft
                    .get(clients.url(RUNTIME_INDEX_URL))
                    .send()
                    .await?;
                if response.status() == reqwest::StatusCode::NOT_FOUND {
                    return Err(ApiError::NotFound(RUNTIME_INDEX_URL.to_owned()));
                }
                Ok(client::check_status(response).await?.json().await?)
            })
            .await
        })
        .await
}

/// Platform keys to try, most specific first. The fallback is always x64.
pub fn platforms(os_name: &str, os_arch: &str) -> Vec<&'static str> {
    match (os_name, os_arch) {
        ("windows", "amd64") => vec!["windows-x64"],
        ("windows", "x86") => vec!["windows-x86"],
        ("windows", "aarch64") => vec!["windows-arm64", "windows-x64"],
        ("osx", "amd64") => vec!["mac-os"],
        ("osx", "aarch64") => vec!["mac-os-arm64", "mac-os"],
        ("linux", "amd64") => vec!["linux"],
        ("linux", "x86") => vec!["linux-i386"],
        // No arm64 or riscv64 runtime is published for Linux.
        _ => Vec::new(),
    }
}

/// Downloads and verifies a component manifest.
pub async fn component_manifest(entry: &DownloadInfo) -> Result<RuntimeManifest> {
    let url = entry.url.clone();
    let sha1 = entry.sha1.clone();
    runtime::run(async move {
        let bytes = download::fetch(&url, &sha1).await?;
        Ok(serde_json::from_slice(&bytes)?)
    })
    .await
}

/// The first candidate platform the index publishes `component` for.
///
/// A platform that names the component without any build is skipped, so the
/// next one still gets a chance.
pub fn platform_for(
    index: &RuntimeIndex,
    component: &str,
    host: &HostInfo,
) -> Option<&'static str> {
    platforms(host.os_name, host.os_arch)
        .into_iter()
        .find(|platform| {
            index
                .get(*platform)
                .and_then(|components| components.get(component))
                .is_some_and(|candidates| !candidates.is_empty())
        })
}

/// Install directory of one component build.
pub fn install_root(root: &Path, platform: &str, component: &str) -> PathBuf {
    root.join(component).join(platform).join(component)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platforms_fall_back_to_x64_only() {
        assert_eq!(platforms("osx", "aarch64"), ["mac-os-arm64", "mac-os"]);
        assert_eq!(
            platforms("windows", "aarch64"),
            ["windows-arm64", "windows-x64"]
        );
        assert_eq!(platforms("osx", "amd64"), ["mac-os"]);
        assert_eq!(platforms("windows", "amd64"), ["windows-x64"]);
        assert_eq!(platforms("linux", "amd64"), ["linux"]);
        assert_eq!(platforms("linux", "x86"), ["linux-i386"]);
        // No runtime is published for these, so there is nothing to try.
        assert_eq!(platforms("linux", "aarch64"), Vec::<&str>::new());
        assert_eq!(platforms("freebsd", "amd64"), Vec::<&str>::new());
    }

    fn index_with(platform: &str, component: &str) -> RuntimeIndex {
        let mut candidates = std::collections::HashMap::new();
        candidates.insert(
            component.to_owned(),
            vec![crate::models::java_runtime::RuntimeCandidate::default()],
        );
        let mut components = std::collections::HashMap::new();
        components.insert(platform.to_owned(), candidates);
        components
    }

    #[test]
    fn a_component_missing_on_the_host_architecture_falls_back() {
        let host = HostInfo::new("osx", "15.2.0", "aarch64");
        // Java 8 is not published for arm64, so the x64 build is used.
        let index = index_with("mac-os", "jre-legacy");
        assert_eq!(platform_for(&index, "jre-legacy", &host), Some("mac-os"));

        // When the host architecture does have it, that one wins.
        let index = index_with("mac-os-arm64", "java-runtime-delta");
        assert_eq!(
            platform_for(&index, "java-runtime-delta", &host),
            Some("mac-os-arm64")
        );
    }

    #[test]
    fn an_empty_candidate_list_falls_through_to_the_next_platform() {
        let host = HostInfo::new("osx", "15.2.0", "aarch64");
        // Declared for arm64 but published only for x64.
        let mut native = std::collections::HashMap::new();
        native.insert("jre-legacy".to_owned(), Vec::new());
        let mut x64 = std::collections::HashMap::new();
        x64.insert(
            "jre-legacy".to_owned(),
            vec![crate::models::java_runtime::RuntimeCandidate::default()],
        );
        let mut index = RuntimeIndex::default();
        index.insert("mac-os-arm64".to_owned(), native);
        index.insert("mac-os".to_owned(), x64);
        assert_eq!(platform_for(&index, "jre-legacy", &host), Some("mac-os"));
    }

    #[test]
    fn a_component_absent_everywhere_has_no_platform() {
        let host = HostInfo::new("linux", "6.8.0", "aarch64");
        let index = index_with("linux", "jre-legacy");
        assert_eq!(platform_for(&index, "jre-legacy", &host), None);
    }

    #[test]
    fn install_root_repeats_the_component() {
        let root = install_root(Path::new("/mc/runtime"), "mac-os-arm64", "jre-legacy");
        assert_eq!(
            root,
            Path::new("/mc/runtime/jre-legacy/mac-os-arm64/jre-legacy")
        );
    }
}
