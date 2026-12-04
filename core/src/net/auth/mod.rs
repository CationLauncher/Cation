//! Microsoft device-code login: MSA → Xbox Live → XSTS → Minecraft token → profile.

pub mod device_code;
pub mod minecraft_api;
pub mod xbox_live;

use serde::{Deserialize, Serialize};

/// Azure `consumers` authority.
pub const DEVICE_CODE_URL: &str =
    "https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode";
pub const TOKEN_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/token";
pub const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// Includes `offline_access` for silent token refresh.
pub const SCOPES: &str = "XboxLive.signin offline_access";

/// `/devicecode` response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceAuthorization {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
    pub message: String,
}

/// Successful `/token` response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MicrosoftToken {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: u64,
    pub token_type: String,
}

/// Successful login result; the UI persists its refresh token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginOutcome {
    pub profile: crate::models::MinecraftProfile,
    /// New refresh token, when returned, for the next silent login.
    pub refresh_token: Option<String>,
}

/// Login state machine consumed by the UI for the code, progress, and errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginState {
    Idle,
    WaitingForUser {
        user_code: String,
        verification_uri: String,
    },
    Polling,
    Succeeded {
        profile: crate::models::MinecraftProfile,
    },
    Failed(String),
}

/// Runs the full login chain, pushing state to the UI via `watch`.
///
/// Chain: device code → MSA token → XBL → XSTS → MC token → profile.
/// A stored refresh token is tried first; every failure ends in
/// `LoginState::Failed` and returns `Err`.
pub async fn authenticate(
    clients: &crate::net::client::Clients,
    client_id: &str,
    refresh_token: Option<&str>,
    state: tokio::sync::watch::Sender<LoginState>,
) -> Result<LoginOutcome, crate::net::ApiError> {
    match authenticate_inner(clients, client_id, refresh_token, &state).await {
        Ok(outcome) => {
            let _ = state.send(LoginState::Succeeded {
                profile: outcome.profile.clone(),
            });
            Ok(outcome)
        }
        Err(err) => {
            let _ = state.send(LoginState::Failed(err.to_string()));
            Err(err)
        }
    }
}

async fn authenticate_inner(
    clients: &crate::net::client::Clients,
    client_id: &str,
    refresh_token: Option<&str>,
    state: &tokio::sync::watch::Sender<LoginState>,
) -> Result<LoginOutcome, crate::net::ApiError> {
    // Try a silent refresh first, then fall back to the device-code flow.
    let mut silent = None;
    if let Some(token) = refresh_token {
        silent = device_code::refresh_token(clients, client_id, token)
            .await
            .ok()
            .map(|result| (result, token.to_owned()));
    }
    let (microsoft, new_refresh_token) = match silent {
        Some((result, token)) => (result, Some(token)),
        None => (
            full_device_code_flow(clients, client_id, state).await?,
            None,
        ),
    };
    // Prefer a new refresh token from the response when present.
    let saved_token = microsoft.refresh_token.clone().or(new_refresh_token);

    let _ = state.send(LoginState::Polling);
    let xbl = xbox_live::user_authenticate(clients, &microsoft.access_token).await?;
    let (xsts_token, uhs) = xbox_live::xsts_authorize(clients, &xbl.token).await?;
    let mc_token = minecraft_api::login_with_xbox(clients, &uhs, &xsts_token).await?;
    let profile = minecraft_api::profile(clients, &mc_token).await?;
    Ok(LoginOutcome {
        profile: crate::models::MinecraftProfile {
            id: profile.id,
            name: profile.name,
            access_token: mc_token,
        },
        refresh_token: saved_token,
    })
}

async fn full_device_code_flow(
    clients: &crate::net::client::Clients,
    client_id: &str,
    state: &tokio::sync::watch::Sender<LoginState>,
) -> Result<crate::net::auth::MicrosoftToken, crate::net::ApiError> {
    let authorization = device_code::request_device_code(clients, client_id).await?;
    let _ = state.send(LoginState::WaitingForUser {
        user_code: authorization.user_code.clone(),
        verification_uri: authorization.verification_uri.clone(),
    });
    device_code::poll_for_token(
        clients,
        client_id,
        &authorization.device_code,
        authorization.interval,
        authorization.expires_in,
    )
    .await
}
