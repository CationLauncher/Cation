//! Local game instance scanning and .minecraft path resolution.

use std::path::{Path, PathBuf};

/// Platform-specific default .minecraft path.
pub fn minecraft_path() -> PathBuf {
    if cfg!(target_os = "macos") {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("minecraft")
    } else if cfg!(windows) {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".minecraft")
    } else {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".minecraft")
    }
}

/// Whether `<mc>/versions/<id>/<id>.json` and `<id>.jar` both exist.
pub fn is_installed(root: &Path, id: &str) -> bool {
    let dir = root.join("versions").join(id);
    dir.join(format!("{id}.json")).is_file() && dir.join(format!("{id}.jar")).is_file()
}

/// Scans `<mc>/versions/*` directories containing both `<name>.json` and `<name>.jar`.
pub fn discover_instances(root: &Path) -> Vec<PathBuf> {
    let versions = root.join("versions");
    let Ok(entries) = std::fs::read_dir(&versions) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_dir() {
                return None;
            }
            let name = path.file_name()?.to_str()?;
            is_installed(root, name).then_some(path)
        })
        .collect()
}

/// State of an instance directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceHealth {
    Ok,
    MissingFiles,
    Unreadable,
}

/// One directory under `<mc>/versions/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceInfo {
    pub path: PathBuf,
    pub name: String,
    pub health: InstanceHealth,
    pub size: u64,
    pub has_json: bool,
    pub has_jar: bool,
}

/// Lists every directory under `<mc>/versions/`, including incomplete ones.
pub fn list_instances(root: &Path) -> Vec<InstanceInfo> {
    let versions = root.join("versions");
    let Ok(entries) = std::fs::read_dir(&versions) else {
        return Vec::new();
    };
    let mut result = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        // Half-state directories left by a two-step rename are not instances.
        if name.contains(".rename-")
            && Path::new(&name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("tmp"))
        {
            continue;
        }
        let has_json = path.join(format!("{name}.json")).is_file();
        let has_jar = path.join(format!("{name}.jar")).is_file();
        let health = if !has_json || !has_jar {
            InstanceHealth::MissingFiles
        } else if !is_json_valid(&path.join(format!("{name}.json"))) {
            InstanceHealth::Unreadable
        } else {
            InstanceHealth::Ok
        };
        result.push(InstanceInfo {
            size: instance_size(&path),
            path,
            name,
            health,
            has_json,
            has_jar,
        });
    }
    result.sort_by(|a, b| a.name.cmp(&b.name));
    result
}

/// Total size of a directory and everything under it.
pub fn instance_size(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                instance_size(&path)
            } else {
                entry.metadata().map_or(0, |meta| meta.len())
            }
        })
        .sum()
}

/// Creates the game folders needed before the first launch.
pub fn ensure_work_dirs(instance: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(instance.join("server-resource-packs"))
}

fn is_json_valid(path: &Path) -> bool {
    std::fs::read(path)
        .is_ok_and(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_versions_are_installed() {
        let temp = std::env::temp_dir().join(format!("cation-installed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        let complete = temp.join("versions/1.21");
        std::fs::create_dir_all(&complete).unwrap();
        std::fs::write(complete.join("1.21.json"), "{}").unwrap();
        assert!(
            !is_installed(&temp, "1.21"),
            "a missing jar is not an install"
        );
        std::fs::write(complete.join("1.21.jar"), "").unwrap();
        assert!(is_installed(&temp, "1.21"));
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn discovers_only_complete_instances() {
        let temp = std::env::temp_dir().join(format!("cation-discover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        let complete = temp.join("versions/1.21");
        let incomplete = temp.join("versions/broken");
        let _ = std::fs::create_dir_all(&complete);
        let _ = std::fs::create_dir_all(&incomplete);
        let _ = std::fs::write(complete.join("1.21.json"), "{}");
        let _ = std::fs::write(complete.join("1.21.jar"), "");
        let _ = std::fs::write(incomplete.join("broken.json"), "{}");

        let found = discover_instances(&temp);
        assert_eq!(found.len(), 1);
        assert!(found[0].ends_with("1.21"));
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn lists_all_directories_with_health() {
        let temp = std::env::temp_dir().join(format!("cation-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        let root = temp.join("versions");
        let complete = root.join("1.21");
        let missing = root.join("no-jar");
        let bad = root.join("bad");
        let temp_name = root.join(".Foo.rename-123.tmp");
        for dir in [&complete, &missing, &bad, &temp_name] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(complete.join("1.21.json"), "{}").unwrap();
        std::fs::write(complete.join("1.21.jar"), b"jar").unwrap();
        std::fs::write(missing.join("no-jar.json"), "{}").unwrap();
        std::fs::write(bad.join("bad.json"), "not json").unwrap();
        std::fs::write(bad.join("bad.jar"), b"jar").unwrap();

        let list = list_instances(&temp);
        assert_eq!(list.len(), 3, "rename leftovers are skipped");
        let by_name = |name: &str| list.iter().find(|i| i.name == name).unwrap();
        assert_eq!(by_name("1.21").health, InstanceHealth::Ok);
        assert_eq!(by_name("no-jar").health, InstanceHealth::MissingFiles);
        assert_eq!(by_name("bad").health, InstanceHealth::Unreadable);
        assert!(by_name("1.21").size >= 3);

        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn work_dirs_only_create_server_resource_packs() {
        let temp = std::env::temp_dir().join(format!("cation-workdirs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        ensure_work_dirs(&temp).unwrap();
        assert!(temp.join("server-resource-packs").is_dir());
        assert!(!temp.join("saves").exists());
        assert!(!temp.join("mods").exists());
        let _ = std::fs::remove_dir_all(&temp);
    }
}
