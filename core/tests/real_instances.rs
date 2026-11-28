//! End-to-end checks against real .minecraft version JSON files.
//!
//! Ignored by default (CI has no .minecraft). Run locally with:
//! `cargo test -p cation-core --test real_instances -- --ignored --nocapture`

use std::path::{Path, PathBuf};

use cation_core::launcher::{
    HostInfo, LaunchRequest, build_arguments, discover_instances, generate_classpath, launch,
    read_client,
};
use cation_core::models::UserType;

fn root() -> Option<PathBuf> {
    let path = dirs::data_local_dir()?.join("minecraft");
    path.join("versions").is_dir().then_some(path)
}

fn host() -> HostInfo {
    HostInfo::new("osx", "27.0", "x64")
}

fn instances(root: &Path) -> Vec<(PathBuf, cation_core::models::minecraft::Client)> {
    discover_instances(root)
        .iter()
        .map(|path| {
            let (_, client) = read_client(path).unwrap();
            (path.clone(), client)
        })
        .collect()
}

fn request<'a>(instance: &'a Path, root: &'a Path, username: &'a str) -> LaunchRequest<'a> {
    LaunchRequest {
        instance,
        java_bin: Path::new("/usr/bin"),
        game_dir: Some(root),
        username,
        user_type: UserType::Legacy,
        user_id: "",
        access_token: "",
        max_memory_mb: 2048,
    }
}

#[test]
#[ignore = "requires a local .minecraft installation"]
fn parses_all_real_version_jsons() {
    let Some(root) = root() else {
        eprintln!("no local .minecraft, skipped");
        return;
    };
    let all = instances(&root);
    assert!(!all.is_empty(), "no complete instances found");

    let mut legacy = 0;
    let mut modern = 0;
    for (path, client) in &all {
        assert!(!client.id.is_empty(), "empty id in {path:?}");
        assert!(!client.main_class.is_empty(), "empty mainClass in {path:?}");
        modern += usize::from(client.arguments.is_some());
        legacy += usize::from(client.minecraft_arguments.is_some());
        eprintln!("  {:>10}: {} libraries", client.id, client.libraries.len());
    }
    assert!(legacy > 0, "expected at least one legacy version");
    assert!(modern > 0, "expected at least one 1.13+ version");
}

#[test]
#[ignore = "requires a local .minecraft installation"]
fn builds_arguments_and_classpath_for_every_real_instance() {
    let Some(root) = root() else {
        eprintln!("no local .minecraft, skipped");
        return;
    };
    let sep = if cfg!(windows) { ';' } else { ':' };
    for (instance, client) in instances(&root) {
        let req = request(&instance, &root, "Steve");
        let args = build_arguments(&req, &client, &host()).unwrap();
        assert!(args.contains(&client.main_class));
        assert!(args.iter().any(|a| a == "Steve"));
        assert!(args.iter().any(|a| a == "-Xmx2048M"));
        assert!(
            args.iter()
                .any(|a| a.contains(&format!("{}.jar", client.id)))
        );

        // Pure computation: repeated calls agree without filesystem side effects.
        assert_eq!(args, build_arguments(&req, &client, &host()).unwrap());

        // Every classpath entry exists in a real installation.
        let classpath = generate_classpath(&root, &client, &host()).unwrap();
        let missing: Vec<_> = classpath
            .split(sep)
            .filter(|entry| !Path::new(entry).is_file())
            .collect();
        assert!(missing.is_empty(), "missing classpath entries: {missing:?}");
        eprintln!(
            "  {:>10}: {} argv, {} classpath entries",
            client.id,
            args.len(),
            classpath.split(sep).count()
        );
    }
}

#[test]
#[ignore = "requires a local .minecraft and JVM; spawns then kills the game process"]
fn launches_real_jvm_then_kills_it() {
    let Some(root) = root() else {
        eprintln!("no local .minecraft, skipped");
        return;
    };
    let instance = root.join("versions/1.21.8");
    let mut child = launch(
        &request(&instance, &root, "CationProbe"),
        &HostInfo::detect(),
    )
    .unwrap();
    eprintln!("spawned JVM pid={:?}", child.id());
    // Kill immediately so no game window opens.
    let _ = child.kill();
}
