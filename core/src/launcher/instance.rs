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
}
