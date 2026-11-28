//! Device-code request and polling.

use serde::Deserialize;

use crate::net::client;
use crate::net::runtime;
use crate::net::{ApiError, Result, auth};

#[derive(Debug, Deserialize)]
struct DeviceCodeError {
    error: String,
}

/// Requests a device code; `client_id` comes from runtime config.
pub async fn request_device_code(client_id: &str) -> Result<auth::DeviceAuthorization> {
    let client_id = client_id.to_owned();
    runtime::run(async move {
        if client_id.trim().is_empty() {
            return Err(ApiError::Other(
                "CATION_MICROSOFT_CLIENT_ID is not configured".to_owned(),
            ));
        }
        let clients = client::get();
        let response = clients
            .microsoft
            .post(clients.url(auth::DEVICE_CODE_URL))
            .form(&[("client_id", client_id.as_str()), ("scope", auth::SCOPES)])
            .send()
            .await?;
        Ok(client::check_status(response).await?.json().await?)
    })
    .await
}

/// Polls `/token` at `interval` until success, expiry, or user decline.
pub async fn poll_for_token(
    client_id: &str,
    device_code: &str,
    interval: u64,
    expires_in: u64,
) -> Result<auth::MicrosoftToken> {
    let client_id = client_id.to_owned();
    let device_code = device_code.to_owned();
    runtime::run(async move {
        let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(expires_in);
        let mut wait = tokio::time::Duration::from_secs(interval.max(1));

        loop {
            tokio::time::sleep(wait).await;
            if tokio::time::Instant::now() >= deadline {
                return Err(ApiError::Other("device code expired".to_owned()));
            }

            let clients = client::get();
            let response = clients
                .microsoft
                .post(clients.url(auth::TOKEN_URL))
                .form(&[
                    ("client_id", client_id.as_str()),
                    ("grant_type", auth::DEVICE_CODE_GRANT),
                    ("device_code", device_code.as_str()),
                ])
                .send()
                .await?;
            let status = response.status();
            let body = response.text().await?;

            if status.is_success() {
                return Ok(serde_json::from_str(&body)?);
            }
            match serde_json::from_str::<DeviceCodeError>(&body) {
                Ok(err) if err.error == "authorization_pending" => {}
                Ok(err) if err.error == "slow_down" => wait += tokio::time::Duration::from_secs(5),
                Ok(err) if err.error == "expired_token" => {
                    return Err(ApiError::Other("device code expired".to_owned()));
                }
                Ok(err) if err.error == "authorization_declined" => {
                    return Err(ApiError::Other("login declined by user".to_owned()));
                }
                Ok(err) => return Err(ApiError::Other(format!("login failed: {}", err.error))),
                Err(_) => return Err(ApiError::Status(status, body)),
            }
        }
    })
    .await
}

/// Silently exchanges a refresh token for a new MSA token.
pub async fn refresh_token(client_id: &str, refresh_token: &str) -> Result<auth::MicrosoftToken> {
    let client_id = client_id.to_owned();
    let refresh_token = refresh_token.to_owned();
    runtime::run(async move {
        let clients = client::get();
        let response = clients
            .microsoft
            .post(clients.url(auth::TOKEN_URL))
            .form(&[
                ("client_id", client_id.as_str()),
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token.as_str()),
                ("scope", auth::SCOPES),
            ])
            .send()
            .await?;
        Ok(client::check_status(response).await?.json().await?)
    })
    .await
}
