//! Mojang Java runtime index and component manifest.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::models::minecraft::DownloadInfo;

/// `platform -> component -> candidates`.
pub type RuntimeIndex = HashMap<String, HashMap<String, Vec<RuntimeCandidate>>>;

/// One downloadable build of a component on one platform.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeCandidate {
    pub manifest: DownloadInfo,
    pub version: RuntimeVersion,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeVersion {
    pub name: String,
    pub released: Option<jiff::Timestamp>,
}

/// Files of one build, keyed by path relative to the install root.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeManifest {
    pub files: HashMap<String, RuntimeFile>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeFile {
    #[serde(rename = "type")]
    pub kind: String,
    pub downloads: Option<RuntimeDownloads>,
    pub executable: bool,
    /// Symlink target, relative to the link's parent.
    pub target: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeDownloads {
    pub raw: Option<DownloadInfo>,
    pub lzma: Option<DownloadInfo>,
}

impl RuntimeFile {
    pub fn is_directory(&self) -> bool {
        self.kind == "directory"
    }

    pub fn is_link(&self) -> bool {
        self.kind == "link"
    }

    pub fn is_file(&self) -> bool {
        self.kind == "file"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_index() {
        let json = r#"{
            "mac-os-arm64": {
                "java-runtime-delta": [{
                    "manifest": { "sha1": "abc", "size": 83629, "url": "https://example/manifest.json" },
                    "version": { "name": "21.0.13.1-1", "released": "2026-11-30T12:06:29+00:00" }
                }],
                "jre-legacy": []
            }
        }"#;
        let index: RuntimeIndex = serde_json::from_str(json).unwrap();
        let candidates = &index["mac-os-arm64"]["java-runtime-delta"];
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].version.name, "21.0.13.1-1");
        assert_eq!(candidates[0].manifest.size, 83629);
        assert!(index["mac-os-arm64"]["jre-legacy"].is_empty());
    }

    #[test]
    fn deserializes_manifest() {
        let json = r#"{
            "files": {
                "bin": { "type": "directory" },
                "bin/java": {
                    "type": "file",
                    "executable": true,
                    "downloads": {
                        "raw": { "sha1": "raw1", "size": 10, "url": "https://example/raw" },
                        "lzma": { "sha1": "lz1", "size": 6, "url": "https://example/lzma" }
                    }
                },
                "legal/a.md": {
                    "type": "file",
                    "downloads": { "raw": { "sha1": "raw2", "size": 3, "url": "https://example/raw2" } }
                },
                "legal/b.md": { "type": "link", "target": "../a.md" }
            }
        }"#;
        let manifest: RuntimeManifest = serde_json::from_str(json).unwrap();
        assert!(manifest.files["bin"].is_directory());
        let java = &manifest.files["bin/java"];
        assert!(java.is_file() && java.executable);
        let downloads = java.downloads.as_ref().unwrap();
        assert!(downloads.lzma.is_some() && downloads.raw.is_some());
        assert!(
            manifest.files["legal/a.md"]
                .downloads
                .as_ref()
                .unwrap()
                .lzma
                .is_none()
        );
        assert_eq!(
            manifest.files["legal/b.md"].target.as_deref(),
            Some("../a.md")
        );
    }
}
