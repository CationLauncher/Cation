//! CurseForge API (gameId=432).
//!
//! Uses `.query()` so `searchFilter` is properly URL-encoded.

use crate::config::CURSEFORGE_GAME_ID;
use crate::models::curseforge::{
    Category, ClassId, GetCategoriesResponse, ModsSearchSortField, SearchModsResponse,
};

use crate::net::runtime;
use crate::net::{Result, client};

pub async fn categories(
    clients: &client::Clients,
    class_id: ClassId,
) -> Result<Option<Vec<Category>>> {
    let clients = clients.clone();
    runtime::run(async move {
        let response = clients
            .curseforge
            .get(clients.url("/v1/categories"))
            .query(&[
                ("gameId", CURSEFORGE_GAME_ID.to_string()),
                ("classId", (class_id as u32).to_string()),
            ])
            .send()
            .await?;
        if !response.status().is_success() {
            return Ok(None);
        }
        let body: GetCategoriesResponse = response.json().await?;
        Ok(Some(body.data))
    })
    .await
}

pub async fn search_mods(
    clients: &client::Clients,
    class_id: ClassId,
    search_filter: &str,
    sort_field: ModsSearchSortField,
    index: u32,
    page_size: u32,
) -> Result<Option<SearchModsResponse>> {
    let search_filter = search_filter.to_owned();
    let clients = clients.clone();
    runtime::run(async move {
        let response = clients
            .curseforge
            .get(clients.url("/v1/mods/search"))
            .query(&[
                ("gameId", CURSEFORGE_GAME_ID.to_string()),
                ("classId", (class_id as u32).to_string()),
                ("searchFilter", search_filter),
                ("sortField", (sort_field as u32).to_string()),
                ("sortOrder", "desc".to_owned()),
                ("index", index.to_string()),
                ("pageSize", page_size.to_string()),
            ])
            .send()
            .await?;
        if !response.status().is_success() {
            return Ok(None);
        }
        Ok(Some(response.json().await?))
    })
    .await
}
