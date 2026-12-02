//! Mojang Java runtime install and incremental comparison.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use thiserror::Error;

use crate::launcher::{HostInfo, InstallProgress, InstallStage};
use crate::models::java_runtime::{RuntimeFile, RuntimeManifest};
use crate::net::ApiError;
use crate::net::download::Object;
use crate::net::java_runtime;
use crate::net::jobs::{self, Job, OnProgress};
use crate::net::runtime;

/// Download threads per install.
const CONCURRENCY: usize = 16;

#[derive(Debug, Error)]
pub enum JavaInstallError {
    #[error(transparent)]
    Api(#[from] ApiError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to parse runtime manifest: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsafe entry path in runtime manifest: {0}")]
    UnsafePath(String),
    #[error("runtime file {0} has no body to download")]
    NoBody(String),
}

/// What an install did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JavaOutcome {
    /// Files fetched or unpacked.
    pub files: usize,
    /// Bytes fetched.
    pub bytes: u64,
}

/// State of one directory on disk, as far as the comparison cares.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Local {
    File { sha1: String, executable: bool },
    Link { target: String },
}

/// Installs `component` under the game directory's runtime folder.
///
/// The returned future is executor-agnostic; the work runs on the network
/// runtime.
pub async fn install_with_progress(
    game_dir: &Path,
    component: &str,
    host: &HostInfo,
    progress: Option<smol::channel::Sender<InstallProgress>>,
) -> Result<JavaOutcome, JavaInstallError> {
    let on_progress: Option<OnProgress> = progress.map(|sender| {
        let sender = Arc::new(sender);
        let on_progress: OnProgress = Arc::new(move |done, total| {
            let _ = sender.try_send(InstallProgress {
                stage: InstallStage::Runtime,
                done,
                total,
            });
        });
        on_progress
    });
    install_component(
        &crate::java::managed::runtime_root(game_dir),
        component,
        host,
        on_progress,
    )
    .await
}

/// Installs `component` for `platform` under `root`.
///
/// The directory is removed when anything fails.
pub async fn install(
    root: &Path,
    platform: &str,
    component: &str,
    manifest: &RuntimeManifest,
    on_progress: Option<OnProgress>,
) -> Result<JavaOutcome, JavaInstallError> {
    let install_root = java_runtime::install_root(root, platform, component);
    let parent = install_root
        .parent()
        .map_or_else(|| install_root.clone(), Path::to_path_buf);
    let manifest = manifest.clone();
    let result = runtime::run(async move {
        install_into(&install_root, &manifest, on_progress)
            .await
            .map_err(|err| ApiError::Other(err.to_string()))
    })
    .await;
    match result {
        Ok(outcome) => Ok(outcome),
        Err(err) => {
            let _ = std::fs::remove_dir_all(&parent);
            Err(JavaInstallError::Api(err))
        }
    }
}

/// Fetches the component manifest and installs it for this host.
pub async fn install_component(
    root: &Path,
    component: &str,
    host: &HostInfo,
    on_progress: Option<OnProgress>,
) -> Result<JavaOutcome, JavaInstallError> {
    let index = java_runtime::index().await?;
    let platform = java_runtime::platform_for(index, component, host).ok_or_else(|| {
        ApiError::NotFound(format!(
            "Java runtime {component} for {}-{}",
            host.os_name, host.os_arch
        ))
    })?;
    let entry = index[platform][component]
        .first()
        .ok_or_else(|| ApiError::NotFound(format!("Java runtime {component} for {platform}")))?;
    let manifest = java_runtime::component_manifest(&entry.manifest).await?;
    install(root, platform, component, &manifest, on_progress).await
}

async fn install_into(
    install_root: &Path,
    manifest: &RuntimeManifest,
    on_progress: Option<OnProgress>,
) -> Result<JavaOutcome, JavaInstallError> {
    let sizes: HashMap<&str, u64> = manifest
        .files
        .iter()
        .filter_map(|(path, file)| {
            let raw = file.downloads.as_ref()?.raw.as_ref()?;
            Some((path.as_str(), raw.size))
        })
        .collect();
    let local = scan(
        install_root,
        &Sha1Cache::load(&cache_path(install_root)),
        &sizes,
    );
    let mut jobs = Vec::new();
    let mut links = Vec::new();
    let mut dirs = Vec::new();

    for (path, file) in &manifest.files {
        let target = safe_destination(install_root, path)
            .ok_or_else(|| JavaInstallError::UnsafePath(path.clone()))?;
        if local
            .get(path.as_str())
            .is_some_and(|existing| unchanged(existing, file))
        {
            continue;
        }
        if file.is_directory() {
            dirs.push(target);
        } else if file.is_link() {
            links.push((target, file.target.clone().unwrap_or_default()));
        } else if file.is_file() {
            let job =
                job_for(&target, file).ok_or_else(|| JavaInstallError::NoBody(path.clone()))?;
            jobs.push(job);
        } else {
            tracing::warn!(
                "ignoring {path}: unknown runtime entry kind {:?}",
                file.kind
            );
        }
    }

    for dir in dirs {
        std::fs::create_dir_all(dir)?;
    }
    let outcome = jobs::run(jobs, CONCURRENCY, on_progress).await?;
    // A link is copied on a platform without symlinks, so its target has to be
    // on disk first.
    let links_written = !links.is_empty();
    for (path, target) in links {
        create_link(install_root, &path, &target)?;
    }
    let permissions_changed = set_executables(install_root, manifest)?;
    let untouched = outcome.files == 0 && !links_written && !permissions_changed;
    if !untouched {
        write_cache(install_root, manifest)?;
    }
    Ok(JavaOutcome {
        files: outcome.files,
        bytes: outcome.bytes,
    })
}

/// Picks the compressed body when offered. The uncompressed digest is required,
/// so an entry carrying only a compressed body is unusable.
fn job_for(path: &Path, file: &RuntimeFile) -> Option<Job> {
    let downloads = file.downloads.as_ref()?;
    let raw = downloads.raw.as_ref()?;
    let (url, object) = match &downloads.lzma {
        Some(lzma) => (
            lzma.url.clone(),
            Object::compressed(&lzma.sha1, lzma.size, &raw.sha1),
        ),
        None => (raw.url.clone(), Object::raw(&raw.sha1, raw.size)),
    };
    Some(Job {
        url,
        path: path.to_path_buf(),
        object,
    })
}

/// Whether the local entry matches the manifest entry.
fn unchanged(local: &Local, file: &RuntimeFile) -> bool {
    match (local, file.is_link()) {
        (Local::Link { target }, true) => file.target.as_deref() == Some(target.as_str()),
        (Local::File { sha1, executable }, false) => {
            // The installed file is the decoded content, so its digest is the
            // one the uncompressed body declares.
            let expected = file
                .downloads
                .as_ref()
                .and_then(|downloads| downloads.raw.as_ref());
            expected.is_some_and(|info| info.sha1.eq_ignore_ascii_case(sha1))
                && executable_matches(*executable, file.executable)
        }
        _ => false,
    }
}

/// Reads what is already installed, keyed by manifest path.
fn scan(
    install_root: &Path,
    cache: &Sha1Cache,
    sizes: &HashMap<&str, u64>,
) -> HashMap<String, Local> {
    let mut local = HashMap::new();
    for path in walk(install_root) {
        let Ok(relative) = path.strip_prefix(install_root) else {
            continue;
        };
        let Some(key) = unix_path(relative) else {
            continue;
        };
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            if let Ok(target) = std::fs::read_link(&path) {
                local.insert(
                    key,
                    Local::Link {
                        target: target.to_string_lossy().into_owned(),
                    },
                );
            }
        } else if metadata.is_file() {
            let cached = sizes
                .get(key.as_str())
                .and_then(|size| cache.get(&key, &metadata, *size))
                .map(str::to_owned);
            if let Some(sha1) = cached.or_else(|| hash_file(&path).ok()) {
                local.insert(
                    key,
                    Local::File {
                        sha1,
                        executable: is_executable(&metadata),
                    },
                );
            }
        }
    }
    local
}

fn walk(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.is_dir() && !metadata.file_type().is_symlink() {
                stack.push(path.clone());
            }
            found.push(path);
        }
    }
    found
}

fn hash_file(path: &Path) -> std::io::Result<String> {
    use sha1::{Digest as _, Sha1};
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha1::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = std::io::Read::read(&mut file, &mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

#[cfg(unix)]
fn is_executable(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    metadata.permissions().mode() & 0o111 != 0
}

/// Windows has no execute bit, so the attribute is always absent.
#[cfg(not(unix))]
fn is_executable(_metadata: &std::fs::Metadata) -> bool {
    false
}

/// Whether the execute bit still matches the manifest.
///
/// Windows has no execute bit, so the attribute never counts as changed there.
#[cfg(unix)]
fn executable_matches(local: bool, expected: bool) -> bool {
    local == expected
}

#[cfg(not(unix))]
fn executable_matches(_local: bool, _expected: bool) -> bool {
    true
}

/// Sets the execute bit on every executable entry, reporting whether any
/// permission actually changed.
#[cfg(unix)]
fn set_executables(install_root: &Path, manifest: &RuntimeManifest) -> std::io::Result<bool> {
    use std::os::unix::fs::PermissionsExt as _;
    let mut changed = false;
    for (path, file) in &manifest.files {
        if !file.is_file() || !file.executable {
            continue;
        }
        let Some(target) = safe_destination(install_root, path) else {
            continue;
        };
        let Ok(metadata) = std::fs::metadata(&target) else {
            continue;
        };
        let mode = metadata.permissions().mode();
        if mode & 0o111 == 0 {
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode | 0o555))?;
            changed = true;
        }
    }
    Ok(changed)
}

/// Windows has no execute bit, so nothing is ever changed.
#[cfg(not(unix))]
#[allow(clippy::unnecessary_wraps)]
fn set_executables(_install_root: &Path, _manifest: &RuntimeManifest) -> std::io::Result<bool> {
    Ok(false)
}

/// Replaces `path` with a symlink to `target`, keeping the target relative.
fn create_link(root: &Path, path: &Path, target: &str) -> std::io::Result<()> {
    if !target_stays_inside(root, path, target) {
        return Err(std::io::Error::other(format!(
            "unsafe link target: {target}"
        )));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    clear_path(path)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, path)
    }
    #[cfg(not(unix))]
    {
        let source = path
            .parent()
            .map_or_else(|| PathBuf::from(target), |parent| parent.join(target));
        std::fs::copy(source, path).map(|_| ())
    }
}

/// Removes a stale entry left at a path that is now a link.
///
/// Only a link or file is removed; a directory is not, because it may hold
/// entries this install did not create.
fn clear_path(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => Ok(()),
        Ok(_) => std::fs::remove_file(path),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Whether `target`, resolved against the link's parent, stays inside `root`.
fn target_stays_inside(root: &Path, path: &Path, target: &str) -> bool {
    // A relative target is what the manifest carries; an absolute one would
    // step outside the tree by definition.
    if Path::new(target).is_absolute() {
        return false;
    }
    let Some(parent) = path.parent() else {
        return false;
    };
    resolve(&parent.join(target)).starts_with(resolve(root))
}

/// Resolves `.` and `..` without touching the disk.
fn resolve(path: &Path) -> PathBuf {
    let mut parts: Vec<Component> = Vec::new();
    for component in path.components() {
        match component {
            // A prefix replaces whatever came before it.
            Component::Prefix(_) => {
                parts.clear();
                parts.push(component);
            }
            // A root keeps the prefix it belongs to and drops the rest. The
            // separator stays, or the rebuilt path would be drive-relative.
            Component::RootDir => {
                let keep = usize::from(matches!(parts.first(), Some(Component::Prefix(_))));
                parts.truncate(keep);
                parts.push(component);
            }
            Component::Normal(_) => parts.push(component),
            Component::CurDir => {}
            // A root has nothing above it, so `..` stops there.
            Component::ParentDir => {
                if let Some(Component::Normal(_)) = parts.last() {
                    parts.pop();
                }
            }
        }
    }
    let mut resolved = PathBuf::new();
    for part in &parts {
        resolved.push(part.as_os_str());
    }
    resolved
}

/// Rejects absolute paths and `..`, keeping every write inside the root.
fn safe_destination(base: &Path, entry: &str) -> Option<PathBuf> {
    let relative = Path::new(entry);
    if relative.is_absolute() {
        return None;
    }
    if !relative
        .components()
        .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    Some(base.join(relative))
}

/// Path of an entry relative to the root, using `/` separators.
fn unix_path(path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// Path of the digest cache kept beside an installed runtime.
fn cache_path(install_root: &Path) -> PathBuf {
    let name = install_root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    install_root
        .parent()
        .unwrap_or(install_root)
        .join(format!("{name}.sha1"))
}

/// Modification time in whole microseconds.
fn mtime_micros(metadata: &std::fs::Metadata) -> Option<u64> {
    let since = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(since.as_micros()).ok()
}

/// Records the digest and modification time of every installed file.
fn write_cache(install_root: &Path, manifest: &RuntimeManifest) -> std::io::Result<()> {
    use std::fmt::Write as _;
    let mut text = String::new();
    for path in manifest.files.keys() {
        let Some(target) = safe_destination(install_root, path) else {
            continue;
        };
        let Ok(metadata) = std::fs::symlink_metadata(&target) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let (Some(sha1), Some(micros)) = (hash_file(&target).ok(), mtime_micros(&metadata)) else {
            continue;
        };
        let _ = writeln!(text, "{path} /#// {sha1} {micros}");
    }
    std::fs::write(cache_path(install_root), text)
}

/// Digest cache kept beside an installed runtime.
#[derive(Debug, Default)]
pub(crate) struct Sha1Cache {
    /// Digest and timestamp per path.
    entries: HashMap<String, (String, u64)>,
}

impl Sha1Cache {
    /// Reads a cache file; a missing or unreadable one is simply empty.
    pub(crate) fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let mut entries = HashMap::new();
        for line in text.lines() {
            let mut parts = line.split(" /#// ");
            let (Some(relative), Some(rest)) = (parts.next(), parts.next()) else {
                continue;
            };
            let mut fields = rest.split(' ');
            let (Some(sha1), Some(micros)) = (fields.next(), fields.next()) else {
                continue;
            };
            let Ok(micros) = micros.parse::<u64>() else {
                continue;
            };
            entries.insert(relative.to_owned(), (sha1.to_owned(), micros));
        }
        Self { entries }
    }

    /// The cached digest, when the timestamp and size still match.
    pub(crate) fn get(
        &self,
        relative: &str,
        metadata: &std::fs::Metadata,
        size: u64,
    ) -> Option<&str> {
        let (sha1, micros) = self.entries.get(relative)?;
        if mtime_micros(metadata)? != *micros || metadata.len() != size {
            return None;
        }
        Some(sha1.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_entry(sha1: &str, executable: bool) -> RuntimeFile {
        RuntimeFile {
            kind: "file".to_owned(),
            downloads: Some(crate::models::java_runtime::RuntimeDownloads {
                raw: Some(crate::models::minecraft::DownloadInfo {
                    sha1: sha1.to_owned(),
                    size: 1,
                    url: "https://example".to_owned(),
                }),
                lzma: None,
            }),
            executable,
            target: None,
        }
    }

    #[test]
    fn absolute_and_parent_paths_are_refused() {
        let base = Path::new("/rt");
        assert!(safe_destination(base, "/etc/passwd").is_none());
        assert!(safe_destination(base, "../out").is_none());
        assert!(safe_destination(base, "a/../../b").is_none());
        assert_eq!(
            safe_destination(base, "bin/java"),
            Some(Path::new("/rt/bin/java").to_path_buf())
        );
    }

    #[test]
    fn a_stale_entry_is_cleared_before_a_link_replaces_it() {
        let root = std::env::temp_dir().join(format!("cation-clear-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let file = root.join("f");
        std::fs::write(&file, b"old").unwrap();
        clear_path(&file).unwrap();
        assert!(!file.exists(), "a file in the way is removed");

        // A directory is left alone: it may hold entries of its own.
        let dir = root.join("d");
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        clear_path(&dir).unwrap();
        assert!(dir.join("inner").is_dir(), "a directory is kept");

        clear_path(&root.join("absent")).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_link_target_must_stay_under_the_install_root() {
        let root = Path::new("/mc/runtime/jre/linux/jre");
        let link = Path::new("/mc/runtime/jre/linux/jre/legal/a/copy.txt");
        // Within the tree, at any depth.
        assert!(target_stays_inside(root, link, "../../shared.txt"));
        assert!(target_stays_inside(root, link, "../../legal/other.txt"));
        // Climbing above the install root is refused, even though the result
        // is still a valid path on disk.
        assert!(!target_stays_inside(root, link, "../../../../../../tmp"));
        assert!(!target_stays_inside(root, link, "../../../../.."));
        // An absolute target is never inside.
        assert!(!target_stays_inside(root, link, "/etc/passwd"));
    }

    #[test]
    fn resolve_drops_dots_and_stops_at_the_root() {
        assert_eq!(resolve(Path::new("/a/b/../c")), Path::new("/a/c"));
        assert_eq!(resolve(Path::new("/a/./b")), Path::new("/a/b"));
        assert_eq!(resolve(Path::new("/a/../..")), Path::new("/"));
        assert_eq!(resolve(Path::new("/a/b/c/../../d")), Path::new("/a/d"));
    }

    /// A drive letter is the root marker on Windows, so a path cannot climb
    /// above it. Only this platform produces the prefix component.
    #[test]
    #[cfg(windows)]
    fn a_drive_letter_roots_the_path() {
        assert_eq!(
            resolve(Path::new(r"C:\a\b\..\c")),
            Path::new(r"C:\a\c"),
            "the drive survives a root component"
        );
        assert_eq!(resolve(Path::new(r"C:\a\..\..")), Path::new(r"C:\"));

        let root = Path::new(r"C:\mc\runtime\jre\linux\jre");
        let link = Path::new(r"C:\mc\runtime\jre\linux\jre\legal\a\copy.txt");
        assert!(target_stays_inside(root, link, "../../shared.txt"));
        assert!(!target_stays_inside(root, link, "../../../../../../tmp"));
        assert!(!target_stays_inside(root, link, r"\etc\passwd"));
        // Another drive is never inside, however the segments line up.
        assert!(!target_stays_inside(
            Path::new(r"D:\mc\runtime\jre\linux\jre"),
            link,
            "../../shared.txt"
        ));
    }

    #[test]
    fn a_link_target_is_judged_against_its_own_root() {
        // The same target is fine under one root and escapes another.
        let link = Path::new("/a/b/legal/c.txt");
        assert!(target_stays_inside(Path::new("/a/b"), link, "../d.txt"));
        assert!(target_stays_inside(Path::new("/a"), link, "../d.txt"));
        assert!(!target_stays_inside(
            Path::new("/a/b/legal"),
            link,
            "../d.txt"
        ));
    }

    #[test]
    fn unchanged_compares_digest_and_executable() {
        let local = Local::File {
            sha1: "abc".to_owned(),
            executable: true,
        };
        assert!(unchanged(&local, &file_entry("abc", true)));
        assert!(!unchanged(&local, &file_entry("def", true)));
        // Case is not significant in a hex digest.
        assert!(unchanged(&local, &file_entry("ABC", true)));
        // The execute bit only counts on a host that has it.
        assert_eq!(
            !unchanged(&local, &file_entry("abc", false)),
            cfg!(unix),
            "only a host with the bit treats it as a change"
        );
    }

    #[test]
    fn a_link_only_matches_its_own_target() {
        let local = Local::Link {
            target: "../a.md".to_owned(),
        };
        let mut link = RuntimeFile {
            kind: "link".to_owned(),
            ..Default::default()
        };
        link.target = Some("../a.md".to_owned());
        assert!(unchanged(&local, &link));
        link.target = Some("../b.md".to_owned());
        assert!(!unchanged(&local, &link));
    }

    #[test]
    fn a_preferred_body_decodes_to_the_raw_digest() {
        let root = std::env::temp_dir().join(format!("cation-jobin-{}", std::process::id()));
        let file = RuntimeFile {
            kind: "file".to_owned(),
            downloads: Some(crate::models::java_runtime::RuntimeDownloads {
                raw: Some(crate::models::minecraft::DownloadInfo {
                    sha1: "rawdigest".to_owned(),
                    size: 100,
                    url: "https://example/raw".to_owned(),
                }),
                lzma: Some(crate::models::minecraft::DownloadInfo {
                    sha1: "lzmadigest".to_owned(),
                    size: 60,
                    url: "https://example/lzma".to_owned(),
                }),
            }),
            executable: false,
            target: None,
        };
        let job = job_for(&root.join("a"), &file).unwrap();
        assert_eq!(job.url, "https://example/lzma");
        assert_eq!(job.object.sha1, "lzmadigest");
        assert_eq!(job.object.size, 60);
        assert_eq!(job.object.decoded_sha1.as_deref(), Some("rawdigest"));
    }

    #[test]
    fn a_file_without_lzma_uses_raw() {
        let file = file_entry("rawdigest", false);
        let job = job_for(Path::new("/rt/a"), &file).unwrap();
        assert_eq!(job.url, "https://example");
        assert!(job.object.decoded_sha1.is_none());
    }

    #[test]
    fn the_cache_only_answers_for_untouched_files() {
        let root = std::env::temp_dir().join(format!("cation-cache-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("f");
        std::fs::write(&path, b"x").unwrap();
        let metadata = std::fs::symlink_metadata(&path).unwrap();
        let micros = mtime_micros(&metadata).unwrap();

        let cache_path = root.join("cache.sha1");
        std::fs::write(
            &cache_path,
            format!("f /#// abcdef {micros}\nother /#// 123 1\n"),
        )
        .unwrap();
        let cache = Sha1Cache::load(&cache_path);
        assert_eq!(cache.get("f", &metadata, 1), Some("abcdef"));
        assert_eq!(cache.get("f", &metadata, 2), None, "size does not match");
        assert_eq!(
            cache.get("other", &metadata, 1),
            None,
            "mtime does not match"
        );
        assert_eq!(cache.get("missing", &metadata, 1), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
