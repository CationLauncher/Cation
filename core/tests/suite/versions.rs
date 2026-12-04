//! Arguments and classpath over real Mojang version documents.
//!
//! The fixtures are the published JSON for one version of each shape: `1.6.1`
//! (`minecraftArguments` and native classifiers), `1.13` (the `arguments`
//! arrays) and `1.21.8` (current). They are committed rather than fetched, so
//! the suite stays offline and a new snapshot cannot turn CI red.

use std::path::{Path, PathBuf};

use cation_core::launcher::{
    HostInfo, LaunchRequest, build_arguments, generate_classpath, match_rules,
};
use cation_core::models::UserType;
use cation_core::models::minecraft::Client;

use crate::common::TempDir;

/// One document per shape, oldest first.
const FIXTURES: [&str; 3] = ["1.6.1", "1.13", "1.21.8"];

fn fixture(id: &str) -> Client {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/suite/fixtures")
        .join(format!("{id}.json"));
    let bytes = std::fs::read(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    serde_json::from_slice(&bytes).unwrap_or_else(|err| panic!("{id} must parse: {err}"))
}

fn host() -> HostInfo {
    HostInfo::new("osx", "15.2.0", "x64")
}

fn request<'a>(instance: &'a Path, root: &'a Path) -> LaunchRequest<'a> {
    LaunchRequest {
        instance,
        java_bin: Path::new("/usr/bin"),
        game_dir: Some(root),
        username: "Steve",
        user_type: UserType::Legacy,
        user_id: "",
        access_token: "",
        max_memory_mb: 2048,
    }
}

/// Splits a classpath on this platform's separator.
fn entries(classpath: &str) -> Vec<PathBuf> {
    let separator = if cfg!(windows) { ';' } else { ':' };
    classpath.split(separator).map(PathBuf::from).collect()
}

#[test]
fn every_shape_parses_into_a_client() {
    for id in FIXTURES {
        let client = fixture(id);
        assert_eq!(client.id, id);
        assert!(!client.main_class.is_empty(), "{id} has no main class");
        assert!(!client.libraries.is_empty(), "{id} has no libraries");
        // A version carries one argument shape or the other, never neither.
        assert!(
            client.arguments.is_some() != client.minecraft_arguments.is_some(),
            "{id} should carry exactly one argument shape"
        );
    }
}

#[test]
fn arguments_cover_both_shapes() {
    let root = TempDir::new("cation-versions", "arguments");
    for id in FIXTURES {
        let client = fixture(id);
        let instance = root.path().join("versions").join(id);
        let args = build_arguments(&request(&instance, root.path()), &client, &host()).unwrap();

        assert!(
            args.contains(&client.main_class),
            "{id} loses its main class"
        );
        assert!(
            args.iter().any(|arg| arg == "Steve"),
            "{id} loses the username"
        );
        assert!(
            args.contains(&"-Xmx2048M".to_owned()),
            "{id} loses the heap size"
        );
        assert!(
            args.iter()
                .any(|arg| arg.starts_with("-Djava.library.path=")),
            "{id} loses the natives directory"
        );

        // The game is always told where to keep its files, in both shapes.
        // `${game_directory}` is the instance the request names, not the root.
        assert!(
            args.iter().any(|arg| arg == "--gameDir"),
            "{id} loses the game directory"
        );
        assert!(
            args.iter()
                .any(|arg| *arg == instance.display().to_string()),
            "{id} points the game somewhere else"
        );

        // Pure computation: the same request gives the same argv.
        assert_eq!(
            args,
            build_arguments(&request(&instance, root.path()), &client, &host()).unwrap(),
            "{id} is not deterministic"
        );
    }
}

#[test]
fn classpath_lists_the_libraries_the_host_can_run() {
    let root = TempDir::new("cation-versions", "classpath");
    for id in FIXTURES {
        let client = fixture(id);
        let classpath = generate_classpath(root.path(), &client, &host()).unwrap();
        let entries = entries(&classpath);

        // Exactly the libraries this host may load, in document order, then the
        // client jar. Set equality, so a dropped or an extra library fails: the
        // rule itself is covered by `match_rules`' own tests, this is the
        // composition.
        let mut expected: Vec<PathBuf> = Vec::new();
        for library in &client.libraries {
            if !match_rules(&library.rules, &[], &host()).unwrap() {
                continue;
            }
            if let Some(artifact) = library.downloads.as_ref().and_then(|d| d.artifact.as_ref()) {
                expected.push(root.path().join("libraries").join(&artifact.path));
            }
        }
        expected.push(
            root.path()
                .join("versions")
                .join(id)
                .join(format!("{id}.jar")),
        );
        assert_eq!(entries, expected, "{id} disagrees with its own document");

        // A path in the document could name anything; the classpath still has
        // to stay inside the game directory and name jars.
        for entry in &entries {
            assert!(
                !entry
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir)),
                "{id} lists a path that climbs: {entry:?}"
            );
            assert_eq!(
                entry.extension().and_then(std::ffi::OsStr::to_str),
                Some("jar"),
                "{id} lists something that is not a jar: {entry:?}"
            );
        }
    }
}
