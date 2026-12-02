//! Java version parsing and vendor/arch mapping.

use std::cmp::Ordering;
use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum VersionError {
    #[error("invalid version: {0}")]
    Invalid(String),
}

/// Comparable version number (dot-separated integers, any number of segments).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Version(Vec<u32>);

impl Version {
    /// First segment, the Java feature release.
    pub fn major(&self) -> u32 {
        self.0.first().copied().unwrap_or(0)
    }

    pub fn parse(input: &str) -> Result<Self, VersionError> {
        let mut normalized = input.to_owned();
        if let Some(rest) = normalized.strip_prefix("1.") {
            normalized = rest.replace('_', ".");
        }
        let parts: Result<Vec<u32>, _> = normalized.split('.').map(str::parse::<u32>).collect();
        let parts = parts.map_err(|_| VersionError::Invalid(input.to_owned()))?;
        if parts.is_empty() {
            return Err(VersionError::Invalid(input.to_owned()));
        }
        Ok(Self(parts))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        let len = self.0.len().max(other.0.len());
        for i in 0..len {
            match self
                .0
                .get(i)
                .unwrap_or(&0)
                .cmp(other.0.get(i).unwrap_or(&0))
            {
                Ordering::Equal => {}
                non_equal => return non_equal,
            }
        }
        Ordering::Equal
    }
}

/// Java feature release named by a version string.
///
/// Mojang uses both `21.0.13.1-1` and `1.8.0_202`; the legacy `8u202` shape is
/// not a dotted version, so its leading number is read directly.
pub fn major_of(version: &str) -> Option<u32> {
    if let Ok(parsed) = Version::parse(version) {
        return Some(parsed.major());
    }
    version
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum JavaVendor {
    #[default]
    Unknown,
    Oracle,
    Microsoft,
}

impl JavaVendor {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "Oracle Corporation" => Self::Oracle,
            "Microsoft" => Self::Microsoft,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum JavaArch {
    #[default]
    Unknown,
    X86,
    X64,
    Arm32,
    Arm64,
}

impl JavaArch {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "x86" | "i386" | "i486" | "i586" | "i686" => Self::X86,
            "x86_64" | "amd64" => Self::X64,
            "arm" | "armhf" => Self::Arm32,
            "aarch64" => Self::Arm64,
            _ => Self::Unknown,
        }
    }

    pub fn display(self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::X86 => "x86",
            Self::X64 => "x86_64",
            Self::Arm32 => "ARM32",
            Self::Arm64 => "ARM64",
        }
    }
}

/// A JVM found by probing `java -XshowSettings:properties`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JavaVersion {
    pub version: Version,
    pub version_raw: String,
    /// `bin` directory holding the executable.
    pub path: PathBuf,
    pub vendor: JavaVendor,
    pub vendor_raw: String,
    pub arch: JavaArch,
    pub arch_raw: String,
}

impl JavaVersion {
    pub fn new(
        version: &str,
        path: PathBuf,
        vendor: &str,
        arch: &str,
    ) -> Result<Self, VersionError> {
        Ok(Self {
            version: Version::parse(version)?,
            version_raw: version.to_owned(),
            path,
            vendor: JavaVendor::parse(vendor),
            vendor_raw: vendor.to_owned(),
            arch: JavaArch::parse(arch),
            arch_raw: arch.to_owned(),
        })
    }

    /// Oracle requires a commercial license starting with 8u211.
    pub fn is_commercial_oracle(&self) -> bool {
        self.vendor == JavaVendor::Oracle
            && self.version >= Version::parse("8.0.211").expect("valid version")
    }
}

impl std::fmt::Display for JavaVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let arch = match self.arch {
            JavaArch::Unknown => &self.arch_raw,
            other => other.display(),
        };
        write!(f, "{} ({}) {}", self.version_raw, self.vendor_raw, arch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn java(version: &str, vendor: &str) -> JavaVersion {
        JavaVersion::new(version, std::path::PathBuf::new(), vendor, "x86_64").unwrap()
    }

    #[test]
    fn normalizes_legacy_versions() {
        assert_eq!(
            Version::parse("1.8.0_211").unwrap(),
            Version::parse("8.0.211").unwrap()
        );
        assert!(Version::parse("21.0.0").unwrap() > Version::parse("8.0.211").unwrap());
    }

    #[test]
    fn is_commercial_oracle() {
        assert!(!java("1.8.0_202", "Oracle Corporation").is_commercial_oracle());
        assert!(java("1.8.0_211", "Oracle Corporation").is_commercial_oracle());
        assert!(java("21.0.0", "Oracle Corporation").is_commercial_oracle());
        assert!(!java("21.0.0", "Microsoft").is_commercial_oracle());
    }

    #[test]
    fn maps_vendor_and_arch() {
        assert_eq!(JavaVendor::parse("Microsoft"), JavaVendor::Microsoft);
        assert_eq!(JavaArch::parse("aarch64"), JavaArch::Arm64);
        assert_eq!(JavaArch::X64.display(), "x86_64");
    }
}
