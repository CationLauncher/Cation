//! Vanilla install end-to-end against a wiremock server.
//!
//! The file is not called `install.rs`: Windows treats an executable whose name
//! contains `install` as a setup program and refuses to start it without
//! elevation, which would break `cargo test` on that platform.
//!
//! A separate test binary keeps this from sharing the shared server in
//! `api.rs`, since the API base URL is process-global. The tests within this
//! binary share that same global, so `serial()` guards each of them.

mod common;

use cation_core::launcher::{HostInfo, install_remote};
use common::{TempDir, json, serial, set_api_base, sha1_hex};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const JAR: &[u8] = b"client-jar";
const LIB: &[u8] = b"library-jar";
const NATIVE: &[u8] = b"native-jar";
const ASSET: &[u8] = b"asset-bytes";
const LOG_CONFIG: &[u8] = b"log-config";

/// Mounts every endpoint of a complete version. Returns the temp game dir.
///
/// `flaky_jar_attempts` serves that many 503s for the client jar before the
/// real body, to exercise the retry loop.
async fn mount_with(
    server: &MockServer,
    name: &str,
    flaky_jar_attempts: u64,
    jar_body: &'static [u8],
) -> TempDir {
    // Asset objects are addressed by the SHA1 of their bytes.
    let asset_hash = sha1_hex(ASSET);
    // Two names, one object: pre-1.6 indexes list a sound under `sound/` and
    // `newsound/`. Only one download may result.
    let asset_index = serde_json::json!({
        "objects": {
            "minecraft/sounds/a.ogg": { "hash": asset_hash, "size": ASSET.len() },
            "minecraft/sounds/old/a.ogg": { "hash": asset_hash, "size": ASSET.len() }
        }
    });
    let asset_index_body = serde_json::to_vec(&asset_index).unwrap();

    let version = serde_json::json!({
        "id": "1.21-test", "type": "release", "mainClass": "Main", "assets": "1.21-test",
        "downloads": { "client": {
            "url": format!("{}/client.jar", server.uri()),
            "sha1": sha1_hex(JAR), "size": JAR.len()
        }},
        "assetIndex": {
            "id": "1.21-test", "sha1": sha1_hex(&asset_index_body),
            "size": asset_index_body.len(), "totalSize": ASSET.len(),
            "url": format!("{}/index.json", server.uri())
        },
        "logging": { "client": {
            "argument": "-Dlog4j.configurationFile=${path}", "type": "log4j2-xml",
            "file": {
                "id": "1.21-test.xml", "sha1": sha1_hex(LOG_CONFIG),
                "size": LOG_CONFIG.len(), "url": format!("{}/log.xml", server.uri())
            }
        }},
        "libraries": [
            { "name": "org.example:lib:1", "downloads": { "artifact": {
                "path": "org/example/lib/1/lib-1.jar",
                "sha1": sha1_hex(LIB), "size": LIB.len(),
                "url": format!("{}/lib.jar", server.uri())
            }}},
            { "name": "org.example:native:1",
              "natives": { "osx": "natives-osx", "windows": "natives-windows" },
              "downloads": { "classifiers": { "natives-osx": {
                  "path": "org/example/native/1/native-osx.jar",
                  "sha1": sha1_hex(NATIVE), "size": NATIVE.len(),
                  "url": format!("{}/native.jar", server.uri())
              }, "natives-windows": {
                  "path": "org/example/native/1/native-windows.jar",
                  "sha1": "unused", "size": 6,
                  "url": format!("{}/native-windows.jar", server.uri())
              }}}},
            // Skipped: only allowed on Windows.
            { "name": "org.example:windows-only:1",
              "rules": [{ "action": "allow", "os": { "name": "windows" } }],
              "downloads": { "artifact": {
                  "path": "org/example/win/1/win.jar", "sha1": "unused", "size": 1,
                  "url": format!("{}/win.jar", server.uri())
              }}}
        ]
    });
    let version_body = serde_json::to_vec(&version).unwrap();

    Mock::given(method("GET"))
        .and(path("/mc/game/version_manifest_v2.json"))
        .respond_with(json(serde_json::json!({
            "latest": { "release": "1.21-test", "snapshot": "1.21-test" },
            "versions": [{
                "id": "1.21-test", "type": "release",
                "url": format!("{}/v1.21-test.json", server.uri()),
                "time": "2024-06-13T10:00:00+00:00",
                "releaseTime": "2024-06-13T10:00:00+00:00",
                "sha1": sha1_hex(&version_body), "complianceLevel": 1
            }]
        })))
        .mount(server)
        .await;
    let bodies: [(&str, Vec<u8>); 6] = [
        ("/v1.21-test.json", version_body),
        ("/client.jar", jar_body.to_vec()),
        ("/lib.jar", LIB.to_vec()),
        ("/native.jar", NATIVE.to_vec()),
        ("/index.json", asset_index_body),
        ("/log.xml", LOG_CONFIG.to_vec()),
    ];
    for (route, body) in bodies {
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body))
            .mount(server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path(format!("/{}/{}", &asset_hash[..2], asset_hash)))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(ASSET))
        .mount(server)
        .await;

    if flaky_jar_attempts > 0 {
        Mock::given(method("GET"))
            .and(path("/client.jar"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(flaky_jar_attempts)
            .with_priority(1)
            .mount(server)
            .await;
    }

    TempDir::new("cation-install", name)
}

async fn mount(server: &MockServer, name: &str) -> TempDir {
    mount_with(server, name, 0, JAR).await
}

fn host() -> HostInfo {
    HostInfo::new("osx", "15.2.0", "x64")
}

#[tokio::test]
async fn installs_every_file_and_reports_progress() {
    let _guard = serial().await;
    let server = MockServer::start().await;
    let game_dir = mount(&server, "full").await;
    set_api_base(&server.uri(), "");

    let (sender, receiver) = smol::channel::unbounded();
    let outcome = install_remote(
        game_dir.path().to_path_buf(),
        "1.21-test".to_owned(),
        host(),
        Some(sender),
    )
    .await
    .unwrap();
    // Client jar, one library, one native, one asset and the log config. The
    // asset counts once even though the index names it twice.
    assert_eq!(outcome.files, 5);

    let version = game_dir.path().join("versions/1.21-test");
    assert!(version.join("1.21-test.json").is_file());
    assert!(version.join("1.21-test.jar").is_file());
    assert!(
        game_dir
            .path()
            .join("libraries/org/example/lib/1/lib-1.jar")
            .is_file()
    );
    assert!(
        game_dir
            .path()
            .join("libraries/org/example/native/1/native-osx.jar")
            .is_file()
    );
    assert!(
        !game_dir
            .path()
            .join("libraries/org/example/win/1/win.jar")
            .exists(),
        "others-platform libraries must be skipped"
    );
    assert!(
        game_dir
            .path()
            .join("assets/indexes/1.21-test.json")
            .is_file()
    );
    let asset_path = game_dir
        .path()
        .join("assets/objects")
        .join(&sha1_hex(ASSET)[..2])
        .join(sha1_hex(ASSET));
    assert!(asset_path.is_file());
    assert!(
        game_dir
            .path()
            .join("assets/log_configs/1.21-test.xml")
            .is_file()
    );

    // Progress ends at 100% on Done.
    let mut last = None;
    while let Ok(progress) = receiver.try_recv() {
        last = Some(progress);
    }
    let last = last.expect("progress was reported");
    assert!((last.percent() - 100.).abs() < f32::EPSILON);
}

#[tokio::test]
async fn a_repeat_install_fetches_nothing() {
    let _guard = serial().await;
    let server = MockServer::start().await;
    let game_dir = mount(&server, "repeat").await;
    set_api_base(&server.uri(), "");

    let first = install_remote(
        game_dir.path().to_path_buf(),
        "1.21-test".to_owned(),
        host(),
        None,
    )
    .await
    .unwrap();
    assert!(first.bytes > 0);
    let second = install_remote(
        game_dir.path().to_path_buf(),
        "1.21-test".to_owned(),
        host(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(second.bytes, 0, "existing files are not downloaded again");
    assert!(
        game_dir
            .path()
            .join("versions/1.21-test/1.21-test.jar")
            .is_file(),
        "the client jar is kept"
    );
}

#[tokio::test]
async fn a_transient_failure_is_retried() {
    let _guard = serial().await;
    let server = MockServer::start().await;
    // Two 503s, then the real body: within the three attempts allowed.
    let game_dir = mount_with(&server, "retry", 2, JAR).await;
    set_api_base(&server.uri(), "");

    let outcome = install_remote(
        game_dir.path().to_path_buf(),
        "1.21-test".to_owned(),
        host(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(outcome.files, 5);
    assert!(
        game_dir
            .path()
            .join("versions/1.21-test/1.21-test.jar")
            .is_file(),
        "the retry produced the jar"
    );
}

#[tokio::test]
async fn a_checksum_mismatch_is_not_retried() {
    let _guard = serial().await;
    let server = MockServer::start().await;
    // Same length as JAR, so the download completes and only the checksum
    // disagrees; a short body would fail on length instead.
    let game_dir = mount_with(&server, "badsum", 0, b"client-jaz").await;
    set_api_base(&server.uri(), "");

    let err = install_remote(
        game_dir.path().to_path_buf(),
        "1.21-test".to_owned(),
        host(),
        None,
    )
    .await
    .unwrap_err();
    assert!(
        err.to_string().to_lowercase().contains("sha1"),
        "a mismatch surfaces as a checksum error, got: {err}"
    );
}

#[tokio::test]
async fn reports_an_unknown_version() {
    let _guard = serial().await;
    let server = MockServer::start().await;
    let game_dir = mount(&server, "missing").await;
    set_api_base(&server.uri(), "");

    let err = install_remote(
        game_dir.path().to_path_buf(),
        "0.0-missing".to_owned(),
        host(),
        None,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("0.0-missing"));
}
