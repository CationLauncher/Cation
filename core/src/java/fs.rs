//! Filesystem helpers shared by the two install paths.

use std::io;
use std::path::{Component, Path, PathBuf};

/// Resolves `entry` below `base`, refusing empty, absolute and `..` entries.
///
/// Every installer writes archive entries and manifest paths through here, so
/// the rule is stated once: a `Normal` component extends the path, `.` is kept
/// as written, and anything that could climb out of `base` is refused.
///
/// An empty entry has no components at all, so it is refused: joining it would
/// name `base` itself and a write would land on the directory. `.` is a path and
/// resolves to the same place, but it is what archives contain for their root,
/// so it is allowed and dropped by the join.
pub fn join_below(base: &Path, entry: &Path) -> Option<PathBuf> {
    if entry.as_os_str().is_empty() || entry.is_absolute() {
        return None;
    }
    entry
        .components()
        .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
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
    fn only_entries_that_stay_below_the_base_are_joined() {
        let base = Path::new("/rt");
        assert_eq!(
            join_below(base, Path::new("bin/java")),
            Some(Path::new("/rt/bin/java").to_path_buf())
        );
        // `.` is kept as written: joining it cannot leave the base.
        assert_eq!(
            join_below(base, Path::new("./bin/java")),
            Some(Path::new("/rt/./bin/java").to_path_buf())
        );
        // A bare `.` names the base itself. Archives carry it for their root
        // directory, so it is allowed; an empty entry has no components and is
        // not a path at all, which is why it is not.
        assert_eq!(
            join_below(base, Path::new(".")),
            Some(Path::new("/rt/.").to_path_buf())
        );
        for entry in ["", "..", "../escape", "a/../../b", "/abs"] {
            assert!(
                join_below(base, Path::new(entry)).is_none(),
                "{entry:?} must not resolve below the base"
            );
        }
    }

    /// A drive letter is a root marker on Windows, so such an entry names its
    /// own root and cannot be joined below anything.
    #[test]
    #[cfg(windows)]
    fn a_drive_letter_entry_is_refused() {
        let base = Path::new(r"C:\rt");
        assert!(join_below(base, Path::new("C:/abs")).is_none());
        assert!(join_below(base, Path::new(r"D:\outside")).is_none());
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
