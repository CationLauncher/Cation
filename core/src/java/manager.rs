//! Java runtime discovery and version reading.
//!
//! Locates Java installations, then reads `os.arch`, `java.version`, and
//! `java.vendor` from `java -XshowSettings:properties -version`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use thiserror::Error;

use crate::java::finder::find_java_paths;
use crate::java::managed::{self, ManagedRuntime};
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

/// One JVM found on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JavaInstallation {
    pub version: JavaVersion,
    /// The runtime under the game directory this was found in, when it is one.
    pub managed: Option<ManagedRuntime>,
    /// Bytes the runtime takes on disk; zero for a system runtime.
    pub size: u64,
    /// Whether the runtime ships a compiler, making it a JDK rather than a JRE.
    pub jdk: bool,
}

impl JavaInstallation {
    /// Directory holding the `java` executable.
    pub fn java_bin(&self) -> &Path {
        &self.version.path
    }

    pub fn is_managed(&self) -> bool {
        self.managed.is_some()
    }

    /// Short label for the runtime kind.
    pub fn kind(&self) -> &'static str {
        if self.jdk { "JDK" } else { "JRE" }
    }

    /// Full name of the runtime kind.
    pub fn kind_name(&self) -> &'static str {
        if self.jdk {
            "Java Development Kit"
        } else {
            "Java Runtime Environment"
        }
    }
}

/// Name of the compiler that marks a JDK.
const COMPILER: &str = if cfg!(windows) { "javac.exe" } else { "javac" };

fn has_compiler(java_bin: &Path) -> bool {
    java_bin.join(COMPILER).is_file()
}

/// A managed runtime with the details detection needs.
struct ManagedEntry {
    runtime: ManagedRuntime,
    bin: PathBuf,
    size: u64,
}

/// What one detection found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JavaScan {
    /// Runtimes, newest first.
    pub installations: Vec<JavaInstallation>,
    /// Candidates that could not be probed.
    pub failed: usize,
}

impl JavaScan {
    /// Whether nothing was found and something went wrong looking.
    ///
    /// An empty scan with no failures means this machine has no JVM, which the
    /// user can act on; a scan that failed everywhere is not the same answer.
    pub fn is_unavailable(&self) -> bool {
        self.installations.is_empty() && self.failed > 0
    }
}

/// Detects every Java runtime, newest first.
///
/// Runs process startup on the blocking pool via `smol::unblock`.
pub async fn java_list(game_dir: &Path) -> JavaScan {
    let root = managed::runtime_root(game_dir);
    let managed = smol::unblock(move || scan_managed(&root)).await;
    // Finder walks whole install trees and the Windows registry, so it must
    // not run on the polling thread either.
    let system = smol::unblock(find_java_paths).await;
    let paths = merge_paths(&managed, system);
    let mut handles = Vec::new();
    for path in paths {
        handles.push(smol::unblock(move || probe_blocking(&path)));
    }
    let mut scan = JavaScan::default();
    for handle in handles {
        match handle.await {
            Ok(version) => scan.installations.push(installation(version, &managed)),
            Err(err) => {
                scan.failed += 1;
                tracing::warn!("Java test failed: {err}");
            }
        }
    }
    sort(&mut scan.installations);
    scan
}

/// Synchronous variant for non-UI contexts.
pub fn java_list_blocking(game_dir: &Path) -> JavaScan {
    let managed = scan_managed(&managed::runtime_root(game_dir));
    let mut scan = JavaScan::default();
    for path in merge_paths(&managed, find_java_paths()) {
        match probe_blocking(&path) {
            Ok(version) => scan.installations.push(installation(version, &managed)),
            Err(err) => {
                scan.failed += 1;
                tracing::warn!("Java test failed: {err}");
            }
        }
    }
    sort(&mut scan.installations);
    scan
}

/// Reads every runtime under `root` with its executable and size.
fn scan_managed(root: &Path) -> Vec<ManagedEntry> {
    managed::list(root)
        .into_iter()
        .filter_map(|runtime| {
            let bin = std::fs::canonicalize(managed::bin_dir(&runtime.root)?).ok()?;
            let size = managed::dir_size(&runtime.root);
            Some(ManagedEntry { runtime, bin, size })
        })
        .collect()
}

/// Managed runtimes first, then the system ones, without duplicates.
fn merge_paths(managed: &[ManagedEntry], system: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for path in managed.iter().map(|entry| entry.bin.clone()).chain(system) {
        if seen.insert(path.clone()) {
            result.push(path);
        }
    }
    result
}

fn installation(version: JavaVersion, managed: &[ManagedEntry]) -> JavaInstallation {
    let jdk = has_compiler(&version.path);
    match managed.iter().find(|entry| entry.bin == version.path) {
        Some(entry) => JavaInstallation {
            size: entry.size,
            managed: Some(entry.runtime.clone()),
            version,
            jdk,
        },
        None => JavaInstallation {
            version,
            managed: None,
            size: 0,
            jdk,
        },
    }
}

fn sort(list: &mut [JavaInstallation]) {
    list.sort_by(|a, b| b.version.version.cmp(&a.version.version));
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

    #[test]
    fn a_managed_runtime_comes_before_an_equivalent_system_one() {
        let managed = vec![ManagedEntry {
            runtime: ManagedRuntime {
                component: "java-runtime-delta".to_owned(),
                platform: "linux".to_owned(),
                root: PathBuf::from("/mc/runtime/java-runtime-delta/linux/java-runtime-delta"),
            },
            bin: PathBuf::from("/mc/runtime/java-runtime-delta/linux/java-runtime-delta/bin"),
            size: 200,
        }];
        let merged = merge_paths(
            &managed,
            vec![
                PathBuf::from("/usr/lib/jvm/java-21/bin"),
                PathBuf::from("/mc/runtime/java-runtime-delta/linux/java-runtime-delta/bin"),
            ],
        );
        assert_eq!(merged.len(), 2, "the duplicate is dropped");
        assert_eq!(merged[0], managed[0].bin);
    }

    #[test]
    fn a_probed_managed_path_carries_its_runtime() {
        let entry = ManagedEntry {
            runtime: ManagedRuntime {
                component: "jre-legacy".to_owned(),
                platform: "mac-os".to_owned(),
                root: PathBuf::from("/mc/runtime/jre-legacy/mac-os/jre-legacy"),
            },
            bin: PathBuf::from("/mc/runtime/jre-legacy/mac-os/jre-legacy/Contents/Home/bin"),
            size: 42,
        };
        let version = JavaVersion::new(
            "1.8.0_202",
            entry.bin.clone(),
            "Oracle Corporation",
            "x86_64",
        )
        .unwrap();
        let found = installation(version, std::slice::from_ref(&entry));
        assert!(found.is_managed());
        assert_eq!(found.size, 42);
        assert_eq!(found.kind(), "JRE", "no compiler in this fixture");
        assert_eq!(found.kind_name(), "Java Runtime Environment");
        assert_eq!(found.managed.unwrap().component, "jre-legacy");

        // A directory with a compiler is a JDK.
        let bin = std::env::temp_dir().join(format!("cation-jdk-{}", std::process::id()));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(COMPILER), b"javac").unwrap();
        let system = installation(
            JavaVersion::new("21.0.1", bin.clone(), "Microsoft", "aarch64").unwrap(),
            &[],
        );
        assert!(!system.is_managed());
        assert_eq!(system.size, 0);
        assert_eq!(system.kind(), "JDK");
        assert_eq!(system.kind_name(), "Java Development Kit");
        let _ = std::fs::remove_dir_all(&bin);
    }
}

#[cfg(test)]
mod local_probe {
    use super::*;

    #[test]
    #[ignore = "requires a local JVM"]
    fn detects_real_java() {
        let scan = java_list_blocking(Path::new("/tmp/does-not-exist"));
        eprintln!(
            "detected {} Java runtimes, {} failed",
            scan.installations.len(),
            scan.failed
        );
        for java in &scan.installations {
            eprintln!("  {java:?}");
        }
        assert!(
            !scan.installations.is_empty(),
            "no Java runtime detected on this machine"
        );
    }
}
