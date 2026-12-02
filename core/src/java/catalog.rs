//! Java runtimes published for this host.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::java::managed;
use crate::java::version::Version;
use crate::launcher::HostInfo;
use crate::models::java_runtime::{RuntimeFile, RuntimeIndex};
use crate::models::minecraft::DownloadInfo;
use crate::net::java_runtime;
use crate::net::{ApiError, runtime};

/// One runtime Mojang publishes for this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JavaComponent {
    /// Component identifier, e.g. `java-runtime-delta`.
    pub id: String,
    /// Platform key the host resolves to, e.g. `mac-os-arm64`.
    pub platform: String,
    /// Runtime version, e.g. `21.0.13.1-1`.
    pub version: String,
    pub released: Option<jiff::Timestamp>,
    /// Java feature release, when the version string names one.
    pub major: Option<u32>,
    /// Bytes the unpacked runtime takes on disk.
    pub size: u64,
    pub installed: bool,
    /// Whether the build is for the host's own architecture rather than a
    /// fallback.
    pub native: bool,
}

/// The runtimes published for one host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JavaCatalog {
    /// Components, newest first.
    pub components: Vec<JavaComponent>,
    /// Components whose manifest could not be fetched or parsed.
    pub failed: usize,
}

impl JavaCatalog {
    /// Whether nothing could be listed and something went wrong doing it.
    ///
    /// An empty list with no failures means the index has nothing for this
    /// host, which is a different answer.
    pub fn is_unavailable(&self) -> bool {
        self.components.is_empty() && self.failed > 0
    }
}

/// Components published for `host`, newest first.
///
/// A component whose manifest carries no JVM is left out: `minecraft-java-exe`
/// is a launcher stub, not a runtime.
pub async fn available(game_dir: &Path, host: &HostInfo) -> Result<JavaCatalog, ApiError> {
    let root = managed::runtime_root(game_dir);
    let host = host.clone();
    let native = java_runtime::platforms(host.os_name, host.os_arch)
        .first()
        .copied();
    runtime::run(async move {
        let index = java_runtime::index().await?;
        let mut set = tokio::task::JoinSet::new();
        for row in candidates(index, &host) {
            let root = root.clone();
            set.spawn(async move {
                let manifest = java_runtime::component_manifest(&row.manifest).await?;
                let Some(size) = jvm_size(&manifest.files) else {
                    return Ok(None);
                };
                Ok::<_, ApiError>(Some(JavaComponent {
                    native: Some(row.platform.as_str()) == native,
                    installed: managed::is_installed(&root, &row.id, &row.platform),
                    major: major_of(&row.version),
                    id: row.id,
                    platform: row.platform,
                    version: row.version,
                    released: row.released,
                    size,
                }))
            });
        }
        let mut catalog = JavaCatalog::default();
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok(Ok(Some(component))) => catalog.components.push(component),
                Ok(Ok(None)) => {}
                Ok(Err(err)) => {
                    catalog.failed += 1;
                    tracing::warn!("cannot read a Java runtime manifest: {err}");
                }
                Err(err) => {
                    catalog.failed += 1;
                    tracing::warn!("Java runtime listing task failed: {err}");
                }
            }
        }
        sort(&mut catalog.components);
        Ok(catalog)
    })
    .await
}

/// Bytes the manifest's files add up to, or `None` when it carries no JVM.
fn jvm_size(files: &HashMap<String, RuntimeFile>) -> Option<u64> {
    let has_jvm = files
        .keys()
        .any(|path| path.ends_with("bin/java") || path.ends_with("bin/java.exe"));
    if !has_jvm {
        return None;
    }
    Some(
        files
            .values()
            .filter(|file| file.is_file())
            .filter_map(|file| file.downloads.as_ref()?.raw.as_ref())
            .map(|raw| raw.size)
            .sum(),
    )
}

/// One index entry resolved for the host.
struct Candidate {
    id: String,
    platform: String,
    version: String,
    released: Option<jiff::Timestamp>,
    manifest: DownloadInfo,
}

/// Every component the index carries for one of the host's platforms.
///
/// The platforms are tried in order of preference, so a component offered for
/// the native platform is not offered again for the fallback one.
fn candidates(index: &RuntimeIndex, host: &HostInfo) -> Vec<Candidate> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for platform in java_runtime::platforms(host.os_name, host.os_arch) {
        let Some(components) = index.get(platform) else {
            continue;
        };
        for (id, list) in components {
            if seen.contains(id) {
                continue;
            }
            // A component declared but not published for this platform is
            // still looked for on the next one.
            let Some(candidate) = list.first() else {
                continue;
            };
            seen.insert(id.clone());
            result.push(Candidate {
                id: id.clone(),
                platform: platform.to_owned(),
                version: candidate.version.name.clone(),
                released: candidate.version.released,
                manifest: candidate.manifest.clone(),
            });
        }
    }
    result
}

/// Java feature release named by a version string.
///
/// Mojang uses both `21.0.13.1-1` and `1.8.0_202`; the legacy `8u202` shape is
/// not a dotted version, so its leading number is read directly.
pub fn major_of(version: &str) -> Option<u32> {
    if let Ok(parsed) = Version::parse(version) {
        return Some(parsed.major());
    }
    version
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

/// Orders newest first and drops builds that are the same runtime under two
/// names.
///
/// `java-runtime-beta` and `java-runtime-gamma` both publish 17.0.21.1-1, so
/// listing each would offer nothing to choose between. Builds that differ in
/// version are both kept even when they share a Java release, since only one
/// of them may be installable. The installed build is preferred, then the
/// native one.
fn sort(list: &mut Vec<JavaComponent>) {
    list.sort_by(|a, b| {
        b.major
            .cmp(&a.major)
            .then_with(|| is_snapshot(a).cmp(&is_snapshot(b)))
            .then_with(|| b.installed.cmp(&a.installed))
            .then_with(|| b.native.cmp(&a.native))
            .then_with(|| b.released.cmp(&a.released))
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut seen = HashSet::new();
    list.retain(|component| seen.insert((component.version.clone(), is_snapshot(component))));
}

fn is_snapshot(component: &JavaComponent) -> bool {
    component.id.ends_with("-snapshot")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::java_runtime::{RuntimeCandidate, RuntimeFile, RuntimeVersion};

    fn info() -> DownloadInfo {
        DownloadInfo {
            sha1: "abc".to_owned(),
            size: 1,
            url: "https://example".to_owned(),
        }
    }

    fn candidate(version: &str) -> RuntimeCandidate {
        RuntimeCandidate {
            manifest: info(),
            version: RuntimeVersion {
                name: version.to_owned(),
                released: Some("2026-11-30T15:51:29Z".parse().unwrap()),
            },
        }
    }

    fn index() -> RuntimeIndex {
        let mut arm = HashMap::new();
        arm.insert(
            "java-runtime-delta".to_owned(),
            vec![candidate("21.0.13.1-1")],
        );
        // Declared for the native platform but not published.
        arm.insert("jre-legacy".to_owned(), Vec::new());
        let mut x64 = HashMap::new();
        x64.insert("jre-legacy".to_owned(), vec![candidate("1.8.0_202")]);
        let mut index = RuntimeIndex::default();
        index.insert("mac-os-arm64".to_owned(), arm);
        index.insert("mac-os".to_owned(), x64);
        index
    }

    #[test]
    fn components_resolve_to_the_host_platform_without_repeats() {
        let host = HostInfo::new("osx", "15.2.0", "aarch64");
        let rows = candidates(&index(), &host);
        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["java-runtime-delta", "jre-legacy"]);
        assert_eq!(rows[0].platform, "mac-os-arm64");
        // Java 8 is absent on arm64, so the x64 build is the one offered.
        assert_eq!(rows[1].platform, "mac-os");
        assert_eq!(rows[1].version, "1.8.0_202");
    }

    #[test]
    fn an_unknown_platform_offers_nothing() {
        let host = HostInfo::new("linux", "6.8.0", "aarch64");
        assert!(candidates(&index(), &host).is_empty());
    }

    #[test]
    fn a_manifest_without_a_jvm_is_not_a_runtime() {
        let mut files = HashMap::new();
        files.insert(
            "MinecraftJava.exe".to_owned(),
            RuntimeFile {
                kind: "file".to_owned(),
                downloads: Some(crate::models::java_runtime::RuntimeDownloads {
                    raw: Some(info()),
                    lzma: None,
                }),
                ..Default::default()
            },
        );
        assert_eq!(jvm_size(&files), None);
        files.clear();

        files.insert(
            "jre.bundle/Contents/Home/bin/java".to_owned(),
            RuntimeFile {
                kind: "file".to_owned(),
                executable: true,
                downloads: Some(crate::models::java_runtime::RuntimeDownloads {
                    raw: Some(DownloadInfo {
                        size: 100,
                        ..info()
                    }),
                    lzma: None,
                }),
                ..Default::default()
            },
        );
        files.insert(
            "jre.bundle/Contents/Home/legal/a.md".to_owned(),
            RuntimeFile {
                kind: "file".to_owned(),
                downloads: Some(crate::models::java_runtime::RuntimeDownloads {
                    raw: Some(DownloadInfo { size: 5, ..info() }),
                    lzma: None,
                }),
                ..Default::default()
            },
        );
        assert_eq!(jvm_size(&files), Some(105));
    }

    #[test]
    fn the_feature_release_is_read_from_either_version_shape() {
        assert_eq!(major_of("21.0.13.1-1"), Some(21));
        assert_eq!(major_of("1.8.0_202"), Some(8));
        assert_eq!(major_of("8u202"), Some(8));
        assert_eq!(major_of("8u74-cacert462b08"), Some(8));
        assert_eq!(major_of("not a version"), None);
    }

    fn entry(id: &str, version: &str, native: bool, installed: bool) -> JavaComponent {
        JavaComponent {
            id: id.to_owned(),
            platform: if native { "mac-os-arm64" } else { "mac-os" }.to_owned(),
            version: version.to_owned(),
            released: Some("2026-11-30T15:51:29Z".parse().unwrap()),
            major: major_of(version),
            size: 0,
            installed,
            native,
        }
    }

    #[test]
    fn one_runtime_published_under_two_names_is_listed_once() {
        // Same build, so there is nothing to choose between them.
        let mut list = vec![
            entry("java-runtime-gamma", "17.0.21.1-1", true, false),
            entry("java-runtime-beta", "17.0.21.1-1", true, false),
            entry("java-runtime-delta", "21.0.13.1-1", true, false),
        ];
        sort(&mut list);
        let ids: Vec<&str> = list.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["java-runtime-delta", "java-runtime-beta"]);
    }

    #[test]
    fn a_fallback_build_at_another_version_is_still_offered() {
        // Only the x64 line published a 17.0.8.1 build, so dropping it would
        // make that runtime unreachable for this machine.
        let mut list = vec![
            entry("java-runtime-beta", "17.0.1.12.1", false, false),
            entry("java-runtime-gamma", "17.0.8.1", true, false),
        ];
        sort(&mut list);
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn an_installed_build_represents_its_version() {
        let mut list = vec![
            entry("java-runtime-gamma", "17.0.21.1-1", true, false),
            entry("java-runtime-beta", "17.0.21.1-1", true, true),
        ];
        sort(&mut list);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "java-runtime-beta");
        assert!(list[0].installed);
    }

    #[test]
    fn newest_release_comes_first() {
        let mut list = vec![
            JavaComponent {
                id: "jre-legacy".to_owned(),
                platform: "mac-os".to_owned(),
                version: "1.8.0_202".to_owned(),
                released: None,
                major: Some(8),
                size: 0,
                installed: false,
                native: true,
            },
            JavaComponent {
                id: "java-runtime-delta".to_owned(),
                platform: "mac-os-arm64".to_owned(),
                version: "21.0.13.1-1".to_owned(),
                released: None,
                major: Some(21),
                size: 0,
                installed: false,
                native: true,
            },
        ];
        sort(&mut list);
        assert_eq!(list[0].major, Some(21));
    }
}
