//! Mojang version manifest and version JSON (camelCase).

use std::collections::HashMap;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// `https://launchermeta.mojang.com/mc/game/version_manifest_v2.json`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionManifest {
    pub latest: Latest,
    pub versions: Vec<VersionInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Latest {
    pub release: String,
    pub snapshot: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionInfo {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub url: String,
    pub time: Timestamp,
    pub release_time: Timestamp,
    pub sha1: String,
    pub compliance_level: u32,
}

impl VersionManifest {
    /// Sorts by release time, descending.
    pub fn sort_by_release(&mut self) {
        self.versions
            .sort_by_key(|info| std::cmp::Reverse(info.release_time));
    }

    pub fn find(&self, id: &str) -> Option<&VersionInfo> {
        self.versions.iter().find(|v| v.id == id)
    }
}

/// Version JSON (`<id>.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Client {
    pub arguments: Option<Arguments>,
    pub asset_index: Option<AssetIndex>,
    pub assets: String,
    pub compliance_level: u32,
    pub downloads: Option<Downloads>,
    pub id: String,
    pub java_version: Option<JavaVersion>,
    pub libraries: Vec<Library>,
    pub logging: Option<Logging>,
    pub main_class: String,
    pub minecraft_arguments: Option<String>,
    pub minimum_launcher_version: u32,
    pub release_time: Option<Timestamp>,
    pub time: Option<Timestamp>,
    #[serde(rename = "type")]
    pub kind: String,
}

/// `arguments` for 1.13+, whose elements are strings or rule-guarded objects.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Arguments {
    pub game: Vec<Argument>,
    pub jvm: Vec<Argument>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Argument {
    Plain(String),
    Conditional {
        rules: Vec<Rule>,
        value: ArgumentValue,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ArgumentValue {
    One(String),
    Many(Vec<String>),
}

impl ArgumentValue {
    pub fn as_slice(&self) -> Vec<&str> {
        match self {
            Self::One(value) => vec![value],
            Self::Many(values) => values.iter().map(String::as_str).collect(),
        }
    }
}

impl Argument {
    /// Expanded argument strings (Plain as one item, Conditional from its value).
    pub fn values(&self) -> Vec<&str> {
        match self {
            Self::Plain(value) => vec![value],
            Self::Conditional { value, .. } => value.as_slice(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Rule {
    pub action: String,
    pub os: Option<OsInfo>,
    pub features: Option<HashMap<String, bool>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OsInfo {
    pub name: Option<String>,
    pub version: Option<String>,
    pub arch: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AssetIndex {
    pub id: String,
    pub sha1: String,
    pub size: u64,
    pub total_size: u64,
    pub url: String,
}

/// Asset index (`indexes/<id>.json`). The map key is the asset name, not its hash.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AssetIndexFile {
    pub objects: HashMap<String, AssetObject>,
    /// Set for pre-1.7 indexes, which mirror assets into `assets/resources`.
    #[serde(rename = "map_to_resources")]
    pub map_to_resources: bool,
    /// Set for pre-1.7 indexes, which mirror assets into `assets/virtual/<id>`.
    #[serde(rename = "virtual")]
    pub is_virtual: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AssetObject {
    pub hash: String,
    pub size: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadInfo {
    pub sha1: String,
    pub size: u64,
    pub url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Downloads {
    pub client: Option<DownloadInfo>,
    pub client_mappings: Option<DownloadInfo>,
    pub server: Option<DownloadInfo>,
    pub server_mappings: Option<DownloadInfo>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct JavaVersion {
    pub component: String,
    pub major_version: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Artifact {
    pub path: String,
    pub sha1: String,
    pub size: u64,
    pub url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryDownloads {
    pub artifact: Option<Artifact>,
    pub classifiers: Option<HashMap<String, Artifact>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Extract {
    pub exclude: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub downloads: Option<LibraryDownloads>,
    pub name: String,
    pub rules: Vec<Rule>,
    pub natives: Option<HashMap<String, String>>,
    pub extract: Option<Extract>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingFile {
    pub id: String,
    pub sha1: String,
    pub size: u64,
    pub url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingClient {
    pub argument: String,
    pub file: Option<LoggingFile>,
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Logging {
    pub client: Option<LoggingClient>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_version_manifest() {
        let json = r#"{
            "latest": { "release": "1.21", "snapshot": "24w21a" },
            "versions": [
                { "id": "1.20", "type": "release", "url": "https://example/1.20.json",
                  "time": "2023-06-07T10:00:00+00:00", "releaseTime": "2023-06-07T10:00:00+00:00",
                  "sha1": "abc", "complianceLevel": 1 },
                { "id": "1.21", "type": "release", "url": "https://example/1.21.json",
                  "time": "2024-06-13T10:00:00+00:00", "releaseTime": "2024-06-13T10:00:00+00:00",
                  "sha1": "def", "complianceLevel": 1 }
            ]
        }"#;
        let mut manifest: VersionManifest = serde_json::from_str(json).unwrap();
        assert_eq!(manifest.latest.release, "1.21");
        manifest.sort_by_release();
        assert_eq!(manifest.versions[0].id, "1.21");
        assert!(manifest.find("1.20").is_some());
        assert!(manifest.find("0.0").is_none());
    }

    /// Covers 1.13+ arguments: strings, rule-guarded scalar/array, and game args.
    #[test]
    fn deserializes_new_style_arguments() {
        let json = r#"{
            "id": "1.21", "mainClass": "net.minecraft.client.main.Main", "assets": "1.21",
            "type": "release", "minimumLauncherVersion": 21, "complianceLevel": 1,
            "arguments": {
                "jvm": [
                    "-Djava.library.path=${natives_directory}",
                    { "rules": [{ "action": "allow", "os": { "name": "osx" } }],
                      "value": "-XstartOnFirstThread" },
                    { "rules": [{ "action": "allow" }],
                      "value": ["-Dfoo=1", "-Dbar=2"] }
                ],
                "game": [ "--username", "${auth_player_name}" ]
            },
            "libraries": [
                { "name": "org.lwjgl:lwjgl:3.3.1",
                  "downloads": { "artifact": { "path": "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1.jar",
                                              "sha1": "a", "size": 1, "url": "https://example" } },
                  "rules": [{ "action": "allow", "os": { "name": "windows" } }] }
            ]
        }"#;
        let client: Client = serde_json::from_str(json).unwrap();
        let args = client.arguments.unwrap();
        assert_eq!(args.jvm.len(), 3);
        assert!(matches!(args.jvm[0], Argument::Plain(_)));
        assert!(matches!(args.jvm[1], Argument::Conditional { .. }));
        assert_eq!(args.jvm[2].values().len(), 2);
        assert_eq!(args.game.len(), 2);
        assert_eq!(client.libraries.len(), 1);
        assert_eq!(client.libraries[0].rules[0].action, "allow");
    }

    /// Covers pre-1.13 minecraftArguments and native classifiers.
    #[test]
    fn deserializes_legacy_client() {
        let json = r#"{
            "id": "1.6.1", "mainClass": "net.minecraft.client.Minecraft", "assets": "1.6",
            "type": "release", "minecraftArguments": "--username ${auth_player_name}",
            "libraries": [
                { "name": "org.lwjgl:lwjgl:2.9.0",
                  "natives": { "osx": "natives-osx", "windows": "natives-windows" },
                  "downloads": { "classifiers": {
                      "natives-osx": { "path": "org/lwjgl/natives-osx.jar", "sha1": "b", "size": 2, "url": "x" }
                  } } }
            ]
        }"#;
        let client: Client = serde_json::from_str(json).unwrap();
        assert_eq!(
            client.minecraft_arguments.as_deref(),
            Some("--username ${auth_player_name}")
        );
        assert!(client.arguments.is_none());
        assert_eq!(
            client.libraries[0].natives.as_ref().unwrap()["osx"],
            "natives-osx"
        );
    }
}
