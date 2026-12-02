//! Java runtimes installed under the game directory's `runtime` folder.

use std::io;
use std::path::{Path, PathBuf};

use crate::java::manager::JAVA_EXECUTABLE;

/// Directory managed runtimes are installed under.
pub fn runtime_root(game_dir: &Path) -> PathBuf {
    game_dir.join("runtime")
}

/// One runtime installed under the game directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedRuntime {
    /// Component name, e.g. `java-runtime-delta`.
    pub component: String,
    /// Mojang platform key, e.g. `mac-os-arm64`.
    pub platform: String,
    /// Directory the runtime was unpacked into.
    pub root: PathBuf,
}

/// The `bin` directory below `root`, when the runtime has one.
///
/// A macOS build nests the runtime in a bundle, so the executable is not
/// always directly below the install root; the tree is searched instead.
pub fn bin_dir(root: &Path) -> Option<PathBuf> {
    let direct = root.join("bin");
    if direct.join(JAVA_EXECUTABLE).is_file() {
        return Some(direct);
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let bin = dir.join("bin");
        if bin.join(JAVA_EXECUTABLE).is_file() {
            return Some(bin);
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if std::fs::symlink_metadata(&path)
                .is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
            {
                stack.push(path);
            }
        }
    }
    None
}

/// Every runtime installed under `root`.
pub fn list(root: &Path) -> Vec<ManagedRuntime> {
    let mut result = Vec::new();
    for component in subdirs(root) {
        let component_name = file_name(&component);
        for platform in subdirs(&component) {
            let install = platform.join(&component_name);
            if bin_dir(&install).is_none() {
                continue;
            }
            result.push(ManagedRuntime {
                component: component_name.clone(),
                platform: file_name(&platform),
                root: install,
            });
        }
    }
    result.sort_by(|a, b| {
        a.component
            .cmp(&b.component)
            .then_with(|| a.platform.cmp(&b.platform))
    });
    result
}

/// Key reported for a host Mojang publishes no runtime for.
pub const UNKNOWN_PLATFORM: &str = "unknown";

/// Platform key a runtime for this host installs under.
pub fn platform_for(host: &crate::launcher::HostInfo) -> String {
    crate::net::java_runtime::platforms(host.os_name, host.os_arch)
        .first()
        .unwrap_or(&UNKNOWN_PLATFORM)
        .to_string()
}

/// Whether `component` is already installed for `platform`.
pub fn is_installed(root: &Path, component: &str, platform: &str) -> bool {
    install_root(root, component, platform).is_some_and(|dir| bin_dir(&dir).is_some())
}

/// Removes an installed runtime together with its digest cache.
pub fn delete(root: &Path, component: &str, platform: &str) -> io::Result<()> {
    let dir = install_dir(root, component, platform)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unsafe runtime path"))?;
    if !dir.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("java runtime not found: {}", dir.display()),
        ));
    }
    std::fs::remove_dir_all(&dir)?;
    // The component folder holds nothing else once its last platform is gone.
    let _ = std::fs::remove_dir(root.join(component));
    Ok(())
}

/// Total size of a directory tree, not following links.
pub fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                return 0;
            };
            if meta.is_dir() && !meta.file_type().is_symlink() {
                dir_size(&path)
            } else {
                meta.len()
            }
        })
        .sum()
}

/// Directory one component is installed into.
///
/// The component name repeats below the platform, mirroring Mojang's layout.
/// Names that are not one segment are refused, so a caller cannot be pointed
/// outside `root`.
pub fn install_root(root: &Path, component: &str, platform: &str) -> Option<PathBuf> {
    install_dir(root, component, platform).map(|dir| dir.join(component))
}

/// `<root>/<component>/<platform>`, the folder holding one component's build.
fn install_dir(root: &Path, component: &str, platform: &str) -> Option<PathBuf> {
    if !plain(component) || !plain(platform) {
        return None;
    }
    Some(root.join(component).join(platform))
}

/// Whether `name` is a single path segment, so joining it cannot escape.
fn plain(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
}

fn subdirs(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            std::fs::symlink_metadata(path)
                .is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
        })
        .collect()
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_root_repeats_the_component() {
        let root = install_root(Path::new("/mc/runtime"), "jre-legacy", "mac-os-arm64");
        assert_eq!(
            root.as_deref(),
            Some(Path::new("/mc/runtime/jre-legacy/mac-os-arm64/jre-legacy"))
        );
    }

    fn setup(tag: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("cation-managed-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn install(root: &Path, component: &str, platform: &str) -> PathBuf {
        let dir = root
            .join(component)
            .join(platform)
            .join(component)
            .join("bin");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(JAVA_EXECUTABLE), b"java").unwrap();
        dir
    }

    #[test]
    fn lists_every_installed_component() {
        let root = setup("list");
        install(&root, "java-runtime-delta", "mac-os-arm64");
        install(&root, "jre-legacy", "mac-os");
        // A leftover directory without an executable is not a runtime.
        std::fs::create_dir_all(root.join("java-runtime-gamma/linux/java-runtime-gamma")).unwrap();

        let runtimes = list(&root);
        assert_eq!(runtimes.len(), 2);
        assert_eq!(runtimes[0].component, "java-runtime-delta");
        assert_eq!(runtimes[0].platform, "mac-os-arm64");
        assert_eq!(runtimes[1].component, "jre-legacy");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_macos_bundle_is_found_under_contents_home() {
        let root = setup("bundle");
        let bin = root.join(
            "java-runtime-delta/mac-os-arm64/java-runtime-delta/jre.bundle/Contents/Home/bin",
        );
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(JAVA_EXECUTABLE), b"java").unwrap();

        let runtimes = list(&root);
        assert_eq!(runtimes.len(), 1);
        assert_eq!(bin_dir(&runtimes[0].root), Some(bin));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn installation_is_checked_by_platform() {
        let root = setup("installed");
        install(&root, "java-runtime-delta", "mac-os-arm64");
        assert!(is_installed(&root, "java-runtime-delta", "mac-os-arm64"));
        assert!(!is_installed(&root, "java-runtime-delta", "mac-os"));
    }

    #[test]
    fn delete_removes_the_platform_folder_and_cache() {
        let root = setup("delete");
        let bin = install(&root, "java-runtime-delta", "mac-os-arm64");
        std::fs::write(
            bin.parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("java-runtime-delta.sha1"),
            b"cache",
        )
        .unwrap();
        delete(&root, "java-runtime-delta", "mac-os-arm64").unwrap();
        assert!(!root.join("java-runtime-delta").exists());
        assert!(matches!(
            delete(&root, "java-runtime-delta", "mac-os-arm64"),
            Err(err) if err.kind() == io::ErrorKind::NotFound
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delete_refuses_a_path_outside_the_root() {
        let root = setup("unsafe");
        assert!(delete(&root, "..", "mac-os").is_err());
        assert!(delete(&root, "java-runtime-delta", "../..").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn size_adds_up_files() {
        let root = setup("size");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(root.join("a/b"), b"1234").unwrap();
        std::fs::write(root.join("c"), b"12").unwrap();
        assert_eq!(dir_size(&root), 6);
        let _ = std::fs::remove_dir_all(&root);
    }
}
