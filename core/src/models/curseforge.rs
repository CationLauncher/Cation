//! CurseForge API models (camelCase, numeric enums).
//!
//! Fields use `rename_all = "camelCase"`; `FileIndex.file_name` maps to `filename`.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_repr::{Deserialize_repr, Serialize_repr};

// ---------------------------------------------------------------------------
// Enums (serialized as integers)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize_repr, Deserialize_repr)]
#[repr(u32)]
pub enum ClassId {
    BukkitPlugin = 5,
    Mod = 6,
    ResourcePack = 12,
    World = 17,
    ModPack = 4471,
    Customization = 4546,
    Addon = 4559,
    Shader = 6552,
    DataPack = 6945,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize_repr, Deserialize_repr)]
#[repr(u32)]
pub enum FileReleaseType {
    Release = 1,
    Beta = 2,
    Alpha = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize_repr, Deserialize_repr)]
#[repr(u32)]
pub enum FileStatus {
    Processing = 1,
    ChangesRequired = 2,
    UnderReview = 3,
    Approved = 4,
    Rejected = 5,
    MalwareDetected = 6,
    Deleted = 7,
    Archived = 8,
    Testing = 9,
    Released = 10,
    ReadyForReview = 11,
    Deprecated = 12,
    Baking = 13,
    AwaitingPublishing = 14,
    FailedPublishing = 15,
    Cooking = 16,
    Cooked = 17,
    UnderManualReview = 18,
    ScanningForMalware = 19,
    ProcessingFile = 20,
    PendingRelease = 21,
    ReadyForCooking = 22,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize_repr, Deserialize_repr)]
#[repr(u32)]
pub enum FileRelationType {
    EmbeddedLibrary = 1,
    OptionalDependency = 2,
    RequiredDependency = 3,
    Tool = 4,
    Incompatible = 5,
    Include = 6,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize_repr, Deserialize_repr)]
#[repr(u32)]
pub enum HashAlgo {
    Sha1 = 1,
    Md5 = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize_repr, Deserialize_repr)]
#[repr(u32)]
pub enum ModsSearchSortField {
    Featured = 1,
    Popularity = 2,
    LastUpdated = 3,
    Name = 4,
    Author = 5,
    TotalDownloads = 6,
    Category = 7,
    GameVersion = 8,
    EarlyAccess = 9,
    FeaturedReleased = 10,
    ReleasedDate = 11,
    Rating = 12,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize_repr, Deserialize_repr)]
#[repr(u32)]
pub enum ModStatus {
    New = 1,
    ChangesRequired = 2,
    UnderSoftReview = 3,
    Approved = 4,
    Rejected = 5,
    ChangesMade = 6,
    Inactive = 7,
    Abandoned = 8,
    Deleted = 9,
    UnderReview = 10,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize_repr, Deserialize_repr)]
#[repr(u32)]
pub enum ModLoaderType {
    Any = 0,
    Forge = 1,
    Cauldron = 2,
    LiteLoader = 3,
    Fabric = 4,
    Quilt = 5,
    NeoForge = 6,
}

// ---------------------------------------------------------------------------
// Categories and links
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Category {
    pub id: u32,
    pub game_id: u32,
    pub name: String,
    pub slug: String,
    pub url: String,
    pub icon_url: String,
    pub date_modified: Option<Timestamp>,
    pub is_class: Option<bool>,
    pub class_id: Option<u32>,
    pub parent_category_id: Option<u32>,
    pub display_index: Option<u32>,
}

impl std::fmt::Display for Category {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.name, self.id)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModLinks {
    pub website_url: Option<String>,
    pub wiki_url: Option<String>,
    pub issues_url: Option<String>,
    pub source_url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GetCategoriesResponse {
    pub data: Vec<Category>,
}

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct FileIndex {
    pub game_version: String,
    pub file_id: u32,
    #[serde(rename = "filename")]
    pub file_name: String,
    pub release_type: Option<FileReleaseType>,
    pub game_version_type_id: Option<u32>,
    pub mod_loader: Option<ModLoaderType>,
}

impl std::fmt::Display for FileIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.file_name, self.file_id)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FileHash {
    pub value: String,
    pub algo: Option<HashAlgo>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct FileDependency {
    pub mod_id: u32,
    pub relation_type: Option<FileRelationType>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FileModule {
    pub name: String,
    pub fingerprint: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SortableGameVersion {
    pub game_version_name: String,
    pub game_version_padded: String,
    pub game_version: String,
    pub game_version_release_date: Option<Timestamp>,
    pub game_version_type_id: Option<u32>,
}

impl std::fmt::Display for SortableGameVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.game_version_name)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct File {
    pub id: u32,
    pub game_id: u32,
    pub mod_id: u32,
    pub is_available: bool,
    pub display_name: String,
    pub file_name: String,
    pub release_type: Option<FileReleaseType>,
    pub file_status: Option<FileStatus>,
    pub hashes: Vec<FileHash>,
    pub file_date: Option<Timestamp>,
    pub file_length: u64,
    pub download_count: u64,
    pub file_size_on_disk: Option<u64>,
    pub download_url: String,
    pub game_versions: Vec<String>,
    pub sortable_game_versions: Vec<SortableGameVersion>,
    pub dependencies: Vec<FileDependency>,
    pub expose_as_alternative: Option<bool>,
    pub parent_project_file_id: Option<u32>,
    pub alternate_file_id: Option<u32>,
    pub is_server_pack: Option<bool>,
    pub server_pack_file_id: Option<u32>,
    pub is_early_access_content: Option<bool>,
    pub early_access_end_date: Option<Timestamp>,
    pub file_fingerprint: u64,
    pub modules: Vec<FileModule>,
}

impl std::fmt::Display for File {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.file_name, self.id)
    }
}

// ---------------------------------------------------------------------------
// Mods
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModAuthor {
    pub id: u32,
    pub name: String,
    pub url: String,
    pub avatar_url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModAsset {
    pub id: u32,
    pub mod_id: u32,
    pub title: String,
    pub description: String,
    pub thumbnail_url: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Mod {
    pub id: u32,
    pub game_id: u32,
    pub name: String,
    pub slug: String,
    pub links: ModLinks,
    pub summary: String,
    pub status: Option<ModStatus>,
    pub download_count: u64,
    pub is_featured: bool,
    pub primary_category_id: u32,
    pub categories: Vec<Category>,
    pub class_id: Option<u32>,
    pub authors: Vec<ModAuthor>,
    pub logo: Option<ModAsset>,
    pub screenshots: Vec<ModAsset>,
    pub main_file_id: u32,
    pub latest_files: Vec<File>,
    pub latest_files_indexes: Vec<FileIndex>,
    pub latest_early_access_files_indexes: Vec<FileIndex>,
    pub date_created: Option<Timestamp>,
    pub date_modified: Option<Timestamp>,
    pub date_released: Option<Timestamp>,
    pub allow_mod_distribution: Option<bool>,
    pub game_popularity_rank: u32,
    pub is_available: bool,
    pub thumbs_up_count: u32,
}

impl std::fmt::Display for Mod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.name, self.id)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Pagination {
    pub index: u32,
    pub page_size: u32,
    pub result_count: u64,
    pub total_count: u64,
}

impl std::fmt::Display for Pagination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} / {}", self.index, self.total_count)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchModsResponse {
    pub data: Vec<Mod>,
    pub pagination: Pagination,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_class_id_as_number() {
        assert_eq!(serde_json::to_string(&ClassId::Mod).unwrap(), "6");
        assert_eq!(serde_json::to_string(&ClassId::ModPack).unwrap(), "4471");
    }

    #[test]
    fn serializes_enum_values() {
        assert_eq!(serde_json::to_string(&FileReleaseType::Beta).unwrap(), "2");
        assert_eq!(serde_json::to_string(&HashAlgo::Sha1).unwrap(), "1");
        assert_eq!(
            serde_json::to_string(&ModLoaderType::NeoForge).unwrap(),
            "6"
        );
    }

    #[test]
    fn deserializes_search_response_with_full_mod_and_files() {
        let json = r#"{
            "data": [{
                "id": 1, "gameId": 432, "name": "Create", "slug": "create",
                "links": { "websiteUrl": "https://example" },
                "summary": "decorative", "status": 4, "downloadCount": 100,
                "isFeatured": false, "primaryCategoryId": 6,
                "categories": [{ "id": 6, "gameId": 432, "name": "Mods", "slug": "mods",
                                 "url": "u", "iconUrl": "i" }],
                "authors": [{ "id": 2, "name": "Author", "url": "u", "avatarUrl": "a" }],
                "logo": { "id": 3, "modId": 1, "title": "Logo", "description": "d",
                          "thumbnailUrl": "t", "url": "u" },
                "screenshots": [], "mainFileId": 10,
                "latestFiles": [{
                    "id": 10, "gameId": 432, "modId": 1, "isAvailable": true,
                    "displayName": "Create 1.0", "fileName": "create-1.0.jar",
                    "releaseType": 1, "fileStatus": 4,
                    "hashes": [{ "value": "abc", "algo": 1 }],
                    "fileDate": "2024-01-01T00:00:00Z", "fileLength": 100,
                    "downloadCount": 50, "downloadUrl": "https://example/dl",
                    "gameVersions": ["1.20.1"], "sortableGameVersions": [],
                    "dependencies": [], "fileFingerprint": 123, "modules": []
                }],
                "latestFilesIndexes": [{
                    "gameVersion": "1.20.1", "fileId": 10, "filename": "create-1.0.jar",
                    "releaseType": 1, "modLoader": 1
                }],
                "latestEarlyAccessFilesIndexes": [],
                "dateCreated": "2024-01-01T00:00:00Z",
                "dateModified": "2024-01-02T00:00:00Z",
                "dateReleased": "2024-01-03T00:00:00Z",
                "gamePopularityRank": 1, "isAvailable": true, "thumbsUpCount": 9
            }],
            "pagination": { "index": 0, "pageSize": 50, "resultCount": 1, "totalCount": 1 }
        }"#;
        let response: SearchModsResponse = serde_json::from_str(json).unwrap();
        let m = &response.data[0];
        assert_eq!(m.slug, "create");
        assert_eq!(m.status, Some(ModStatus::Approved));
        assert_eq!(m.latest_files[0].file_name, "create-1.0.jar");
        assert_eq!(m.latest_files[0].hashes[0].algo, Some(HashAlgo::Sha1));
        assert_eq!(m.latest_files_indexes[0].file_name, "create-1.0.jar");
        assert_eq!(m.categories[0].id, 6);
        assert_eq!(m.to_string(), "Create (1)");
        assert_eq!(response.pagination.total_count, 1);
    }

    #[test]
    fn deserializes_categories_response() {
        let json = r#"{
            "data": [{
                "id": 6, "gameId": 432, "name": "Mods", "slug": "mods",
                "url": "https://example", "iconUrl": "https://example/icon.png",
                "dateModified": "2024-01-01T00:00:00Z", "isClass": true,
                "classId": null, "parentCategoryId": null, "displayIndex": 1
            }]
        }"#;
        let response: GetCategoriesResponse = serde_json::from_str(json).unwrap();
        assert_eq!(response.data.len(), 1);
        assert_eq!(response.data[0].name, "Mods");
        assert_eq!(response.data[0].to_string(), "Mods (6)");
    }

    #[test]
    fn unknown_enum_values_are_rejected() {
        // Unknown integer values are rejected rather than silently mapped.
        let json = r#"{"index":0,"pageSize":50,"resultCount":0,"totalCount":0,
                        "data":[{"id":1,"name":"X","slug":"x","summary":"s",
                                 "status":999}]}"#;
        assert!(serde_json::from_str::<SearchModsResponse>(json).is_err());
    }
}
