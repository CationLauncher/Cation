//! Java runtime install against a wiremock server.
//!
//! A separate test binary keeps this from sharing the process-global API base
//! URL latched by `api.rs`; one shared server serves every case, because that
//! URL can only be set once per process.

#![allow(unsafe_code)]

use cation_core::java::provider::Installed;
use cation_core::java::provider::{self, Offer};
use cation_core::launcher::HostInfo;
use cation_core::net::client;
use tokio::sync::OnceCell;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const JAVA_BIN: &[u8] = b"#!/bin/sh\necho java\n";
const README: &[u8] = b"readme bytes";
const LINK_TARGET: &[u8] = b"shared license";

static SERVER: OnceCell<MockServer> = OnceCell::const_new();

/// Installs through the provider, which is the path the download page takes.
async fn install_component(
    root: &std::path::Path,
    component: &str,
    host: &HostInfo,
    progress: Option<cation_core::net::jobs::OnProgress>,
) -> Result<Installed, String> {
    let offer = Offer {
        id: component.to_owned(),
        major: 0,
        version: String::new(),
        size: 0,
        native: true,
        installed: false,
        reference: component.to_owned(),
    };
    provider::find("mojang")
        .ok_or_else(|| "no mojang provider".to_owned())?
        .install(root, &offer, host, progress)
        .await
        .map_err(|err| err.to_string())
}

/// Shared server with every mock mounted once.
async fn server() -> &'static MockServer {
    SERVER
        .get_or_init(|| async {
            let server = MockServer::start().await;
            // SAFETY: runs once before any request is in flight.
            unsafe {
                std::env::set_var(client::ENV_API_BASE_URL, server.uri());
            }
            client::init("").unwrap();
            mount(&server).await;
            server
        })
        .await
}

fn sha1_hex(input: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    use std::fmt::Write as _;
    let mut hasher = Sha1::new();
    hasher.update(input);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in &digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// LZMA-compresses `input` the way Mojang stores its objects.
fn lzma(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    lzma_rs::lzma_compress(&mut std::io::Cursor::new(input), &mut out).unwrap();
    out
}

/// Manifest paths sit under the platform's layout: macOS nests everything in
/// `jre.bundle/Contents/Home`.
/// Layout the manifest uses for the host under test.
///
/// The fixture host is Windows, so it never nests the runtime; a macOS-shaped
/// manifest would be tested by passing a macOS host instead.
fn root_prefix() -> &'static str {
    ""
}

fn manifest_body() -> serde_json::Value {
    let java_lzma = lzma(JAVA_BIN);
    let readme_lzma = lzma(README);
    let prefix = root_prefix();
    serde_json::json!({
        "files": {
            format!("{prefix}bin"): { "type": "directory" },
            format!("{prefix}bin/java"): {
                "type": "file",
                "executable": true,
                "downloads": {
                    "lzma": { "sha1": sha1_hex(&java_lzma), "size": java_lzma.len(), "url": format!("/objects/{}", sha1_hex(&java_lzma)) },
                    "raw": { "sha1": sha1_hex(JAVA_BIN), "size": JAVA_BIN.len(), "url": format!("/objects/{}", sha1_hex(JAVA_BIN)) }
                }
            },
            format!("{prefix}readme.txt"): {
                "type": "file",
                "executable": false,
                "downloads": {
                    "lzma": { "sha1": sha1_hex(&readme_lzma), "size": readme_lzma.len(), "url": format!("/objects/{}", sha1_hex(&readme_lzma)) },
                    "raw": { "sha1": sha1_hex(README), "size": README.len(), "url": format!("/objects/{}", sha1_hex(README)) }
                }
            },
            // Only a plain body, so the raw branch is covered too.
            format!("{prefix}shared.txt"): {
                "type": "file",
                "executable": false,
                "downloads": {
                    "raw": { "sha1": sha1_hex(LINK_TARGET), "size": LINK_TARGET.len(), "url": format!("/objects/{}", sha1_hex(LINK_TARGET)) }
                }
            },
            format!("{prefix}legal/copy.txt"): { "type": "link", "target": "../shared.txt" }
        }
    })
}

async fn mount(server: &MockServer) {
    let java_lzma = lzma(JAVA_BIN);
    let readme_lzma = lzma(README);
    let manifest = serde_json::to_vec(&manifest_body()).unwrap();

    // The keys are real platform names, so the host lookup path is exercised.
    let index = serde_json::json!({
        "windows-x64": {
            "test-runtime": [{
                "manifest": { "sha1": sha1_hex(&manifest), "size": manifest.len(),
                              "url": format!("{}/manifest.json", server.uri()) },
                "version": { "name": "21.0.13.1-1", "released": "2026-11-30T12:06:29+00:00" }
            }],
            "broken-runtime": [],
            // Declared but empty, to cover a component with no candidates.
            "empty-runtime": []
        }
    });
    Mock::given(method("GET"))
        .and(path(
            "/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(index))
        .mount(server)
        .await;

    Mock::given(method("GET"))
        .and(path("/manifest.json"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(manifest))
        .mount(server)
        .await;

    for body in [&java_lzma, &readme_lzma] {
        Mock::given(method("GET"))
            .and(path(format!("/objects/{}", sha1_hex(body))))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.clone()))
            .mount(server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path(format!("/objects/{}", sha1_hex(LINK_TARGET))))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(LINK_TARGET))
        .mount(server)
        .await;
}

#[tokio::test]
async fn installs_and_decodes_compressed_bodies() {
    server().await;
    let root = std::env::temp_dir().join(format!("cation-java-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    let host = HostInfo::new("windows", "10.0", "amd64");
    let outcome = install_component(&root, "test-runtime", &host, None)
        .await
        .unwrap();
    assert_eq!(outcome.files, 3, "two compressed files and one plain");

    // The install root repeats the component name.
    let install_root = root
        .join("runtime")
        .join("test-runtime")
        .join("windows-x64")
        .join("test-runtime");
    assert_eq!(
        std::fs::read(install_root.join(format!("{}readme.txt", root_prefix()))).unwrap(),
        README,
        "a compressed body decodes to the raw bytes"
    );
    assert_eq!(
        std::fs::read(install_root.join(format!("{}shared.txt", root_prefix()))).unwrap(),
        LINK_TARGET,
        "a file without a compressed variant is fetched as it is"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        use std::path::Path;
        let bin = install_root.join(format!("{}bin/java", root_prefix()));
        assert_eq!(std::fs::read(&bin).unwrap(), JAVA_BIN);
        let mode = std::fs::metadata(&bin).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "the executable bit is set");

        let link = install_root.join(format!("{}legal/copy.txt", root_prefix()));
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "a link entry becomes a symlink"
        );
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            Path::new("../shared.txt")
        );
    }

    // A link has to reach the file it names, on every platform.
    let link = install_root.join(format!("{}legal/copy.txt", root_prefix()));
    assert_eq!(
        std::fs::read(&link).expect("the link resolves to its target"),
        LINK_TARGET
    );

    let cache = install_root.parent().unwrap().join("test-runtime.sha1");
    let text = std::fs::read_to_string(&cache).unwrap();
    assert!(text.contains("readme.txt /#// "), "cache records the file");

    // A second install fetches nothing.
    let again = install_component(&root, "test-runtime", &host, None)
        .await
        .unwrap();
    assert_eq!(again.bytes, 0, "nothing is downloaded the second time");
    assert_eq!(again.files, 0);

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn an_unknown_component_fails_without_touching_disk() {
    let _ = server().await;
    let root = std::env::temp_dir().join(format!("cation-java-miss-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    let host = HostInfo::new("windows", "10.0", "amd64");
    let err = install_component(&root, "absent-runtime", &host, None)
        .await
        .unwrap_err();
    assert!(err.contains("absent-runtime"), "got: {err}");
    assert!(!root.exists(), "nothing was created");
}

#[tokio::test]
async fn an_arm64_host_falls_back_to_the_x64_build() {
    let _ = server().await;
    let root = std::env::temp_dir().join(format!("cation-java-arm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    // windows-arm64 is absent from the index, so the x64 entry has to be used.
    let host = HostInfo::new("windows", "10.0", "aarch64");
    let outcome = install_component(&root, "test-runtime", &host, None)
        .await
        .unwrap();
    assert_eq!(outcome.files, 3);
    let install_root = root
        .join("runtime")
        .join("test-runtime")
        .join("windows-x64")
        .join("test-runtime");
    assert!(install_root.is_dir(), "the x64 build was installed");

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn a_component_with_no_candidates_fails() {
    let _ = server().await;
    let root = std::env::temp_dir().join(format!("cation-java-empty-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    let host = HostInfo::new("windows", "10.0", "amd64");
    let err = install_component(&root, "empty-runtime", &host, None)
        .await
        .unwrap_err();
    assert!(err.contains("empty-runtime"), "got: {err}");
    assert!(!root.exists(), "nothing was created");
}
