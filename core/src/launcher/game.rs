//! Launch arguments, classpath, and JVM startup.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use crate::config::{LAUNCHER_NAME, LAUNCHER_VERSION};
use crate::launcher::instance::ensure_work_dirs;
use crate::models::UserType;
use crate::models::minecraft::{Argument, Client, Rule};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum LaunchError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to parse version json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("failed to open native jar: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("invalid rule regex: {0}")]
    Regex(#[from] regex::Error),
    #[error("version {0} has neither arguments nor minecraftArguments")]
    NoArguments(String),
    #[error("unsafe entry path in native jar: {0}")]
    UnsafePath(String),
}

/// Host info used by `MatchRules` OS checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInfo {
    /// Minecraft OS name: `osx` / `windows` / `linux`.
    pub os_name: &'static str,
    /// Operating system version, in the form the manifest's `os.version`
    /// patterns are written for.
    pub os_version: String,
    /// CPU architecture: `amd64` / `aarch64` / `x86`.
    pub os_arch: &'static str,
}

impl HostInfo {
    pub fn detect() -> Self {
        Self {
            os_name: if cfg!(target_os = "macos") {
                "osx"
            } else if cfg!(windows) {
                "windows"
            } else {
                "linux"
            },
            os_version: os_version(),
            os_arch: if cfg!(target_arch = "x86_64") {
                "amd64"
            } else if cfg!(target_arch = "aarch64") {
                "aarch64"
            } else if cfg!(target_arch = "x86") {
                "x86"
            } else {
                std::env::consts::ARCH
            },
        }
    }

    /// Constructor for tests.
    pub fn new(os_name: &'static str, os_version: &str, os_arch: &'static str) -> Self {
        Self {
            os_name,
            os_version: os_version.to_owned(),
            os_arch,
        }
    }
}

#[cfg(target_os = "macos")]
fn platform_os_version() -> String {
    std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist")
        .map(|plist| parse_plist_product_version(&plist).unwrap_or_default())
        .unwrap_or_default()
}

/// Reads `ProductVersion` out of a property list's top-level dict.
#[cfg(target_os = "macos")]
fn parse_plist_product_version(plist: &str) -> Option<String> {
    use quick_xml::Reader;
    use quick_xml::events::Event;

    let mut reader = Reader::from_str(plist);
    reader.config_mut().trim_text(true);

    let mut tag = String::new();
    // A `<key>ProductVersion</key>` is followed by its `<string>` value.
    let mut expecting_value = false;
    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => {
                event.local_name().as_ref().clone_into(&mut tag);
            }
            Ok(Event::Text(text)) => {
                let text = text.xml_content(quick_xml::XmlVersion::Implicit1_0);
                match tag.as_str() {
                    "key" if text.trim() == "ProductVersion" => expecting_value = true,
                    "string" if expecting_value => return Some(text.trim().to_owned()),
                    _ => {}
                }
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
}

#[cfg(target_os = "linux")]
fn platform_os_version() -> String {
    std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|text| text.trim().to_owned())
        .unwrap_or_default()
}

#[cfg(windows)]
#[allow(unsafe_code)] // FFI: the single `unsafe` call is documented below.
fn platform_os_version() -> String {
    use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
    use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;

    const SIZE: usize = size_of::<OSVERSIONINFOW>();
    // The struct is fixed at 276 bytes; the cast cannot truncate.
    #[allow(clippy::cast_possible_truncation)]
    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: SIZE as u32,
        ..Default::default()
    };
    // SAFETY: `info` is a live stack value whose size field is set as the API
    // requires; the call writes only into it.
    let status = unsafe { RtlGetVersion(&raw mut info) };
    if status != 0 {
        return String::new();
    }
    format!("{}.{}", info.dwMajorVersion, info.dwMinorVersion)
}

fn os_version() -> String {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION.get_or_init(platform_os_version).clone()
}

/// Inputs required to launch a game.
#[derive(Debug, Clone)]
pub struct LaunchRequest<'a> {
    /// `<mc>/versions/<id>` directory.
    pub instance: &'a Path,
    /// Java `bin` directory.
    pub java_bin: &'a Path,
    /// .minecraft root, derived from the instance unless overridden.
    pub game_dir: Option<&'a Path>,
    pub username: &'a str,
    pub user_type: UserType,
    pub user_id: &'a str,
    pub access_token: &'a str,
    pub max_memory_mb: u32,
}

impl LaunchRequest<'_> {
    fn game_dir(&self) -> PathBuf {
        self.game_dir.map_or_else(
            || {
                self.instance
                    .parent()
                    .and_then(Path::parent)
                    .unwrap_or(Path::new("."))
                    .to_path_buf()
            },
            Path::to_path_buf,
        )
    }
}

/// `javaw.exe` on Windows, `java` elsewhere.
pub fn game_executable() -> &'static str {
    if cfg!(windows) { "javaw.exe" } else { "java" }
}

/// Reads and parses `<instance>/<name>.json`.
pub fn read_client(instance: &Path) -> Result<(PathBuf, Client), LaunchError> {
    let name = instance
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| LaunchError::Io(std::io::Error::other("invalid instance path")))?;
    let json_path = instance.join(format!("{name}.json"));
    let mut client: Client = serde_json::from_slice(&std::fs::read(&json_path)?)?;
    // The directory name is the instance identity; the JSON id is only a label.
    name.clone_into(&mut client.id);
    Ok((json_path, client))
}

/// Builds the full JVM argv (pure computation, no filesystem side effects).
///
/// 1.13+ uses `arguments`; older versions use the `minecraftArguments` template.
/// Rule-guarded game arguments are evaluated too.
pub fn build_arguments(
    request: &LaunchRequest<'_>,
    client: &Client,
    host: &HostInfo,
) -> Result<Vec<String>, LaunchError> {
    let game_dir = request.game_dir();
    let classpath = generate_classpath(&game_dir, client, host)?;
    let variables = launch_variables(request, client, &game_dir, &classpath);

    let mut templates: Vec<String> = Vec::new();

    if let Some(arguments) = &client.arguments {
        for arg in &arguments.jvm {
            match arg {
                Argument::Plain(value) => templates.push(value.clone()),
                Argument::Conditional { rules, value } => {
                    if match_rules(rules, &[], host)? {
                        templates.extend(value.as_slice().iter().map(|s| (*s).to_owned()));
                    }
                }
            }
        }
        templates.push(format!("-Xmx{}M", request.max_memory_mb));
        templates.push("${main_class}".to_owned());
        for arg in &arguments.game {
            match arg {
                Argument::Plain(value) => templates.push(value.clone()),
                Argument::Conditional { rules, value } => {
                    if match_rules(rules, &[], host)? {
                        templates.extend(value.as_slice().iter().map(|s| (*s).to_owned()));
                    }
                }
            }
        }
    } else if let Some(minecraft_arguments) = &client.minecraft_arguments {
        templates.extend(
            [
                "-Djava.library.path=${natives_directory}",
                "-Dminecraft.launcher.brand=${launcher_name}",
                "-Dminecraft.launcher.version=${launcher_version}",
                "-cp ${classpath}",
            ]
            .iter()
            .map(|s| (*s).to_owned()),
        );
        templates.push(format!("-Xmx{}M", request.max_memory_mb));
        templates.push("${main_class}".to_owned());
        templates.push(minecraft_arguments.clone());
    } else {
        return Err(LaunchError::NoArguments(client.id.clone()));
    }

    // Substitute variables, then split into argv using shell-like quoting rules.
    let mut words = Vec::new();
    for template in &templates {
        words.extend(split_command_line(&replace_variables(template, &variables)));
    }
    Ok(words)
}

fn quote(value: &str) -> String {
    format!("\"{value}\"")
}

/// Builds the launch variable table.
pub fn launch_variables(
    request: &LaunchRequest<'_>,
    client: &Client,
    game_dir: &Path,
    classpath: &str,
) -> HashMap<&'static str, String> {
    let assets_root = game_dir.join("assets");
    let mut values = HashMap::new();
    values.insert("auth_player_name", request.username.to_owned());
    values.insert("version_name", client.id.clone());
    values.insert(
        "game_directory",
        quote(&request.instance.display().to_string()),
    );
    values.insert(
        "game_assets",
        quote(
            &assets_root
                .join("virtual")
                .join(&client.assets)
                .display()
                .to_string(),
        ),
    );
    values.insert("assets_root", quote(&assets_root.display().to_string()));
    values.insert(
        "assets_index_name",
        client
            .asset_index
            .as_ref()
            .map_or_else(|| "legacy".to_owned(), |index| index.id.clone()),
    );
    values.insert("auth_session", quote(""));
    values.insert("auth_uuid", quote(request.user_id));
    values.insert("auth_access_token", quote(request.access_token));
    values.insert("clientid", quote(""));
    values.insert("auth_xuid", quote(""));
    values.insert("user_type", request.user_type.as_arg().to_owned());
    values.insert("version_type", client.kind.clone());
    values.insert("classpath", quote(classpath));
    values.insert("main_class", client.main_class.clone());
    values.insert("launcher_name", LAUNCHER_NAME.to_owned());
    values.insert("launcher_version", LAUNCHER_VERSION.to_owned());
    values.insert(
        "natives_directory",
        quote(
            &game_dir
                .join("versions")
                .join(&client.id)
                .join("natives")
                .display()
                .to_string(),
        ),
    );
    values
}

/// Substitutes every `${key}`.
pub fn replace_variables<S: std::hash::BuildHasher>(
    template: &str,
    variables: &HashMap<&'static str, String, S>,
) -> String {
    let mut result = template.to_owned();
    for (key, value) in variables {
        result = result.replace(&format!("${{{key}}}"), value);
    }
    result
}

/// Splits a command line with shell-like rules: spaces inside double quotes are
/// literal, and backslashes are preserved for Windows paths.
pub fn split_command_line(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut has_content = false;
    for ch in input.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                has_content = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if has_content {
                    words.push(std::mem::take(&mut current));
                    has_content = false;
                }
            }
            c => {
                current.push(c);
                has_content = true;
            }
        }
    }
    if has_content {
        words.push(current);
    }
    words
}

/// Rule matching. Empty rules allow; `features` is checked against enabled features.
pub fn match_rules(
    rules: &[Rule],
    enabled_features: &[&str],
    host: &HostInfo,
) -> Result<bool, LaunchError> {
    if rules.is_empty() {
        return Ok(true);
    }
    let mut allow = false;
    for rule in rules {
        // A rule applies only when its OS and feature conditions all match.
        let os_match = match &rule.os {
            None => true,
            Some(os) => {
                let name_match = os.name.as_deref().is_none_or(|name| name == host.os_name);
                let version_match = match os.version.as_deref() {
                    None => true,
                    Some(pattern) => regex::Regex::new(pattern)?.is_match(&host.os_version),
                };
                let arch_match = os.arch.as_deref().is_none_or(|arch| arch == host.os_arch);
                name_match && version_match && arch_match
            }
        };
        let features_match = rule.features.as_ref().is_none_or(|features| {
            features.iter().all(|(name, required)| {
                let enabled = enabled_features.contains(&name.as_str());
                enabled == *required
            })
        });
        if os_match && features_match {
            allow = rule.action == "allow";
        }
    }
    Ok(allow)
}

/// Computes the classpath (pure; no directory creation or extraction).
pub fn generate_classpath(
    game_dir: &Path,
    client: &Client,
    host: &HostInfo,
) -> Result<String, LaunchError> {
    let instance_path = game_dir.join("versions").join(&client.id);
    let mut libraries = Vec::new();
    for library in &client.libraries {
        if !match_rules(&library.rules, &[], host)? {
            continue;
        }
        if let Some(downloads) = &library.downloads
            && let Some(artifact) = &downloads.artifact
        {
            libraries.push(game_dir.join("libraries").join(&artifact.path));
        }
    }
    libraries.push(instance_path.join(format!("{}.jar", client.id)));

    let separator = if cfg!(windows) { ";" } else { ":" };
    Ok(libraries
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(separator))
}

/// Extracts matching native jars into `<mc>/versions/<id>/natives`.
/// Called only when launching a game.
pub fn prepare_natives(
    game_dir: &Path,
    client: &Client,
    host: &HostInfo,
) -> Result<(), LaunchError> {
    let natives_path = game_dir.join("versions").join(&client.id).join("natives");
    for library in &client.libraries {
        if !match_rules(&library.rules, &[], host)? {
            continue;
        }
        let Some(downloads) = &library.downloads else {
            continue;
        };
        // Only classifier-based native deps; entries with an artifact are plain jars.
        if downloads.artifact.is_some() {
            continue;
        }
        let Some(classifiers) = &downloads.classifiers else {
            continue;
        };
        let Some(natives) = &library.natives else {
            continue;
        };
        let Some(classifier) = natives.get(host.os_name) else {
            continue;
        };
        let Some(native_artifact) = classifiers.get(classifier) else {
            continue;
        };
        let native_lib_path = game_dir.join("libraries").join(&native_artifact.path);
        if !native_lib_path.is_file() {
            continue;
        }
        extract_natives(
            &native_lib_path,
            &natives_path,
            library
                .extract
                .as_ref()
                .map(|e| e.exclude.as_slice())
                .unwrap_or_default(),
        )?;
    }
    Ok(())
}

/// Extracts a native jar, skipping `META-INF/` and `extract.exclude`, with zip-slip protection.
fn extract_natives(
    jar: &Path,
    natives_path: &Path,
    excludes: &[String],
) -> Result<(), LaunchError> {
    let file = std::fs::File::open(jar)?;
    let mut archive = zip::ZipArchive::new(file)?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let name = entry.name()?.into_owned();
        if name.starts_with("META-INF/") || excludes.iter().any(|e| name.starts_with(e)) {
            continue;
        }
        let Some(destination) = safe_destination(natives_path, &name) else {
            return Err(LaunchError::UnsafePath(name));
        };
        if destination.exists() {
            continue;
        }
        if entry.is_dir() {
            std::fs::create_dir_all(&destination)?;
            continue;
        }
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = std::fs::File::create(&destination)?;
        std::io::copy(&mut entry, &mut out)?;
    }
    Ok(())
}

/// Rejects absolute paths, `..`, and drive prefixes to keep extraction in `natives`.
fn safe_destination(base: &Path, entry_name: &str) -> Option<PathBuf> {
    let relative = Path::new(entry_name);
    if relative.is_absolute() {
        return None;
    }
    if !relative
        .components()
        .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    Some(base.join(relative))
}

/// Starts the JVM process.
///
/// Output is discarded rather than piped: nothing drains the pipes yet, and a full
/// pipe buffer would block the game. The game writes `logs/latest.log` itself.
pub fn launch(
    request: &LaunchRequest<'_>,
    host: &HostInfo,
) -> Result<smol::process::Child, LaunchError> {
    let (_, client) = read_client(request.instance)?;
    let game_dir = request.game_dir();
    ensure_work_dirs(request.instance)?;
    prepare_natives(&game_dir, &client, host)?;
    let args = build_arguments(request, &client, host)?;
    let executable = request.java_bin.join(game_executable());
    let child = smol::process::Command::new(executable)
        .args(&args)
        .current_dir(request.instance)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    Ok(child)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> HostInfo {
        HostInfo::new("osx", "15.2.0", "amd64")
    }

    #[test]
    fn read_client_uses_directory_name_as_id() {
        let root = std::env::temp_dir().join(format!("cation-read-client-{}", std::process::id()));
        let instance = root.join("MyPack");
        std::fs::create_dir_all(&instance).unwrap();
        std::fs::write(
            instance.join("MyPack.json"),
            r#"{"id":"1.21","mainClass":"Main"}"#,
        )
        .unwrap();

        let (_, client) = read_client(&instance).unwrap();
        assert_eq!(client.id, "MyPack");
        let classpath = generate_classpath(&root, &client, &host()).unwrap();
        assert!(classpath.contains("MyPack"));
        assert!(!classpath.contains("1.21"));

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reads_the_product_version_from_the_plist() {
        let plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
	<key>BuildID</key>
	<string>04E08ABC</string>
	<key>ProductBuildVersion</key>
	<string>26B131</string>
	<key>ProductVersion</key>
	<string>27.2.1</string>
	<key>iOSSupportVersion</key>
	<string>27.2</string>
</dict>
</plist>"#;
        assert_eq!(
            parse_plist_product_version(plist).as_deref(),
            Some("27.2.1")
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn similar_plist_keys_are_not_mistaken_for_the_version() {
        let plist = r"<plist><dict>
	<key>ProductUserVisibleVersion</key>
	<string>99.9.9</string>
	<key>ProductVersion</key>
	<string>27.2.1</string>
</dict></plist>";
        assert_eq!(
            parse_plist_product_version(plist).as_deref(),
            Some("27.2.1"),
            "the exact key wins over the lookalike"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_plist_without_the_key_yields_nothing() {
        let plist = r"<plist><dict><key>ProductName</key><string>macOS</string></dict></plist>";
        assert_eq!(parse_plist_product_version(plist), None);
    }

    #[test]
    fn os_version_is_stable_across_calls() {
        let first = HostInfo::detect();
        let second = HostInfo::detect();
        assert_eq!(first.os_version, second.os_version);
        assert_eq!(first.os_arch, second.os_arch);
    }

    #[test]
    fn host_info_matches_the_jvm_spelling() {
        let host = HostInfo::detect();
        assert!(
            ["osx", "windows", "linux"].contains(&host.os_name),
            "unexpected os_name {}",
            host.os_name
        );
        assert!(!host.os_version.is_empty(), "os_version must be detected");
        assert!(
            ["amd64", "aarch64", "x86"].contains(&host.os_arch),
            "os_arch uses the JVM spelling, got {}",
            host.os_arch
        );
    }

    #[test]
    fn splits_quoted_paths_without_mangling_backslashes() {
        let words = split_command_line(r#"-cp "/a b:/c d" -Dfoo="bar baz" --empty "" C:\Users\x"#);
        assert_eq!(
            words,
            vec![
                "-cp",
                "/a b:/c d",
                "-Dfoo=bar baz",
                "--empty",
                "",
                r"C:\Users\x"
            ]
        );
    }

    #[test]
    fn replaces_all_placeholders() {
        let mut vars = HashMap::new();
        vars.insert("main_class", "net.minecraft.client.main.Main".to_owned());
        vars.insert("auth_player_name", "Steve".to_owned());
        assert_eq!(
            replace_variables("${main_class} --username ${auth_player_name}", &vars),
            "net.minecraft.client.main.Main --username Steve"
        );
    }

    #[test]
    fn matches_os_rules() {
        let allow_osx = Rule {
            action: "allow".to_owned(),
            os: Some(crate::models::minecraft::OsInfo {
                name: Some("osx".to_owned()),
                version: None,
                arch: None,
            }),
            features: None,
        };
        assert!(match_rules(std::slice::from_ref(&allow_osx), &[], &host()).unwrap());
        assert!(!match_rules(&[allow_osx], &[], &HostInfo::new("windows", "10.0", "x64")).unwrap());
        assert!(match_rules(&[], &[], &host()).unwrap());
    }

    #[test]
    fn rejects_features_that_are_not_enabled() {
        let mut features = HashMap::new();
        features.insert("is_demo_user".to_owned(), true);
        let rule = Rule {
            action: "allow".to_owned(),
            os: None,
            features: Some(features),
        };
        assert!(!match_rules(std::slice::from_ref(&rule), &[], &host()).unwrap());
        assert!(match_rules(&[rule], &["is_demo_user"], &host()).unwrap());
    }

    #[test]
    fn rejects_zip_slip_paths() {
        assert!(safe_destination(Path::new("/natives"), "lib/x.dll").is_some());
        assert!(safe_destination(Path::new("/natives"), "../evil.dll").is_none());
        assert!(safe_destination(Path::new("/natives"), "/tmp/evil.dll").is_none());
        assert!(safe_destination(Path::new("/natives"), "a/../../evil.dll").is_none());
    }

    #[test]
    fn builds_new_style_arguments() {
        let client: Client = serde_json::from_str(
            r#"{
                "id":"1.21","mainClass":"net.minecraft.client.main.Main","assets":"1.21",
                "type":"release","assetIndex":{"id":"1.21","sha1":"x","size":1,"totalSize":1,"url":"u"},
                "arguments":{
                    "jvm":["-Djava.library.path=${natives_directory}",
                           {"rules":[{"action":"allow","os":{"name":"osx"}}],"value":"-XstartOnFirstThread"}],
                    "game":["--username","${auth_player_name}"]
                }
            }"#,
        )
        .unwrap();
        let instance = Path::new("/mc/versions/1.21");
        let request = LaunchRequest {
            instance,
            java_bin: Path::new("/java/bin"),
            game_dir: Some(Path::new("/mc")),
            username: "Steve",
            user_type: UserType::Legacy,
            user_id: "",
            access_token: "",
            max_memory_mb: 2048,
        };
        let args = build_arguments(&request, &client, &host()).unwrap();
        let natives = Path::new("/mc")
            .join("versions")
            .join("1.21")
            .join("natives");
        assert!(args.contains(&format!("-Djava.library.path={}", natives.display())));
        assert!(args.contains(&"-XstartOnFirstThread".to_owned()));
        assert!(args.contains(&"-Xmx2048M".to_owned()));
        assert!(args.contains(&"net.minecraft.client.main.Main".to_owned()));
        assert!(args.contains(&"--username".to_owned()));
        assert!(args.contains(&"Steve".to_owned()));
    }

    #[test]
    fn evaluates_conditional_game_arguments() {
        let client: Client = serde_json::from_str(
            r#"{
                "id":"1.21","mainClass":"Main","assets":"1.21","type":"release",
                "arguments":{
                    "jvm":[],
                    "game":[
                        "--username","${auth_player_name}",
                        {"rules":[{"action":"allow","os":{"name":"osx"}}],"value":"--osxFlag"},
                        {"rules":[{"action":"allow","features":{"is_demo_user":true}}],"value":"--demo"}
                    ]
                }
            }"#,
        )
        .unwrap();
        let request = LaunchRequest {
            instance: Path::new("/mc/versions/1.21"),
            java_bin: Path::new("/java/bin"),
            game_dir: Some(Path::new("/mc")),
            username: "Steve",
            user_type: UserType::Legacy,
            user_id: "",
            access_token: "",
            max_memory_mb: 2048,
        };
        let args = build_arguments(&request, &client, &host()).unwrap();
        // Include the conditional game arg when its OS rule matches.
        assert!(args.contains(&"--osxFlag".to_owned()));
        // --demo is excluded because its feature is not enabled.
        assert!(!args.contains(&"--demo".to_owned()));
    }

    #[test]
    fn builds_legacy_arguments() {
        let client: Client = serde_json::from_str(
            r#"{
                "id":"1.6.1","mainClass":"net.minecraft.client.Minecraft","assets":"1.6",
                "type":"release","minecraftArguments":"--username ${auth_player_name} --gameDir ${game_directory}"
            }"#,
        )
        .unwrap();
        let request = LaunchRequest {
            instance: Path::new("/mc/versions/1.6.1"),
            java_bin: Path::new("/java/bin"),
            game_dir: Some(Path::new("/mc")),
            username: "Alex",
            user_type: UserType::Legacy,
            user_id: "",
            access_token: "",
            max_memory_mb: 1024,
        };
        let args = build_arguments(&request, &client, &host()).unwrap();
        assert!(args.iter().any(|a| a.starts_with("-Djava.library.path=")));
        assert!(args.contains(&"-Xmx1024M".to_owned()));
        assert!(args.contains(&"Alex".to_owned()));
        assert!(args.contains(&"/mc/versions/1.6.1".to_owned()));
    }
}
