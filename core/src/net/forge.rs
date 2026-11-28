//! Forge Maven metadata parsing.
//!
//! Validates groupId/artifactId, splits `MC-Forge` into comparable versions,
//! drops unparseable entries, and returns them sorted by Forge version descending.

use std::cmp::Ordering;

use crate::net::{ApiError, Result, client};

pub const FORGE_METADATA_URL: &str =
    "https://maven.minecraftforge.net/net/minecraftforge/forge/maven-metadata.xml";

/// Comparable version number (dot-separated integers), without `1.x` → `x` normalization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version(Vec<u32>);

impl Version {
    /// Strips `-`/`_` suffixes, then parses dot-separated integers.
    pub fn parse(input: &str) -> Option<Self> {
        let cleaned = input.split('-').next()?.split('_').next()?;
        let parts: Option<Vec<u32>> = cleaned.split('.').map(|p| p.parse::<u32>().ok()).collect();
        let parts = parts?;
        if parts.is_empty() {
            return None;
        }
        Some(Self(parts))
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

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// A single Forge version record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgeVersion {
    pub version: Version,
    pub version_string: String,
    pub minecraft_version: Version,
    pub minecraft_version_string: String,
}

impl std::fmt::Display for ForgeVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} - {}",
            self.minecraft_version_string, self.version_string
        )
    }
}

/// Fetches and parses maven-metadata.xml.
pub async fn forge_versions() -> Result<Vec<ForgeVersion>> {
    crate::net::runtime::run(async {
        let clients = client::get();
        let response = clients
            .forge
            .get(clients.url(FORGE_METADATA_URL))
            .send()
            .await?;
        let xml = client::check_status(response).await?.text().await?;
        parse_metadata(&xml)
    })
    .await
}

/// Pure parser, testable offline.
pub fn parse_metadata(xml: &str) -> Result<Vec<ForgeVersion>> {
    use quick_xml::Reader;
    use quick_xml::events::Event;

    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut group_id: Option<String> = None;
    let mut artifact_id: Option<String> = None;
    let mut versions: Vec<String> = Vec::new();
    let mut current_tag: Option<String> = None;
    let mut in_versions = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let tag = e.local_name().as_ref().to_owned();
                if tag == "versioning" {
                    in_versions = true;
                }
                current_tag = Some(tag);
            }
            Ok(Event::Text(e)) => {
                let text = e.as_ref().trim().to_owned();
                match current_tag.as_deref() {
                    Some("groupId") if group_id.is_none() => group_id = Some(text),
                    Some("artifactId") if artifact_id.is_none() => artifact_id = Some(text),
                    Some("version") if in_versions => versions.push(text),
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                let tag = e.local_name().as_ref().to_owned();
                if tag == "versioning" {
                    in_versions = false;
                }
                current_tag = None;
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(ApiError::Other(err.to_string())),
            _ => {}
        }
    }

    // A groupId/artifactId mismatch yields an empty list.
    if group_id.as_deref() != Some("net.minecraftforge") || artifact_id.as_deref() != Some("forge")
    {
        return Ok(Vec::new());
    }

    let mut result = Vec::new();
    for raw in versions {
        let mut splits = raw.split('-');
        let (Some(mc), Some(forge), None) = (splits.next(), splits.next(), splits.next()) else {
            continue;
        };
        // Both sides must parse.
        let (Some(minecraft_version), Some(version)) = (Version::parse(mc), Version::parse(forge))
        else {
            continue;
        };
        result.push(ForgeVersion {
            version,
            version_string: forge.to_owned(),
            minecraft_version,
            minecraft_version_string: mc.to_owned(),
        });
    }
    result.sort_by(|a, b| b.version.cmp(&a.version));
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<metadata>
  <groupId>net.minecraftforge</groupId>
  <artifactId>forge</artifactId>
  <versioning>
    <versions>
      <version>1.20.1-47.2.0</version>
      <version>1.19.2-43.2.0</version>
      <version>1.20.1-47.2.0-pre1</version>
      <version>not-a-version</version>
    </versions>
  </versioning>
</metadata>"#;

    #[test]
    fn parses_validates_filters_and_sorts() {
        let versions = parse_metadata(VALID_XML).unwrap();
        // `47.2.0-pre1` and `not-a-version` are filtered out.
        assert_eq!(versions.len(), 2);
        // Sorted by Forge version descending.
        assert_eq!(versions[0].version_string, "47.2.0");
        assert_eq!(versions[0].minecraft_version_string, "1.20.1");
        assert_eq!(versions[0].to_string(), "1.20.1 - 47.2.0");
        assert_eq!(versions[1].version_string, "43.2.0");
    }

    #[test]
    fn rejects_wrong_group_or_artifact() {
        let xml = VALID_XML
            .replace("net.minecraftforge", "com.example")
            .replace(
                "<artifactId>forge</artifactId>",
                "<artifactId>other</artifactId>",
            );
        assert_eq!(parse_metadata(&xml).unwrap().len(), 0);
    }

    #[test]
    fn version_parsing_matches_dotnet() {
        assert_eq!(Version::parse("47.2.0"), Version::parse("47.2.0"));
        assert!(Version::parse("47.2.0") > Version::parse("43.2.0"));
        assert_eq!(Version::parse("47.2.0-pre1"), Version::parse("47.2.0"));
        assert_eq!(Version::parse("1.8.0_211"), Version::parse("1.8.0"));
        assert!(Version::parse("abc").is_none());
    }
}
