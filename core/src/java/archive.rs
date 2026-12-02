//! Unpacking a runtime published as one `.tar.gz` or `.zip`.

use std::io;
use std::path::{Component, Path, PathBuf};

use crate::java::fs;
use crate::launcher::HostInfo;
use crate::net::{ApiError, Result};

/// Archive format, which decides how the install unpacks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    TarGz,
    Zip,
}

impl Format {
    /// What Zulu publishes for this host.
    ///
    /// Windows `tar.gz` only covers Java 16 and 17, so its zip is the one that
    /// is always there.
    pub fn zulu(host: &HostInfo) -> Self {
        if host.os_name == "windows" {
            Self::Zip
        } else {
            Self::TarGz
        }
    }

    /// The `archive_type` this format is called in a Foojay query.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TarGz => "tar.gz",
            Self::Zip => "zip",
        }
    }
}

/// Unpacks `archive` into `destination`, dropping its single wrapper directory.
///
/// The tree is kept as published: a macOS build nests the JVM in
/// `Contents/Home`, other builds put `bin` at the root.
pub async fn extract(archive: &Path, format: Format, destination: &Path) -> Result<()> {
    let archive = archive.to_path_buf();
    let destination = destination.to_path_buf();
    smol::unblock(move || -> Result<()> {
        match format {
            Format::TarGz => extract_tar_gz(&archive, &destination)?,
            Format::Zip => extract_zip(&archive, &destination)?,
        }
        if home(&destination).is_none() {
            return Err(ApiError::Other(
                "the archive holds no Java runtime".to_owned(),
            ));
        }
        Ok(())
    })
    .await
}

/// Directory holding `bin/java`, wherever the publisher put it.
pub fn home(root: &Path) -> Option<PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if dir.join("bin").join("java").is_file() || dir.join("bin").join("java.exe").is_file() {
            return Some(dir);
        }
        let entries = std::fs::read_dir(&dir).ok()?;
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

fn extract_tar_gz(archive: &Path, destination: &Path) -> io::Result<()> {
    let file = std::fs::File::open(archive)?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut tar = tar::Archive::new(decoder);
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let Some(relative) = strip_top_level(&path) else {
            continue;
        };
        let Some(target) = fs::join_below(destination, &relative) else {
            return Err(io::Error::other(format!(
                "unsafe archive entry: {}",
                path.display()
            )));
        };
        let entry_type = entry.header().entry_type();
        if entry_type.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            let link = entry.link_name()?.map(std::path::PathBuf::from);
            let Some(link) = link else {
                continue;
            };
            // The target is relative to the link's own directory and already
            // sits below the wrapper, so it is used as published.
            if !fs::stays_inside(&relative, &link) {
                return Err(io::Error::other(format!(
                    "unsafe link target: {}",
                    link.display()
                )));
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            if entry_type.is_hard_link() {
                fs::hard_link(&destination.join(&link), &target)?;
            } else {
                fs::symlink(&link, &target)?;
            }
            continue;
        }
        entry.unpack(&target)?;
    }
    Ok(())
}

fn extract_zip(archive: &Path, destination: &Path) -> io::Result<()> {
    let file = std::fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file)?;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index)?;
        let name = entry.name()?.into_owned();
        let path = Path::new(&name);
        let Some(relative) = strip_top_level(path) else {
            continue;
        };
        let Some(target) = fs::join_below(destination, &relative) else {
            return Err(io::Error::other(format!("unsafe archive entry: {name}")));
        };
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mode = entry.unix_mode();
        let mut out = std::fs::File::create(&target)?;
        std::io::copy(&mut entry, &mut out)?;
        set_executable_from_zip(&target, mode)?;
    }
    Ok(())
}

/// Drops the archive's single wrapper directory.
fn strip_top_level(path: &Path) -> Option<PathBuf> {
    let mut components = path.components().filter_map(|component| match component {
        Component::Normal(part) => Some(part),
        _ => None,
    });
    components.next()?;
    let rest: PathBuf = components.collect();
    (!rest.as_os_str().is_empty()).then_some(rest)
}

/// Applies the mode a zip entry records.
///
/// Windows has no execute bit, so the mode is ignored there.
#[cfg(unix)]
fn set_executable_from_zip(path: &Path, mode: Option<u32>) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let Some(mode) = mode else {
        return Ok(());
    };
    if mode & 0o111 == 0 {
        return Ok(());
    }
    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_mode(permissions.mode() | 0o555);
    std::fs::set_permissions(path, permissions)
}

#[cfg(not(unix))]
#[allow(clippy::unnecessary_wraps)]
fn set_executable_from_zip(_path: &Path, _mode: Option<u32>) -> io::Result<()> {
    Ok(())
}
