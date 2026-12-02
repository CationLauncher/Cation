//! Zulu listing and install against a wiremock server.
//!
//! A separate binary keeps this off the API base URL the other integration
//! tests latch. The archive is built in memory and served over HTTP, so a real
//! `.tar.gz` goes through the shipping download and unpack path.

#![allow(unsafe_code)]

use std::io::Write as _;

use cation_core::java::provider::{self, Offer};
use cation_core::launcher::HostInfo;
use cation_core::net::client;
use tokio::sync::OnceCell;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

static SERVER: OnceCell<MockServer> = OnceCell::const_new();

const JAVA_BIN: &[u8] = b"#!/bin/sh\necho java\n";

/// The one server every test shares.
///
/// The client pool latches the base URL on first use, so a second server is
/// unreachable; tests tell their mocks apart by query parameters.
async fn server() -> &'static MockServer {
    SERVER
        .get_or_init(|| async {
            let server = MockServer::start().await;
            // SAFETY: runs once before any request is in flight.
            unsafe {
                std::env::set_var(client::ENV_API_BASE_URL, server.uri());
            }
            client::init("").unwrap();
            server
        })
        .await
}

fn sha256_hex(input: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};
    use std::fmt::Write as _;
    let mut hasher = Sha256::new();
    hasher.update(input);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in &digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Home directory inside the archive for this platform.
///
/// Zulu nests the macOS runtime in `Contents/Home` and puts `bin` at the root
/// everywhere else, which is what the archive below reproduces.
const HOME: &str = if cfg!(target_os = "macos") {
    "Contents/Home/"
} else {
    ""
};

/// What Foojay calls the OS this test runs on.
const FOOJAY_OS: &str = if cfg!(windows) {
    "windows"
} else if cfg!(target_os = "macos") {
    "macos"
} else {
    "linux"
};

/// An OS other than this one, for mocks that must not shadow another test's.
const OTHER_FOOJAY_OS: &str = if cfg!(windows) { "macos" } else { "windows" };

/// What Foojay calls this machine's architecture.
const FOOJAY_ARCH: &str = if cfg!(target_arch = "aarch64") {
    "aarch64"
} else {
    "x64"
};

/// The launcher only looks for the platform's own executable name.
const JAVA: &str = if cfg!(windows) { "java.exe" } else { "java" };

/// A runtime archive in the format this platform installs from.
///
/// Windows installs from `zip`, everything else from `tar.gz`, so the fixture
/// has to follow the host rather than a fixed choice.
fn runtime_archive() -> Vec<u8> {
    let root = "zulu21.54.201-ca-jre21.0.13.1";
    if cfg!(windows) {
        runtime_zip(root)
    } else {
        runtime_tar_gz(root)
    }
}

fn runtime_tar_gz(root: &str) -> Vec<u8> {
    let mut tar_bytes = Vec::new();
    {
        let mut builder = tar::Builder::new(&mut tar_bytes);

        let mut header = tar::Header::new_gnu();
        header.set_size(JAVA_BIN.len() as u64);
        header.set_mode(0o755);
        header.set_mtime(0);
        header.set_cksum();
        builder
            .append_data(&mut header, format!("{root}/{HOME}bin/{JAVA}"), JAVA_BIN)
            .unwrap();

        let mut header = tar::Header::new_gnu();
        header.set_size(0);
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_cksum();
        builder
            .append_data(&mut header, format!("{root}/{HOME}release"), &[][..])
            .unwrap();
        builder.finish().unwrap();
    }
    let mut gz = Vec::new();
    {
        let mut encoder = flate2::write::GzEncoder::new(&mut gz, flate2::Compression::fast());
        encoder.write_all(&tar_bytes).unwrap();
        encoder.finish().unwrap();
    }
    gz
}

fn runtime_zip(root: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let stored: zip::write::SimpleFileOptions =
        zip::write::SimpleFileOptions::default().unix_permissions(0o755);
    zip.start_file(format!("{root}/{HOME}bin/{JAVA}"), stored)
        .unwrap();
    zip.write_all(JAVA_BIN).unwrap();
    let plain: zip::write::SimpleFileOptions =
        zip::write::SimpleFileOptions::default().unix_permissions(0o644);
    zip.start_file(format!("{root}/{HOME}release"), plain)
        .unwrap();
    zip.finish().unwrap().into_inner()
}

/// The detail body for one build.
fn detail_body(archive: &[u8], archive_url: &str) -> serde_json::Value {
    let filename = if cfg!(windows) {
        "zulu21.zip"
    } else {
        "zulu21.tar.gz"
    };
    serde_json::json!({
        "result": [{
            "filename": filename,
            "direct_download_uri": archive_url,
            "checksum": sha256_hex(archive),
            "checksum_type": "sha256"
        }],
        "message": ""
    })
}

/// A listing with one usable build and three that must be dropped.
fn listing_body(id: &str, size: u64) -> serde_json::Value {
    serde_json::json!({
        "result": [{
            "id": id,
            "major_version": 21,
            "java_version": "21.0.13.1+2",
            "size": size,
            "javafx_bundled": false,
            "release_status": "ga",
            "package_type": "jre",
            "archive_type": if cfg!(windows) { "zip" } else { "tar.gz" },
            "operating_system": FOOJAY_OS,
            "architecture": FOOJAY_ARCH
        }, {
            "id": "fx-build",
            "major_version": 21,
            "java_version": "21.0.13.1+1",
            "size": 0,
            "javafx_bundled": true,
            "release_status": "ga"
        }, {
            "id": "unwanted-major",
            "major_version": 9,
            "java_version": "9.0.4",
            "size": 0,
            "javafx_bundled": false,
            "release_status": "ga"
        }, {
            // The API reports -1 for a build with no archive behind it.
            "id": "no-archive",
            "major_version": 21,
            "java_version": "21.0.12+1",
            "size": -1,
            "javafx_bundled": false,
            "release_status": "ga"
        }],
        "message": ""
    })
}

async fn mount(server: &MockServer) {
    let archive = runtime_archive();
    let archive_url = format!("{}/objects/zulu.tar.gz", server.uri());

    let bytes = archive.len() as u64;
    Mock::given(method("GET"))
        .and(path("/disco/v3.0/packages"))
        .and(query_param("distribution", "zulu"))
        .and(query_param("package_type", "jre"))
        .and(query_param("operating_system", FOOJAY_OS))
        .respond_with(ResponseTemplate::new(200).set_body_json(listing_body("usable", bytes)))
        .mount(server)
        .await;

    Mock::given(method("GET"))
        .and(path("/disco/v3.0/ids/usable"))
        .respond_with(ResponseTemplate::new(200).set_body_json(detail_body(&archive, &archive_url)))
        .mount(server)
        .await;

    Mock::given(method("GET"))
        .and(path("/objects/zulu.tar.gz"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(archive))
        .mount(server)
        .await;
}

/// A host that asks Foojay for macOS on arm64.
/// The host the test installs for.
///
/// `install` targets the machine it runs on, so the listing has to describe
/// that same machine or the installed flag would look at another platform.
fn host() -> HostInfo {
    HostInfo::detect()
}

/// A host with another OS and architecture, so its listing cannot be answered
/// by the install test's mock.
fn other_host() -> HostInfo {
    if cfg!(windows) {
        HostInfo::new("osx", "15.2.0", "amd64")
    } else {
        HostInfo::new("windows", "10.0", "amd64")
    }
}

/// A third host, so this listing cannot be answered by another test's mock.
///
/// `install` rebuilds the runtime folder from the host it is given, so the
/// host only has to differ from the other two; it never has to match this
/// machine.
fn unsafe_host() -> HostInfo {
    if cfg!(target_os = "linux") {
        HostInfo::new("osx", "15.2.0", "amd64")
    } else {
        HostInfo::new("linux", "6.8.0", "amd64")
    }
}

/// What Foojay calls the OS of [`unsafe_host`].
fn unsafe_foojay_os() -> &'static str {
    if cfg!(target_os = "linux") {
        "macos"
    } else {
        "linux"
    }
}

/// Platform key of [`unsafe_host`].
fn platform_of_other() -> String {
    cation_core::java::managed::platform_for(&unsafe_host())
}

/// Platform key this host installs under.
fn platform_key() -> String {
    cation_core::java::managed::platform_for(&HostInfo::detect())
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("cation-zulu-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn lists_only_builds_minecraft_can_use() {
    let server = server().await;
    mount(server).await;

    let dir = scratch("list");
    let zulu = provider::find("zulu").unwrap();
    let listed = zulu.available(&dir, &host()).await;

    assert!(!listed.failed);
    let ids: Vec<&str> = listed
        .offers
        .iter()
        .map(|offer| offer.id.as_str())
        .collect();
    assert_eq!(
        ids,
        ["zulu-21"],
        "JavaFX, unused majors and builds with no archive are dropped"
    );
    assert!(!listed.offers[0].installed);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn installs_an_archive_into_the_managed_layout() {
    let server = server().await;
    mount(server).await;

    let dir = scratch("install");
    let zulu = provider::find("zulu").unwrap();
    let listed = zulu.available(&dir, &host()).await;
    let offer: &Offer = &listed.offers[0];

    let installed = zulu
        .install(&dir, offer, &HostInfo::detect(), None)
        .await
        .unwrap();
    // The fixture holds two files: the launcher and the release marker.
    assert_eq!(installed.files, 2, "the count is what the archive unpacked");
    assert_eq!(installed.bytes, offer.size);

    let platform = platform_key();
    let install_root = dir
        .join("runtime")
        .join("zulu-21")
        .join(&platform)
        .join("zulu-21");
    assert_eq!(
        std::fs::read(install_root.join(format!("{HOME}bin/{JAVA}"))).unwrap(),
        JAVA_BIN,
        "the wrapper directory is dropped and the tree is kept"
    );

    let managed = cation_core::java::managed::list(&cation_core::java::runtime_root(&dir));
    assert_eq!(managed.len(), 1);
    assert_eq!(managed[0].component, "zulu-21");
    assert_eq!(managed[0].platform, platform);

    // The listing reports the install once it is on disk.
    let after = zulu.available(&dir, &host()).await;
    assert!(after.offers[0].installed);

    // A second install replaces the tree rather than nesting inside it.
    zulu.install(&dir, offer, &HostInfo::detect(), None)
        .await
        .unwrap();
    let nested = install_root.join("zulu-21");
    assert!(!nested.exists(), "the old tree is replaced, not nested");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_digest_mismatch_leaves_nothing_behind() {
    let server = server().await;
    let dir = scratch("mismatch");

    let archive = runtime_archive();
    let bytes = archive.len() as u64;
    let archive_url = format!("{}/objects/bad.tar.gz", server.uri());
    let mut body = detail_body(&archive, &archive_url);
    body["result"][0]["checksum"] = serde_json::json!(sha256_hex(b"a different body"));

    Mock::given(method("GET"))
        .and(path("/disco/v3.0/packages"))
        .and(query_param("distribution", "zulu"))
        // A listing for another host, so it cannot shadow the install test's.
        .and(query_param("operating_system", OTHER_FOOJAY_OS))
        .respond_with(ResponseTemplate::new(200).set_body_json(listing_body("usable-bad", bytes)))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/disco/v3.0/ids/usable-bad"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/objects/bad.tar.gz"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(archive))
        .mount(server)
        .await;

    let zulu = provider::find("zulu").unwrap();
    // The shared server cannot serve two listings for one host, so this test
    // asks for a different one than the install test.
    let bad_host = other_host();
    let listed = zulu.available(&dir, &bad_host).await;
    let err = zulu
        .install(&dir, &listed.offers[0], &bad_host, None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("SHA-256"), "got: {err}");

    let install_root = dir
        .join("runtime")
        .join("zulu-21")
        .join(cation_core::java::managed::platform_for(&bad_host))
        .join("zulu-21");
    assert!(!install_root.exists(), "no half-installed runtime");
    assert!(
        !install_root.with_extension("tmp").exists(),
        "the staging directory is gone too"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn an_unsupported_host_offers_nothing() {
    let _ = server().await;
    let dir = scratch("unsupported");
    let zulu = provider::find("zulu").unwrap();
    // FreeBSD has no Zulu build, and asking for one must not error out.
    let listed = zulu
        .available(&dir, &HostInfo::new("freebsd", "14.0", "amd64"))
        .await;
    assert_eq!(listed.offers.len(), 0);
    assert!(!listed.failed, "an empty platform is not a failure");

    // Linux ARM has no platform key, so a build installed there would never
    // be found again.
    let arm = zulu
        .available(&dir, &HostInfo::new("linux", "6.8.0", "aarch64"))
        .await;
    assert_eq!(arm.offers.len(), 0);
    assert!(!arm.failed);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn an_unsafe_archive_name_writes_nothing() {
    let server = server().await;
    let dir = scratch("unsafe-name");
    let archive = runtime_archive();
    let escape = format!("{}/objects/escape.tar.gz", server.uri());
    let bytes = archive.len() as u64;

    Mock::given(method("GET"))
        .and(path("/disco/v3.0/packages"))
        .and(query_param("distribution", "zulu"))
        .and(query_param("operating_system", unsafe_foojay_os()))
        .and(query_param("architecture", "x64"))
        .respond_with(ResponseTemplate::new(200).set_body_json(listing_body("escape", bytes)))
        .mount(server)
        .await;
    // The filename climbs out of the staging directory, so it has to be
    // refused before anything is written.
    Mock::given(method("GET"))
        .and(path("/disco/v3.0/ids/escape"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "result": [{
                "filename": "../../escape.tar.gz",
                "direct_download_uri": escape,
                "checksum": sha256_hex(&archive),
                "checksum_type": "sha256"
            }]
        })))
        .mount(server)
        .await;

    let zulu = provider::find("zulu").unwrap();
    let listed = zulu.available(&dir, &unsafe_host()).await;
    let err = zulu
        .install(&dir, &listed.offers[0], &unsafe_host(), None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("unsafe"), "got: {err}");

    // Only the empty staging path is left behind; nothing is installed and the
    // archive never lands outside it.
    let install_root = dir
        .join("runtime")
        .join("zulu-21")
        .join(platform_of_other())
        .join("zulu-21");
    assert!(!install_root.exists(), "nothing installed");
    assert!(
        !dir.parent().unwrap().join("escape.tar.gz").exists(),
        "the archive did not escape the staging directory"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn every_provider_is_reachable() {
    let all = provider::all();
    assert!(!all.is_empty());
    for provider in &all {
        assert_ne!(provider.id(), "");
        assert_ne!(provider.name(), "");
        assert!(provider::find(provider.id()).is_some());
    }
}
