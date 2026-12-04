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
pub async fn request_device_code(
    clients: &client::Clients,
    client_id: &str,
) -> Result<auth::DeviceAuthorization> {
    let client_id = client_id.to_owned();
    let clients = clients.clone();
    runtime::run(async move {
        if client_id.trim().is_empty() {
            return Err(ApiError::Other(
                "CATION_MICROSOFT_CLIENT_ID is not configured".to_owned(),
            ));
        }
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

/// Extra wait the endpoint asks for when it answers `slow_down`.
const SLOW_DOWN_STEP: std::time::Duration = std::time::Duration::from_secs(5);

/// Reads a `/token` answer.
///
/// `Err` ends the login; `Ok` either carries the token or says how to poll
/// again.
fn read_reply(status: reqwest::StatusCode, body: String) -> Result<Reply> {
    if status.is_success() {
        return Ok(Reply::Token(serde_json::from_str(&body)?));
    }
    match serde_json::from_str::<DeviceCodeError>(&body) {
        Ok(err) if err.error == "authorization_pending" => Ok(Reply::Pending),
        Ok(err) if err.error == "slow_down" => Ok(Reply::SlowDown),
        Ok(err) if err.error == "expired_token" => {
            Err(ApiError::Other("device code expired".to_owned()))
        }
        Ok(err) if err.error == "authorization_declined" => {
            Err(ApiError::Other("login declined by user".to_owned()))
        }
        Ok(err) => Err(ApiError::Other(format!("login failed: {}", err.error))),
        // The endpoint answered with something that is not an OAuth error.
        Err(_) => Err(ApiError::Status(status, body)),
    }
}

/// What a `/token` answer means for the polling loop.
enum Reply {
    Token(auth::MicrosoftToken),
    /// The user has not finished signing in yet.
    Pending,
    /// The endpoint wants fewer requests.
    SlowDown,
}

/// Polls `/token` at `interval` until success, expiry, or user decline.
pub async fn poll_for_token(
    clients: &client::Clients,
    client_id: &str,
    device_code: &str,
    interval: u64,
    expires_in: u64,
) -> Result<auth::MicrosoftToken> {
    let client_id = client_id.to_owned();
    let device_code = device_code.to_owned();
    let clients = clients.clone();
    runtime::run(async move {
        let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(expires_in);
        let mut wait = tokio::time::Duration::from_secs(interval.max(1));

        loop {
            tokio::time::sleep(wait).await;
            if tokio::time::Instant::now() >= deadline {
                return Err(ApiError::Other("device code expired".to_owned()));
            }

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
            match read_reply(status, body)? {
                Reply::Token(token) => return Ok(token),
                Reply::Pending => {}
                Reply::SlowDown => wait += SLOW_DOWN_STEP,
            }
        }
    })
    .await
}

/// Silently exchanges a refresh token for a new MSA token.
pub async fn refresh_token(
    clients: &client::Clients,
    client_id: &str,
    refresh_token: &str,
) -> Result<auth::MicrosoftToken> {
    let client_id = client_id.to_owned();
    let refresh_token = refresh_token.to_owned();
    let clients = clients.clone();
    runtime::run(async move {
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

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::StatusCode;

    fn reply(error: &str) -> Result<Reply> {
        read_reply(StatusCode::BAD_REQUEST, format!(r#"{{"error":"{error}"}}"#))
    }

    #[test]
    fn a_success_body_carries_the_token() {
        let body = r#"{"access_token":"msa","expires_in":3600,"token_type":"Bearer"}"#;
        match read_reply(StatusCode::OK, body.to_owned()).unwrap() {
            Reply::Token(token) => assert_eq!(token.access_token, "msa"),
            _ => panic!("a 200 must carry a token"),
        }
    }

    #[test]
    fn pending_and_slow_down_ask_for_another_poll() {
        assert!(matches!(
            reply("authorization_pending").unwrap(),
            Reply::Pending
        ));
        assert!(matches!(reply("slow_down").unwrap(), Reply::SlowDown));
    }

    #[test]
    fn a_refusal_ends_the_login() {
        for (error, expected) in [
            ("expired_token", "expired"),
            ("authorization_declined", "declined"),
            ("bad_verification_code", "login failed"),
        ] {
            let Err(err) = reply(error) else {
                panic!("{error} must end the login")
            };
            assert!(
                err.to_string().contains(expected),
                "{error} should read as {expected}, got: {err}"
            );
        }
    }

    #[test]
    fn a_body_that_is_not_an_oauth_error_keeps_its_status() {
        let Err(err) = read_reply(StatusCode::INTERNAL_SERVER_ERROR, "<html>".to_owned()) else {
            panic!("a body that is not an OAuth error must end the login")
        };
        assert!(
            matches!(&err, ApiError::Status(status, body)
                if *status == StatusCode::INTERNAL_SERVER_ERROR && body == "<html>"),
            "got: {err}"
        );
    }
}
