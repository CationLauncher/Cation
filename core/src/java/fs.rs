//! Filesystem helpers shared by the two install paths.

use std::io;
use std::path::{Component, Path, PathBuf};

/// Resolves `entry` below `base`, refusing absolute paths and `..`.
pub fn join_below(base: &Path, entry: &Path) -> Option<PathBuf> {
    if entry.as_os_str().is_empty() || entry.is_absolute() {
        return None;
    }
    entry
        .components()
        .all(|component| matches!(component, Component::Normal(_)))
        .then(|| base.join(entry))
}

/// Whether `target`, read from the link at `link`, stays inside the tree.
pub fn stays_inside(link: &Path, target: &Path) -> bool {
    if target.is_absolute() {
        return false;
    }
    let mut depth = link.components().count().saturating_sub(1);
    for component in target.components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    true
}

/// Points `link` at `target`.
///
/// Windows cannot create symlinks without a privilege, so the target is copied.
pub fn symlink(target: &Path, link: &Path) -> io::Result<()> {
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent)?;
    }
    replace(link)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(not(unix))]
    {
        let source = link
            .parent()
            .map_or_else(|| target.to_path_buf(), |parent| parent.join(target));
        std::fs::copy(source, link).map(|_| ())
    }
}

/// Hard links `link` to `source`, falling back to a copy.
pub fn hard_link(source: &Path, link: &Path) -> io::Result<()> {
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent)?;
    }
    replace(link)?;
    match std::fs::hard_link(source, link) {
        Ok(()) => Ok(()),
        // Different volumes cannot share an inode.
        Err(_) => std::fs::copy(source, link).map(|_| ()),
    }
}

/// Removes a stale entry, leaving a directory alone in case it holds entries
/// this install did not create.
pub fn replace(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => Ok(()),
        Ok(_) => std::fs::remove_file(path),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Every path below `root`, without following links.
pub fn walk(root: &Path) -> Vec<PathBuf> {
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

/// Path of `path` relative to `root`, using `/` separators.
pub fn relative(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_and_parent_entries_are_refused() {
        let base = Path::new("/rt");
        assert!(join_below(base, Path::new("bin/java")).is_some());
        assert!(join_below(base, Path::new("../escape")).is_none());
        assert!(join_below(base, Path::new("/abs")).is_none());
    }

    #[test]
    fn a_relative_link_below_the_root_is_allowed() {
        // What Zulu ships: `legal/<module>/X -> ../java.base/X`.
        assert!(stays_inside(
            Path::new("legal/java.sql.rowset/LICENSE"),
            Path::new("../java.base/LICENSE")
        ));
    }

    #[test]
    fn a_link_climbing_out_of_the_root_is_refused() {
        assert!(!stays_inside(
            Path::new("legal/LICENSE"),
            Path::new("../../etc/passwd")
        ));
        assert!(!stays_inside(Path::new("LICENSE"), Path::new("../outside")));
    }

    #[test]
    fn a_stale_entry_is_cleared_before_a_link_replaces_it() {
        let root = std::env::temp_dir().join(format!("cation-clear-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let file = root.join("f");
        std::fs::write(&file, b"old").unwrap();
        replace(&file).unwrap();
        assert!(!file.exists(), "a file in the way is removed");

        // A directory is left alone: it may hold entries of its own.
        let dir = root.join("d");
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        replace(&dir).unwrap();
        assert!(dir.join("inner").is_dir(), "a directory is kept");

        replace(&root.join("absent")).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_absolute_link_is_refused() {
        assert!(!stays_inside(
            Path::new("legal/X"),
            Path::new("/etc/passwd")
        ));
    }
}
