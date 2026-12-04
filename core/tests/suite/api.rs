//! HTTP integration tests using wiremock.
//!
//! One shared mock server answers every endpoint; tests cover status checks,
//! URL encoding, SHA1 verification, deserialization, the login chain, and
//! execution from a non-Tokio executor.

use crate::common::{clients_for, json, sha1_hex};
use cation_core::net::client::Clients;
use tokio::sync::OnceCell;
use wiremock::matchers::{body_string_contains, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

static SERVER: OnceCell<MockServer> = OnceCell::const_new();

/// Shared server with every mock mounted once; each test takes its own pools.
async fn server() -> &'static MockServer {
    SERVER
        .get_or_init(|| async {
            let server = MockServer::start().await;
            mount_all(&server).await;
            server
        })
        .await
}

/// Pools pointed at [`server`], owned by the caller so tests stay independent.
async fn api() -> Clients {
    clients_for(server().await, "test-api-key")
}

fn version_body() -> &'static str {
    r#"{"id":"1.21","mainClass":"Main","assets":"1.21","type":"release"}"#
}

async fn mount_all(server: &MockServer) {
    mount_mojang(server).await;
    mount_curseforge(server).await;
    mount_forge(server).await;
    mount_auth(server).await;
}

async fn mount_mojang(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/mc/game/version_manifest_v2.json"))
        .respond_with(json(serde_json::json!({
            "latest": { "release": "1.21", "snapshot": "24w21a" },
            "versions": [
                { "id": "1.20", "type": "release", "url": "https://example/1.20.json",
                  "time": "2023-06-07T10:00:00+00:00", "releaseTime": "2023-06-07T10:00:00+00:00",
                  "sha1": "abc", "complianceLevel": 1 },
                { "id": "1.21", "type": "release",
                  "url": format!("{}/v1.21.json", server.uri()),
                  "time": "2024-06-13T10:00:00+00:00", "releaseTime": "2024-06-13T10:00:00+00:00",
                  "sha1": sha1_hex(version_body().as_bytes()), "complianceLevel": 1 }
            ]
        })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.21.json"))
        .respond_with(ResponseTemplate::new(200).set_body_string(version_body()))
        .mount(server)
        .await;
}

async fn mount_curseforge(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/v1/mods/search"))
        .and(query_param("searchFilter", "Create: Ratatouille"))
        .and(query_param("gameId", "432"))
        .and(query_param("index", "0"))
        .and(query_param("pageSize", "50"))
        .and(header("x-api-key", "test-api-key"))
        .respond_with(json(serde_json::json!({
            "data": [{ "id": 1, "name": "Create", "slug": "create", "summary": "..." }],
            "pagination": { "index": 0, "pageSize": 50, "resultCount": 1, "totalCount": 1 }
        })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/categories"))
        .respond_with(ResponseTemplate::new(400))
        .mount(server)
        .await;
}

async fn mount_forge(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/net/minecraftforge/forge/maven-metadata.xml"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            r#"<?xml version="1.0"?><metadata>
                <groupId>net.minecraftforge</groupId><artifactId>forge</artifactId>
                <versioning><versions>
                  <version>1.20.1-47.2.0</version>
                  <version>1.19.2-43.2.0</version>
                </versions></versioning></metadata>"#,
        ))
        .mount(server)
        .await;
}

async fn mount_auth(server: &MockServer) {
    // A distinct client id drives the failure path.
    Mock::given(method("POST"))
        .and(path("/consumers/oauth2/v2.0/devicecode"))
        .and(body_string_contains("client_id=fail-client"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/consumers/oauth2/v2.0/devicecode"))
        .respond_with(json(serde_json::json!({
            "device_code": "dc", "user_code": "ABCD1234",
            "verification_uri": "https://www.microsoft.com/link",
            "expires_in": 900, "interval": 0, "message": "msg"
        })))
        .mount(server)
        .await;

    // Token endpoint: device-code flow and silent refresh.
    Mock::given(method("POST"))
        .and(path("/consumers/oauth2/v2.0/token"))
        .and(body_string_contains("device_code=dc"))
        .respond_with(json(serde_json::json!({
            "access_token": "msa", "refresh_token": "new-refresh",
            "expires_in": 3600, "token_type": "Bearer"
        })))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/consumers/oauth2/v2.0/token"))
        .and(body_string_contains("refresh_token=old-refresh"))
        .respond_with(json(serde_json::json!({
            "access_token": "msa", "refresh_token": "rotated",
            "expires_in": 3600, "token_type": "Bearer"
        })))
        .mount(server)
        .await;

    Mock::given(method("POST"))
        .and(path("/user/authenticate"))
        .respond_with(json(serde_json::json!({
            "Token": "xbl", "DisplayClaims": { "xui": [] }
        })))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/xsts/authorize"))
        .respond_with(json(serde_json::json!({
            "Token": "xsts", "DisplayClaims": { "xui": [{ "uhs": "uhs" }] }
        })))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/authentication/login_with_xbox"))
        .respond_with(json(serde_json::json!({
            "access_token": "mc", "expires_in": 3600
        })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/minecraft/profile"))
        .and(header("authorization", "Bearer mc"))
        .respond_with(json(serde_json::json!({ "id": "uuid", "name": "Steve" })))
        .mount(server)
        .await;
}

fn login_sender() -> tokio::sync::watch::Sender<cation_core::net::auth::LoginState> {
    tokio::sync::watch::channel(cation_core::net::auth::LoginState::Idle).0
}

async fn authenticate(
    clients: &Clients,
    client_id: &str,
    refresh: Option<&str>,
) -> cation_core::net::auth::LoginOutcome {
    cation_core::net::auth::authenticate(clients, client_id, refresh, login_sender())
        .await
        .unwrap()
}

#[tokio::test]
async fn version_manifest_and_client_json_with_sha1() {
    let api = api().await;
    let manifest = cation_core::net::minecraft::version_manifest(&api)
        .await
        .unwrap();
    assert_eq!(manifest.latest.release, "1.21");
    assert_eq!(manifest.versions[0].id, "1.21"); // releaseTime descending
    assert!(manifest.find("1.20").is_some());
    assert!(manifest.find("0.0").is_none());

    let client = cation_core::net::minecraft::client_json(&api, "1.21")
        .await
        .unwrap();
    assert_eq!(client.id, "1.21");
    assert_eq!(client.main_class, "Main");
}

#[tokio::test]
async fn curseforge_search_url_encodes_filter() {
    let api = api().await;
    let response = cation_core::net::curseforge::search_mods(
        &api,
        cation_core::models::curseforge::ClassId::Mod,
        "Create: Ratatouille",
        cation_core::models::curseforge::ModsSearchSortField::Featured,
        0,
        50,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(response.data[0].slug, "create");
}

#[tokio::test]
async fn curseforge_non_2xx_returns_none() {
    let api = api().await;
    let result = cation_core::net::curseforge::categories(
        &api,
        cation_core::models::curseforge::ClassId::Mod,
    )
    .await
    .unwrap();
    assert!(result.is_none());
}

#[tokio::test]
async fn forge_metadata_parses_versions() {
    let api = api().await;
    let versions = cation_core::net::forge::forge_versions(&api).await.unwrap();
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].minecraft_version_string, "1.20.1");
    assert_eq!(versions[0].version_string, "47.2.0");
}

#[tokio::test]
async fn request_device_code_reports_user_code() {
    let api = api().await;
    let auth = cation_core::net::auth::device_code::request_device_code(&api, "probe-client")
        .await
        .unwrap();
    assert_eq!(auth.user_code, "ABCD1234");
}

#[tokio::test]
async fn authenticate_failure_sends_failed_state() {
    let api = api().await;
    let (sender, mut receiver) =
        tokio::sync::watch::channel(cation_core::net::auth::LoginState::Idle);
    let result = cation_core::net::auth::authenticate(&api, "fail-client", None, sender).await;
    assert!(result.is_err());
    assert!(matches!(
        *receiver.borrow_and_update(),
        cation_core::net::auth::LoginState::Failed(_)
    ));
}

#[tokio::test]
async fn full_login_chain_returns_profile_and_refresh_token() {
    let api = api().await;
    let (sender, receiver) = tokio::sync::watch::channel(cation_core::net::auth::LoginState::Idle);
    let outcome = cation_core::net::auth::authenticate(&api, "full-client", None, sender)
        .await
        .unwrap();
    assert_eq!(outcome.profile.name, "Steve");
    assert_eq!(outcome.profile.id, "uuid");
    assert_eq!(outcome.refresh_token.as_deref(), Some("new-refresh"));

    // The login screen is driven by the last state the chain published.
    let last = receiver.borrow().clone();
    assert!(
        matches!(last, cation_core::net::auth::LoginState::Succeeded { ref profile } if profile.name == "Steve"),
        "the chain ends by publishing the profile, got: {last:?}"
    );
}

#[tokio::test]
async fn refresh_token_is_reused_for_silent_login() {
    let api = api().await;
    let outcome = authenticate(&api, "refresh-client", Some("old-refresh")).await;
    assert_eq!(outcome.profile.name, "Steve");
    // A new refresh token from the response takes precedence.
    assert_eq!(outcome.refresh_token.as_deref(), Some("rotated"));
}

#[test]
fn works_without_a_tokio_runtime() {
    // Drive the full login chain on a plain executor, as the GUI does.
    futures_lite::future::block_on(async {
        let api = api().await;
        let outcome = authenticate(&api, "full-client", None).await;
        assert_eq!(outcome.profile.name, "Steve");
        assert_eq!(outcome.refresh_token.as_deref(), Some("new-refresh"));
    });
}
