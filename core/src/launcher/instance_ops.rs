//! Instance rename and delete.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use thiserror::Error;

const MAX_NAME_LEN: usize = 128;

#[derive(Debug, Error)]
pub enum RenameError {
    #[error("instance name is empty")]
    EmptyName,
    #[error("instance name contains invalid characters")]
    InvalidChars,
    #[error("an instance with this name already exists")]
    AlreadyExists,
    #[error("instance directory not found: {0}")]
    SourceMissing(PathBuf),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("failed to parse version json: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Error)]
pub enum DeleteError {
    #[error("instance directory not found: {0}")]
    SourceMissing(PathBuf),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("recycle bin error: {0}")]
    Trash(#[from] trash::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteTarget {
    RecycleBin,
    Permanent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameOutcome {
    pub changed_files: Vec<PathBuf>,
}

/// Checks a proposed instance name.
pub fn validate_name(root: &Path, from: &str, to: &str) -> Result<(), RenameError> {
    let to = to.trim();
    if to.is_empty() {
        return Err(RenameError::EmptyName);
    }
    if to.len() > MAX_NAME_LEN
        || to == "."
        || to == ".."
        || to.contains('/')
        || to.contains('\\')
        || to.chars().any(char::is_control)
    {
        return Err(RenameError::InvalidChars);
    }
    if to.eq_ignore_ascii_case(from) {
        return Ok(());
    }
    if root.join("versions").join(to).exists() {
        return Err(RenameError::AlreadyExists);
    }
    Ok(())
}

/// Whether two paths refer to the same directory entry.
fn same_object(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let (Ok(a), Ok(b)) = (a.metadata(), b.metadata()) else {
            return false;
        };
        a.volume_serial_number() == b.volume_serial_number() && a.file_index() == b.file_index()
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::MetadataExt;
        let (Ok(a), Ok(b)) = (a.metadata(), b.metadata()) else {
            return false;
        };
        a.dev() == b.dev() && a.ino() == b.ino()
    }
}

/// A unique temporary name in the same parent directory.
fn temp_name(parent: &Path, name: &str) -> PathBuf {
    let mut stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    loop {
        let candidate = parent.join(format!(".{name}.rename-{stamp}.tmp"));
        if !candidate.exists() {
            return candidate;
        }
        stamp += 1;
    }
}

/// Renames through a temporary name so case-only changes work on every platform.
fn two_step_rename(src: &Path, dst: &Path) -> io::Result<()> {
    let parent = src.parent().unwrap_or(Path::new("."));
    let temp = temp_name(
        parent,
        &src.file_name().unwrap_or_default().to_string_lossy(),
    );
    std::fs::rename(src, &temp)?;
    if let Err(err) = std::fs::rename(&temp, dst) {
        let _ = std::fs::rename(&temp, src);
        return Err(err);
    }
    let actual = std::fs::read_dir(parent)?
        .flatten()
        .any(|entry| entry.path() == dst);
    if !actual {
        return Err(io::Error::other("rename did not take effect"));
    }
    Ok(())
}

fn rename_file(dir: &Path, from: &str, to: &str, ext: &str) -> io::Result<Option<PathBuf>> {
    let src = dir.join(format!("{from}.{ext}"));
    if !src.exists() {
        return Ok(None);
    }
    let dst = dir.join(format!("{to}.{ext}"));
    two_step_rename(&src, &dst)?;
    Ok(Some(dst))
}

/// Renames an instance directory and keeps its version files in sync.
pub fn rename_instance(root: &Path, from: &str, to: &str) -> Result<RenameOutcome, RenameError> {
    let to = to.trim();
    validate_name(root, from, to)?;
    let versions = root.join("versions");
    let src = versions.join(from);
    let dst = versions.join(to);
    if !src.is_dir() {
        return Err(RenameError::SourceMissing(src));
    }
    if !to.eq_ignore_ascii_case(from) && dst.exists() && !same_object(&src, &dst) {
        return Err(RenameError::AlreadyExists);
    }

    two_step_rename(&src, &dst)?;
    let mut changed = vec![dst.clone()];
    let mut files = Vec::new();

    let result = (|| -> Result<(), RenameError> {
        for ext in ["json", "jar"] {
            if let Some(path) = rename_file(&dst, from, to, ext)? {
                files.push(path);
            }
        }
        let old_natives = dst.join(format!("{from}-natives"));
        if old_natives.is_dir() {
            let new_natives = dst.join(format!("{to}-natives"));
            two_step_rename(&old_natives, &new_natives)?;
            files.push(new_natives);
        }
        write_json_id(&dst, to)?;
        Ok(())
    })();

    match result {
        Ok(()) => {
            changed.extend(files);
            Ok(RenameOutcome {
                changed_files: changed,
            })
        }
        Err(err) => {
            for (from_path, to_path) in rollback_pairs(&dst, from, &files) {
                let _ = two_step_rename(&to_path, &from_path);
            }
            let _ = two_step_rename(&dst, &src);
            Err(err)
        }
    }
}

fn rollback_pairs(dir: &Path, from: &str, files: &[PathBuf]) -> Vec<(PathBuf, PathBuf)> {
    let mut pairs = Vec::new();
    for path in files {
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        let original = if file.ends_with("-natives") {
            format!("{from}-natives")
        } else {
            let ext = path.extension().unwrap_or_default().to_string_lossy();
            format!("{from}.{ext}")
        };
        pairs.push((dir.join(original), path.clone()));
    }
    pairs.reverse();
    pairs
}

/// Writes the directory name into the version JSON's top-level `id` field.
fn write_json_id(dir: &Path, name: &str) -> Result<(), RenameError> {
    let path = dir.join(format!("{name}.json"));
    if !path.is_file() {
        return Ok(());
    }
    let bytes = std::fs::read(&path)?;
    let mut json: Value = serde_json::from_slice(&bytes)?;
    json["id"] = Value::String(name.to_owned());
    let tmp = dir.join(format!("{name}.json.tmp"));
    std::fs::write(&tmp, serde_json::to_vec(&json)?)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// Deletes an instance directory to the system recycle bin or permanently.
pub fn delete_instance(root: &Path, name: &str, target: DeleteTarget) -> Result<(), DeleteError> {
    let path = root.join("versions").join(name);
    if !path.is_dir() {
        return Err(DeleteError::SourceMissing(path));
    }
    match target {
        DeleteTarget::RecycleBin => trash::delete(&path)?,
        DeleteTarget::Permanent => std::fs::remove_dir_all(&path)?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("cation-ops-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    fn make_instance(root: &Path, name: &str) {
        let dir = root.join("versions").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(format!("{name}.json")),
            r#"{"id":"old","mainClass":"Main"}"#,
        )
        .unwrap();
        std::fs::write(dir.join(format!("{name}.jar")), b"jar").unwrap();
    }

    #[test]
    fn renames_files_and_updates_json_id() {
        let root = setup("rename");
        make_instance(&root, "Old");
        let outcome = rename_instance(&root, "Old", "New").unwrap();
        assert!(root.join("versions/New/New.json").is_file());
        assert!(root.join("versions/New/New.jar").is_file());
        let json: Value =
            serde_json::from_slice(&std::fs::read(root.join("versions/New/New.json")).unwrap())
                .unwrap();
        assert_eq!(json["id"], "New");
        assert_eq!(json["mainClass"], "Main");
        assert_eq!(outcome.changed_files.len(), 3);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn renames_only_case() {
        let root = setup("case");
        make_instance(&root, "Foo");
        rename_instance(&root, "Foo", "foo").unwrap();
        let dir = root.join("versions");
        assert!(dir.join("foo/foo.json").is_file());
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().any(|n| n == "foo"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn rejects_an_existing_name() {
        let root = setup("exists");
        make_instance(&root, "A");
        make_instance(&root, "B");
        assert!(matches!(
            rename_instance(&root, "A", "B"),
            Err(RenameError::AlreadyExists)
        ));
        assert!(root.join("versions/A/A.json").is_file());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn rejects_invalid_names() {
        let root = setup("invalid");
        for name in ["", "a/b", ".."] {
            assert!(validate_name(&root, "A", name).is_err());
        }
    }

    #[test]
    fn delete_requires_an_existing_directory() {
        let root = setup("missing");
        assert!(matches!(
            delete_instance(&root, "none", DeleteTarget::Permanent),
            Err(DeleteError::SourceMissing(_))
        ));
    }

    #[test]
    fn permanent_delete_keeps_shared_directories() {
        let root = setup("delete");
        make_instance(&root, "Gone");
        std::fs::create_dir_all(root.join("libraries")).unwrap();
        delete_instance(&root, "Gone", DeleteTarget::Permanent).unwrap();
        assert!(!root.join("versions/Gone").exists());
        assert!(root.join("libraries").is_dir());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
