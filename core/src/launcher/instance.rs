//! Local game instance scanning and .minecraft path resolution.

use std::path::{Path, PathBuf};

use jiff::Timestamp;

use crate::models::minecraft::Client;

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

/// The version JSON of an instance, or `None` when it cannot be read as one.
fn version_document(dir: &Path, name: &str) -> Option<Client> {
    std::fs::read(dir.join(format!("{name}.json")))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

/// State of an instance directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceHealth {
    /// Both files are there and the JSON parses as a version document.
    Ok,
    /// One of `<name>.json` and `<name>.jar` is missing.
    MissingFiles,
    /// The JSON is there but cannot be read as a version document, which is
    /// what a launch reads it as.
    Unreadable,
}

/// One directory under `<mc>/versions/`, with what its files and version JSON
/// say about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceInfo {
    pub path: PathBuf,
    pub name: String,
    pub health: InstanceHealth,
    pub has_json: bool,
    pub has_jar: bool,
    /// `releaseTime`. A version assembled locally may not name one.
    pub released: Option<Timestamp>,
    /// Top-level `type`, empty when the JSON names none.
    pub kind: String,
}

/// Lists every directory under `<mc>/versions/`, including incomplete ones,
/// newest release first.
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
        // The document a launch reads decides whether this instance is readable.
        let document = version_document(&path, &name);
        let health = if !has_json || !has_jar {
            InstanceHealth::MissingFiles
        } else if document.is_none() {
            InstanceHealth::Unreadable
        } else {
            InstanceHealth::Ok
        };
        let document = document.unwrap_or_default();
        result.push(InstanceInfo {
            released: document.release_time,
            kind: document.kind,
            path,
            name,
            health,
            has_json,
            has_jar,
        });
    }
    sort_newest_first(&mut result);
    result
}

/// The instances worth offering a launch: both files present and a version
/// document this launcher can read.
///
/// Readable is not the same as launchable — a document can parse and still name
/// nothing to run — but a directory that fails here cannot be launched at all.
/// Everything else is still listed by [`list_instances`], which is where a broken
/// instance is named and explained.
pub fn discover_instances(root: &Path) -> Vec<InstanceInfo> {
    list_instances(root)
        .into_iter()
        .filter(|instance| instance.health == InstanceHealth::Ok)
        .collect()
}

/// Newest release first.
///
/// A version that names no date cannot be placed on that timeline, so it follows
/// the dated ones, by name.
fn sort_newest_first(rows: &mut [InstanceInfo]) {
    rows.sort_by(|a, b| {
        b.released
            .cmp(&a.released)
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Creates the game folders needed before the first launch.
pub fn ensure_work_dirs(instance: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(instance.join("server-resource-packs"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_instances_the_launcher_can_read_are_discovered() {
        let temp = std::env::temp_dir().join(format!("cation-discover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        let write = |name: &str, json: &str, jar: bool| {
            let dir = temp.join("versions").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{name}.json")), json).unwrap();
            if jar {
                std::fs::write(dir.join(format!("{name}.jar")), b"jar").unwrap();
            }
        };
        write("1.21", r#"{"type":"release"}"#, true);
        // No jar: a half-installed version.
        write("no-jar", "{}", false);
        // Both files, but the document a launch reads does not parse.
        write("unreadable", "not json", true);
        // A half-state left by a two-step rename.
        std::fs::create_dir_all(temp.join("versions/.Foo.rename-123.tmp")).unwrap();
        std::fs::write(
            temp.join("versions/.Foo.rename-123.tmp/.Foo.rename-123.tmp.json"),
            "{}",
        )
        .unwrap();

        let found = discover_instances(&temp);
        let names: Vec<&str> = found.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["1.21"], "only a launchable instance is offered");

        // Nothing is hidden from the tab that explains it.
        let listed = list_instances(&temp);
        let names: Vec<&str> = listed.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["1.21", "no-jar", "unreadable"]);

        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn newest_release_comes_first_and_undated_instances_follow() {
        let temp = std::env::temp_dir().join(format!("cation-order-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        let write = |name: &str, json: &str, jar: bool| {
            let dir = temp.join("versions").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{name}.json")), json).unwrap();
            if jar {
                std::fs::write(dir.join(format!("{name}.jar")), b"jar").unwrap();
            }
        };
        write(
            "1.20.1",
            r#"{"id":"1.20.1","type":"release","releaseTime":"2023-06-12T13:25:51+00:00"}"#,
            true,
        );
        write(
            "1.21",
            r#"{"id":"1.21","type":"release","releaseTime":"2024-06-13T10:00:00+00:00"}"#,
            true,
        );
        // Neither a date nor a type: an instance someone assembled by hand.
        write("custom", r#"{"id":"custom","mainClass":"Main"}"#, true);
        // Both files, but unreadable: discovered by nobody, listed by everyone.
        write("broken", "not json", true);

        let found = discover_instances(&temp);
        let names: Vec<&str> = found.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["1.21", "1.20.1", "custom"]);
        assert_eq!(found[0].released, "2024-06-13T10:00:00Z".parse().ok());
        assert_eq!(found[1].kind, "release");
        assert!(
            found[2].kind.is_empty(),
            "a document that names no type has none"
        );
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
        std::fs::write(
            complete.join("1.21.json"),
            r#"{"type":"release","releaseTime":"2024-06-13T10:00:00+00:00"}"#,
        )
        .unwrap();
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
        // The dated one leads; the undated ones follow, by name.
        let names: Vec<&str> = list.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["1.21", "bad", "no-jar"]);
        assert_eq!(by_name("bad").released, None);
        assert_eq!(by_name("bad").kind, "");

        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn two_versions_published_at_the_same_moment_are_ordered_by_name() {
        let temp = std::env::temp_dir().join(format!("cation-tie-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        let released = "2024-06-13T10:00:00+00:00";
        for name in ["b-modpack", "a-modpack"] {
            let dir = temp.join("versions").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join(format!("{name}.json")),
                format!(r#"{{"id":"{name}","type":"release","releaseTime":"{released}"}}"#),
            )
            .unwrap();
            std::fs::write(dir.join(format!("{name}.jar")), b"jar").unwrap();
        }

        // Two instances of one release share its date, so the name decides.
        let names: Vec<String> = discover_instances(&temp)
            .into_iter()
            .map(|instance| instance.name)
            .collect();
        assert_eq!(names, ["a-modpack", "b-modpack"]);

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
