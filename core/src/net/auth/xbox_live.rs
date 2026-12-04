//! Xbox Live user authentication and XSTS authorization (PascalCase).

use serde::{Deserialize, Serialize};

use crate::net::client;
use crate::net::runtime;
use crate::net::{ApiError, Result};

pub const USER_AUTH_URL: &str = "https://user.auth.xboxlive.com/user/authenticate";
pub const XSTS_AUTH_URL: &str = "https://xsts.auth.xboxlive.com/xsts/authorize";

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct UserAuthenticateRequest<'a> {
    pub properties: UserAuthenticateProperties<'a>,
    pub relying_party: &'a str,
    pub token_type: &'a str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct UserAuthenticateProperties<'a> {
    pub auth_method: &'a str,
    pub site_name: &'a str,
    pub rps_ticket: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct XstsAuthorizeRequest<'a> {
    pub properties: XstsAuthorizeProperties<'a>,
    pub relying_party: &'a str,
    pub token_type: &'a str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct XstsAuthorizeProperties<'a> {
    pub sandbox_id: &'a str,
    pub user_tokens: Vec<&'a str>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct TokenResponse {
    pub token: String,
    #[serde(default)]
    pub display_claims: DisplayClaims,
}

#[derive(Debug, Default, Deserialize)]
pub struct DisplayClaims {
    #[serde(default, rename = "xui")]
    pub xui: Vec<Xui>,
}

#[derive(Debug, Deserialize)]
pub struct Xui {
    #[serde(rename = "uhs")]
    pub uhs: String,
}

/// `POST /user/authenticate` with `RpsTicket = "d=<msa_token>"`.
pub async fn user_authenticate(
    clients: &client::Clients,
    msa_token: &str,
) -> Result<TokenResponse> {
    let msa_token = msa_token.to_owned();
    let clients = clients.clone();
    runtime::run(async move {
        let request = UserAuthenticateRequest {
            properties: UserAuthenticateProperties {
                auth_method: "RPS",
                site_name: "user.auth.xboxlive.com",
                rps_ticket: format!("d={msa_token}"),
            },
            relying_party: "http://auth.xboxlive.com",
            token_type: "JWT",
        };
        let response = clients
            .microsoft
            .post(clients.url(USER_AUTH_URL))
            .json(&request)
            .header("Accept", "application/json")
            .send()
            .await?;
        Ok(client::check_status(response).await?.json().await?)
    })
    .await
}

/// `POST /xsts/authorize`, returning the XSTS token and `uhs`.
pub async fn xsts_authorize(
    clients: &client::Clients,
    xbl_token: &str,
) -> Result<(String, String)> {
    let xbl_token = xbl_token.to_owned();
    let clients = clients.clone();
    runtime::run(async move {
        let request = XstsAuthorizeRequest {
            properties: XstsAuthorizeProperties {
                sandbox_id: "RETAIL",
                user_tokens: vec![xbl_token.as_str()],
            },
            relying_party: "rp://api.minecraftservices.com/",
            token_type: "JWT",
        };
        let response = clients
            .microsoft
            .post(clients.url(XSTS_AUTH_URL))
            .json(&request)
            .header("Accept", "application/json")
            .send()
            .await?;
        let status = response.status();
        let body = response.text().await?;
        if !status.is_success() {
            // XErr covers missing Xbox account, underage, region restrictions, etc.
            return Err(ApiError::Status(status, body));
        }
        let token: TokenResponse = serde_json::from_str(&body)?;
        let uhs = token
            .display_claims
            .xui
            .first()
            .map(|x| x.uhs.clone())
            .ok_or_else(|| ApiError::Other("XSTS response has no uhs".to_owned()))?;
        Ok((token.token, uhs))
    })
    .await
}
