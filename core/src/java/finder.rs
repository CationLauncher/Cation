//! Java path discovery with deduplication.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub trait JavaFinder {
    fn find(&self) -> Vec<PathBuf>;
}

pub struct EnvJavaFinder;
pub struct MinecraftJavaFinder;
pub struct MacJavaFinder;
pub struct RegistryJavaFinder;

fn java_executable() -> &'static str {
    if cfg!(windows) { "java.exe" } else { "java" }
}

impl JavaFinder for EnvJavaFinder {
    fn find(&self) -> Vec<PathBuf> {
        let mut result = Vec::new();
        if let Ok(java_home) = std::env::var("JAVA_HOME") {
            let bin = Path::new(&java_home).join("bin");
            if bin.join(java_executable()).is_file() {
                result.push(bin);
            }
        }
        if let Some(paths) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&paths) {
                // /usr/bin/java on macOS is a stub loader.
                if cfg!(target_os = "macos") && dir == Path::new("/usr/bin") {
                    continue;
                }
                if dir.join(java_executable()).is_file() {
                    result.push(dir);
                }
            }
        }
        result
    }
}

impl JavaFinder for MinecraftJavaFinder {
    fn find(&self) -> Vec<PathBuf> {
        let runtime = if cfg!(windows) {
            dirs::data_local_dir().map(|p| {
                p.join("Packages/Microsoft.4297127D64EC6_8wekyb3d8bbwe/LocalCache/Local/runtime")
            })
        } else if cfg!(target_os = "macos") {
            dirs::data_local_dir().map(|p| p.join("minecraft/runtime"))
        } else {
            dirs::home_dir().map(|p| p.join(".minecraft/runtime"))
        };
        runtime.map(|p| find_bin_recurse(&p)).unwrap_or_default()
    }
}

impl JavaFinder for MacJavaFinder {
    fn find(&self) -> Vec<PathBuf> {
        if !cfg!(target_os = "macos") {
            return Vec::new();
        }
        let mut result = Vec::new();
        let mut roots = vec![PathBuf::from("/Library/Java/JavaVirtualMachines")];
        if let Some(home) = dirs::home_dir() {
            roots.push(home.join("Library/Java/JavaVirtualMachines"));
        }
        for root in roots {
            if let Ok(entries) = std::fs::read_dir(root) {
                for entry in entries.flatten() {
                    let bin = entry.path().join("Contents/Home/bin");
                    if bin.join(java_executable()).is_file() {
                        result.push(bin);
                    }
                }
            }
        }
        result
    }
}

impl JavaFinder for RegistryJavaFinder {
    fn find(&self) -> Vec<PathBuf> {
        #[cfg(windows)]
        {
            windows_registry_find()
        }
        #[cfg(not(windows))]
        {
            Vec::new()
        }
    }
}

#[cfg(windows)]
fn windows_registry_find() -> Vec<PathBuf> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let mut result = Vec::new();
    let roots = [
        (
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
        ),
        (
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
        ),
        (
            HKEY_CURRENT_USER,
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
        ),
        (
            HKEY_CURRENT_USER,
            "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
        ),
    ];
    for (hive, path) in roots {
        let Ok(key) = RegKey::predef(hive).open_subkey(path) else {
            continue;
        };
        for sub in key.enum_keys().flatten() {
            let Ok(subkey) = key.open_subkey(&sub) else {
                continue;
            };
            let Ok(name) = subkey.get_value::<String, _>("DisplayName") else {
                continue;
            };
            let Ok(location) = subkey.get_value::<String, _>("InstallLocation") else {
                continue;
            };
            if name.contains(" JDK ")
                || name.contains(" OpenJDK ")
                || name.contains(" JRE ")
                || name.starts_with("Java(TM) SE Development Kit")
                || name.starts_with("Java 8 Update ")
            {
                result.extend(find_bin_recurse(Path::new(&location)));
            }
        }
    }
    result
}

fn find_bin_recurse(root: &Path) -> Vec<PathBuf> {
    let mut result = Vec::new();
    recurse(root, &mut result);
    result
}

fn recurse(path: &Path, result: &mut Vec<PathBuf>) {
    let bin = path.join("bin");
    if bin.join(java_executable()).is_file() {
        result.push(bin);
        return;
    }
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            if entry.path().is_dir() {
                recurse(&entry.path(), result);
            }
        }
    }
}

/// Merges finder results and deduplicates resolved symlinks.
pub fn find_java_paths() -> Vec<PathBuf> {
    let finders: Vec<Box<dyn JavaFinder>> = vec![
        Box::new(EnvJavaFinder),
        Box::new(MinecraftJavaFinder),
        Box::new(MacJavaFinder),
        Box::new(RegistryJavaFinder),
    ];
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for finder in finders {
        for path in finder.find() {
            let canonical = std::fs::canonicalize(&path).unwrap_or(path);
            if seen.insert(canonical.clone()) {
                result.push(canonical);
            }
        }
    }
    result
}
