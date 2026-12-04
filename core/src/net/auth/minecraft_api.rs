//! Minecraft Services login and profile (snake_case, `identityToken` overridden).

use serde::{Deserialize, Serialize};

use crate::net::client;
use crate::net::runtime;
use crate::net::{ApiError, Result};

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct LoginWithXboxRequest {
    #[serde(rename = "identityToken")]
    pub identity_token: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct LoginWithXboxResponse {
    pub access_token: String,
    pub expires_in: u64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ProfileResponse {
    pub id: String,
    pub name: String,
    pub skins: Vec<Skin>,
    pub capes: Vec<Cape>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Skin {
    pub id: String,
    pub state: String,
    pub url: String,
    pub variant: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Cape {
    pub id: String,
    pub state: String,
    pub url: String,
    pub alias: String,
}

/// `XBL3.0 x=<uhs>;<xsts_token>`.
pub async fn login_with_xbox(
    clients: &client::Clients,
    uhs: &str,
    xsts_token: &str,
) -> Result<String> {
    let identity_token = format!("XBL3.0 x={uhs};{xsts_token}");
    let clients = clients.clone();
    runtime::run(async move {
        let request = LoginWithXboxRequest { identity_token };
        let response = clients
            .minecraft
            .post(clients.url("https://api.minecraftservices.com/authentication/login_with_xbox"))
            .json(&request)
            .send()
            .await?;
        let body: LoginWithXboxResponse = client::check_status(response).await?.json().await?;
        Ok(body.access_token)
    })
    .await
}

pub async fn profile(clients: &client::Clients, minecraft_token: &str) -> Result<ProfileResponse> {
    let minecraft_token = minecraft_token.to_owned();
    let clients = clients.clone();
    runtime::run(async move {
        let response = clients
            .minecraft
            .get(clients.url("https://api.minecraftservices.com/minecraft/profile"))
            .bearer_auth(&minecraft_token)
            .send()
            .await?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(ApiError::Other(
                "the account does not own Minecraft".to_owned(),
            ));
        }
        Ok(client::check_status(response).await?.json().await?)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_profile_with_skins_and_capes() {
        let json = r#"{
            "id": "uuid", "name": "Steve",
            "skins": [{ "id": "s1", "state": "ACTIVE", "url": "https://example/skin.png",
                        "variant": "CLASSIC" }],
            "capes": [{ "id": "c1", "state": "ACTIVE", "url": "https://example/cape.png",
                        "alias": "Migrator" }]
        }"#;
        let profile: ProfileResponse = serde_json::from_str(json).unwrap();
        assert_eq!(profile.name, "Steve");
        assert_eq!(profile.skins.len(), 1);
        assert_eq!(profile.skins[0].variant, "CLASSIC");
        assert_eq!(profile.capes[0].alias, "Migrator");
    }

    #[test]
    fn deserializes_profile_without_optional_arrays() {
        // The API may omit skins/capes; serde(default) tolerates that.
        let profile: ProfileResponse = serde_json::from_str(r#"{"id":"u","name":"Alex"}"#).unwrap();
        assert!(profile.skins.is_empty());
        assert!(profile.capes.is_empty());
    }
}
