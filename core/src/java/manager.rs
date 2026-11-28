//! Java runtime discovery and version reading.
//!
//! Locates Java installations, then reads `os.arch`, `java.version`, and
//! `java.vendor` from `java -XshowSettings:properties -version`.

use std::path::Path;
use std::time::Duration;

use thiserror::Error;

use crate::java::finder::find_java_paths;
use crate::java::version::{JavaVersion, VersionError};

#[derive(Debug, Error)]
pub enum JavaError {
    #[error(transparent)]
    Version(#[from] VersionError),
    #[error("java process failed: {0}")]
    Process(#[from] std::io::Error),
    #[error("java probe timed out after {0:?}")]
    Timeout(Duration),
    #[error("cannot parse java properties from output")]
    MissingProperties,
}

pub const JAVA_EXECUTABLE: &str = if cfg!(windows) { "java.exe" } else { "java" };
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Detects all available Java runtimes, sorted by version descending.
///
/// Runs process startup on the blocking pool via `smol::unblock`.
pub async fn java_list() -> Vec<JavaVersion> {
    let paths = find_java_paths();
    let mut handles = Vec::new();
    for path in paths {
        handles.push(smol::unblock(move || probe_blocking(&path)));
    }
    let mut result = Vec::new();
    for handle in handles {
        match handle.await {
            Ok(version) => result.push(version),
            Err(err) => tracing::warn!("Java test failed: {err}"),
        }
    }
    result.sort_by(|a, b| b.version.cmp(&a.version));
    result
}

/// Synchronous variant for non-UI contexts.
pub fn java_list_blocking() -> Vec<JavaVersion> {
    let mut result: Vec<JavaVersion> = find_java_paths()
        .iter()
        .filter_map(|path| match probe_blocking(path) {
            Ok(version) => Some(version),
            Err(err) => {
                tracing::warn!("Java test failed: {err}");
                None
            }
        })
        .collect();
    result.sort_by(|a, b| b.version.cmp(&a.version));
    result
}

/// Runs `java -XshowSettings:properties -version` and parses JVM properties.
fn probe_blocking(java_bin: &Path) -> Result<JavaVersion, JavaError> {
    let executable = java_bin.join(JAVA_EXECUTABLE);
    let output = smol::block_on(async {
        let command = smol::process::Command::new(&executable)
            .args(["-XshowSettings:properties", "-version"])
            .output();
        futures_select(command).await
    })?;
    // `-XshowSettings` writes properties to stderr; stdout is included as well.
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    parse_properties(&text, java_bin)
}

/// Adds a timeout to a future.
async fn futures_select(
    command: impl std::future::Future<Output = std::io::Result<std::process::Output>>,
) -> Result<std::process::Output, JavaError> {
    use std::future::Future;
    let mut command = Box::pin(command);
    let mut timeout = Box::pin(smol::Timer::after(PROBE_TIMEOUT));
    std::future::poll_fn(|cx| {
        if let std::task::Poll::Ready(result) = command.as_mut().poll(cx) {
            return std::task::Poll::Ready(result.map_err(JavaError::Process));
        }
        if timeout.as_mut().poll(cx).is_ready() {
            return std::task::Poll::Ready(Err(JavaError::Timeout(PROBE_TIMEOUT)));
        }
        std::task::Poll::Pending
    })
    .await
}

/// Pure parser, testable without a JVM.
pub fn parse_properties(output: &str, java_bin: &Path) -> Result<JavaVersion, JavaError> {
    let mut arch = None;
    let mut version = None;
    let mut vendor = None;
    for line in output.lines() {
        let Some((key, value)) = line.trim().split_once('=') else {
            continue;
        };
        match key.trim() {
            "os.arch" => arch = Some(value.trim().to_owned()),
            "java.version" => version = Some(value.trim().to_owned()),
            "java.vendor" => vendor = Some(value.trim().to_owned()),
            _ => {}
        }
    }
    let (Some(version), Some(vendor), Some(arch)) = (version, vendor, arch) else {
        return Err(JavaError::MissingProperties);
    };
    Ok(JavaVersion::new(
        &version,
        java_bin.to_path_buf(),
        &vendor,
        &arch,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_java_properties_output() {
        let output = r#"Property settings:
    java.vendor = Oracle Corporation
    java.version = 21.0.1
    os.arch = aarch64
openjdk version "21.0.1" 2023-10-17
"#;
        let version = parse_properties(output, Path::new("/java/bin")).unwrap();
        assert_eq!(version.version_raw, "21.0.1");
        assert_eq!(version.vendor_raw, "Oracle Corporation");
        assert_eq!(version.arch_raw, "aarch64");
    }

    #[test]
    fn rejects_missing_properties() {
        let err = parse_properties("not a property dump", Path::new("")).unwrap_err();
        assert!(matches!(err, JavaError::MissingProperties));
    }
}

#[cfg(test)]
mod local_probe {
    use super::*;

    #[test]
    #[ignore = "requires a local JVM"]
    fn detects_real_java() {
        let list = java_list_blocking();
        eprintln!("detected {} Java runtimes", list.len());
        for java in &list {
            eprintln!("  {java}");
        }
        assert!(!list.is_empty(), "no Java runtime detected on this machine");
    }
}
