//! Vanilla version installer: version JSON, client jar, libraries, assets and
//! log config, verified by SHA1.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use smol::channel::Sender;
use thiserror::Error;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::launcher::game::{HostInfo, match_rules};
use crate::models::minecraft::{Artifact, AssetIndexFile, AssetObject, Client, VersionInfo};
use crate::net::download;
use crate::net::minecraft::{asset_index, version_manifest};
use crate::net::{ApiError, client, runtime};

/// Download threads per install; a single large file may use them all.
const CONCURRENCY: usize = 64;

/// Minimum interval between progress messages.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// Asset object host; objects are addressed by their SHA1 prefix.
const RESOURCES_URL: &str = "https://resources.download.minecraft.net";

#[derive(Debug, Error)]
pub enum InstallError {
    #[error(transparent)]
    Api(#[from] ApiError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to parse version json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("version {0} not found")]
    VersionNotFound(String),
    #[error("version {0} has no client download")]
    NoClient(String),
    #[error("invalid rule: {0}")]
    Rule(String),
}

/// Overall phase of an install, for the progress line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallStage {
    Version,
    Libraries,
    Assets,
    /// A Java runtime, which has no sub-stages of its own.
    Runtime,
    Done,
}

impl InstallStage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Version => "Downloading version",
            Self::Libraries => "Downloading libraries",
            Self::Assets => "Downloading assets",
            Self::Runtime => "Downloading runtime",
            Self::Done => "Installed",
        }
    }
}

/// Byte progress within one stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallProgress {
    pub stage: InstallStage,
    pub done: u64,
    pub total: u64,
}

impl InstallProgress {
    /// Completion percentage, 0..=100.
    pub fn percent(&self) -> f32 {
        if self.total == 0 {
            return 100.;
        }
        // Permille first, so huge totals keep two decimals without float loss.
        let permille = self.done.min(self.total) * 1000 / self.total;
        let permille = u16::try_from(permille).unwrap_or(1000);
        f32::from(permille) / 10.
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstallOutcome {
    pub files: usize,
    pub bytes: u64,
}

/// One file to fetch.
struct Job {
    url: String,
    path: PathBuf,
    sha1: String,
    size: u64,
}

/// Installs the vanilla version `id` under `game_dir`, reporting byte progress.
///
/// Call via [`install_remote`], which runs this on the network runtime.
async fn install(
    clients: &client::Clients,
    game_dir: &Path,
    id: &str,
    host: &HostInfo,
    sender: Option<Sender<InstallProgress>>,
) -> Result<InstallOutcome, InstallError> {
    let info: VersionInfo = version_manifest(clients)
        .await?
        .find(id)
        .cloned()
        .ok_or_else(|| InstallError::VersionNotFound(id.to_owned()))?;

    let mut outcome = InstallOutcome::default();
    let version_dir = game_dir.join("versions").join(id);
    std::fs::create_dir_all(&version_dir)?;

    // Version JSON keeps its original bytes: the game reads this file, and
    // re-serializing would drop fields this crate does not model.
    let json_path = version_dir.join(format!("{id}.json"));
    let json_bytes = download::fetch(clients, &info.url, &info.sha1).await?;
    std::fs::write(&json_path, &json_bytes)?;
    let client: Client = serde_json::from_slice(&json_bytes)?;

    let jar = client
        .downloads
        .as_ref()
        .and_then(|downloads| downloads.client.as_ref())
        .ok_or_else(|| InstallError::NoClient(id.to_owned()))?;
    let version_jobs = vec![Job {
        url: jar.url.clone(),
        path: version_dir.join(format!("{id}.jar")),
        sha1: jar.sha1.clone(),
        size: jar.size,
    }];
    outcome.add(
        &run_jobs(
            clients,
            version_jobs,
            InstallStage::Version,
            sender.as_ref(),
        )
        .await?,
    );

    let libraries_root = game_dir.join("libraries");
    let library_jobs = library_jobs(&client, host, &libraries_root)?;
    outcome.add(
        &run_jobs(
            clients,
            library_jobs,
            InstallStage::Libraries,
            sender.as_ref(),
        )
        .await?,
    );

    let assets_root = game_dir.join("assets");
    if let Some(index) = &client.asset_index {
        let index_bytes = download::fetch(clients, &index.url, &index.sha1).await?;
        let index_path = assets_root
            .join("indexes")
            .join(format!("{}.json", index.id));
        if let Some(parent) = index_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&index_path, &index_bytes)?;

        let objects = asset_index(clients, index).await?;
        // One object per hash: pre-1.6 indexes list the same sound under
        // `sound/`, `newsound/` and `sound3/`.
        let mut seen = HashSet::new();
        let asset_jobs: Vec<Job> = objects
            .objects
            .values()
            .filter(|object| seen.insert(object.hash.as_str()))
            .map(|object| asset_job(&assets_root, object))
            .collect();
        outcome.add(&run_jobs(clients, asset_jobs, InstallStage::Assets, sender.as_ref()).await?);

        // Legacy indexes need files reachable by name, which is only possible
        // once the hashed objects are on disk.
        if objects.is_virtual || objects.map_to_resources {
            map_legacy_assets(&assets_root, &index.id, &objects)?;
        }
    }

    // The log config keeps the game's log formatting when it declares one.
    if let Some(file) = client
        .logging
        .as_ref()
        .and_then(|logging| logging.client.as_ref())
        .and_then(|logging| logging.file.as_ref())
    {
        let jobs = vec![Job {
            url: file.url.clone(),
            path: assets_root.join("log_configs").join(&file.id),
            sha1: file.sha1.clone(),
            size: file.size,
        }];
        outcome.add(&run_jobs(clients, jobs, InstallStage::Assets, sender.as_ref()).await?);
    }

    if let Some(sender) = &sender {
        let _ = sender.try_send(InstallProgress {
            stage: InstallStage::Done,
            done: 1,
            total: 1,
        });
    }
    Ok(outcome)
}

impl InstallOutcome {
    fn add(&mut self, other: &Self) {
        self.files += other.files;
        self.bytes += other.bytes;
    }
}

/// Libraries that apply to this platform, including native classifiers.
fn library_jobs(
    client: &Client,
    host: &HostInfo,
    libraries_root: &Path,
) -> Result<Vec<Job>, InstallError> {
    let mut jobs = Vec::new();
    for library in &client.libraries {
        if !match_rules(&library.rules, &[], host)
            .map_err(|err| InstallError::Rule(err.to_string()))?
        {
            continue;
        }
        let Some(downloads) = &library.downloads else {
            continue;
        };
        if let Some(artifact) = &downloads.artifact {
            push_artifact(&mut jobs, libraries_root, artifact);
        }
        let (Some(natives), Some(classifiers)) = (&library.natives, &downloads.classifiers) else {
            continue;
        };
        if let Some(artifact) = natives
            .get(host.os_name)
            .and_then(|classifier| classifiers.get(classifier))
        {
            push_artifact(&mut jobs, libraries_root, artifact);
        }
    }
    Ok(jobs)
}

fn push_artifact(jobs: &mut Vec<Job>, libraries_root: &Path, artifact: &Artifact) {
    jobs.push(Job {
        url: artifact.url.clone(),
        path: libraries_root.join(&artifact.path),
        sha1: artifact.sha1.clone(),
        size: artifact.size,
    });
}

/// Hash prefix directory of an asset, as used by the CDN and the objects tree.
fn hash_prefix(hash: &str) -> &str {
    hash.get(..2).unwrap_or("00")
}

fn asset_job(assets_root: &Path, object: &AssetObject) -> Job {
    let prefix = hash_prefix(&object.hash);
    Job {
        url: format!("{RESOURCES_URL}/{prefix}/{}", object.hash),
        path: assets_root.join("objects").join(prefix).join(&object.hash),
        sha1: object.hash.clone(),
        size: object.size,
    }
}

/// Copies pre-1.7 assets to the name-addressed paths the game expects.
///
/// `virtual/<index>` is what the launch arguments point `--assetsDir` at;
/// `resources` is where versions older than 1.6 look.
fn map_legacy_assets(
    assets_root: &Path,
    index_id: &str,
    index: &AssetIndexFile,
) -> std::io::Result<()> {
    for (name, object) in &index.objects {
        let prefix = hash_prefix(&object.hash);
        let source = assets_root.join("objects").join(prefix).join(&object.hash);
        if !source.is_file() {
            continue;
        }
        let mut targets = vec![assets_root.join("virtual").join(index_id).join(name)];
        if index.map_to_resources {
            targets.push(assets_root.join("resources").join(name));
        }
        for target in targets {
            if target.is_file() {
                continue;
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            // A hard link keeps legacy assets from doubling disk use; any
            // failure falls back to a copy.
            if let Err(link) = std::fs::hard_link(&source, &target) {
                std::fs::copy(&source, &target).map_err(|copy| {
                    std::io::Error::new(
                        copy.kind(),
                        format!(
                            "cannot link {} to {} ({link}); copying also failed: {copy}",
                            source.display(),
                            target.display()
                        ),
                    )
                })?;
            }
        }
    }
    Ok(())
}

/// Downloads the missing jobs concurrently, reporting cumulative bytes.
///
/// One budget serves the whole stage, so a large file spreads over all the
/// threads once the others are done.
async fn run_jobs(
    clients: &client::Clients,
    jobs: Vec<Job>,
    stage: InstallStage,
    sender: Option<&Sender<InstallProgress>>,
) -> Result<InstallOutcome, InstallError> {
    let mut outcome = InstallOutcome::default();
    let mut pending = Vec::new();
    for job in jobs {
        if download::is_current(&job.path, job.size) {
            outcome.files += 1;
        } else {
            pending.push(job);
        }
    }
    let total: u64 = pending.iter().map(|job| job.size).sum();
    let progress = Arc::new(Progress {
        stage,
        sender: sender.cloned(),
        total: total.max(1),
        files: Mutex::new(Vec::with_capacity(pending.len())),
        last: Mutex::new(None),
    });
    // Start at zero even when every file is already on disk.
    progress.report(0);

    let budget = Arc::new(Semaphore::new(CONCURRENCY));
    let mut queue = JoinSet::new();
    for job in pending {
        let budget = Arc::clone(&budget);
        let clients = clients.clone();
        let on_bytes: download::OnBytes = {
            let progress = Arc::clone(&progress);
            // A per-file slot, so an absolute count replaces the last one.
            let index = progress.register();
            Arc::new(move |bytes| progress.update(index, bytes))
        };
        queue.spawn(async move {
            let object = download::Object::raw(job.sha1, job.size);
            download::download(&clients, &job.url, &job.path, &object, &budget, &on_bytes)
                .await
                .map(|()| job.size)
        });
    }
    while let Some(joined) = queue.join_next().await {
        let size = joined.map_err(|err| InstallError::Api(ApiError::Other(err.to_string())))??;
        outcome.files += 1;
        outcome.bytes += size;
    }
    // The final chunk is often rate-limited away, so send it here.
    progress.report(progress.total);
    Ok(outcome)
}

/// Byte counter of one stage, rate-limited so per-chunk updates cannot flood
/// the UI.
struct Progress {
    stage: InstallStage,
    sender: Option<Sender<InstallProgress>>,
    total: u64,
    /// Bytes on disk per file, indexed by `register`.
    files: Mutex<Vec<u64>>,
    /// Start of the current reporting interval; empty until the first report.
    last: Mutex<Option<Instant>>,
}

impl Progress {
    /// Reserves a slot for one file and returns its index.
    fn register(&self) -> usize {
        let mut files = self.files.lock().unwrap_or_else(PoisonError::into_inner);
        files.push(0);
        files.len() - 1
    }

    /// Replaces one file's count and reports the stage total.
    fn update(&self, index: usize, bytes: u64) {
        let done = {
            let mut files = self.files.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(slot) = files.get_mut(index) {
                *slot = bytes;
            }
            files.iter().sum()
        };
        self.report(done);
    }

    /// Sends `done` unless the last message is too recent; a finished stage
    /// always reports so it can reach 100%.
    fn report(&self, done: u64) {
        let Some(sender) = &self.sender else { return };
        // A retried file can pass its size, so clamp before reporting.
        let done = done.min(self.total);
        let now = Instant::now();
        {
            let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
            if last.is_some_and(|last| now.duration_since(last) < PROGRESS_INTERVAL)
                && done < self.total
            {
                return;
            }
            *last = Some(now);
        }
        let _ = sender.try_send(InstallProgress {
            stage: self.stage,
            done,
            total: self.total,
        });
    }
}

/// Runs an install on the network runtime so callers stay executor-agnostic.
pub async fn install_remote(
    clients: &client::Clients,
    game_dir: PathBuf,
    id: String,
    host: HostInfo,
    sender: Option<Sender<InstallProgress>>,
) -> Result<InstallOutcome, InstallError> {
    let clients = clients.clone();
    runtime::run(async move {
        install(&clients, &game_dir, &id, &host, sender)
            .await
            .map_err(|err| match err {
                InstallError::Api(err) => err,
                other => ApiError::Other(other.to_string()),
            })
    })
    .await
    .map_err(InstallError::Api)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_percent_handles_an_empty_total() {
        let done = InstallProgress {
            stage: InstallStage::Done,
            done: 0,
            total: 0,
        };
        assert!((done.percent() - 100.).abs() < f32::EPSILON);
        let half = InstallProgress {
            stage: InstallStage::Assets,
            done: 5,
            total: 10,
        };
        assert!((half.percent() - 50.).abs() < f32::EPSILON);
    }

    #[test]
    fn asset_path_follows_the_hash_prefix() {
        let job = asset_job(
            Path::new("/mc/assets"),
            &AssetObject {
                hash: "abcdef0123456789".to_owned(),
                size: 4,
            },
        );
        assert_eq!(
            job.path,
            Path::new("/mc/assets")
                .join("objects/ab")
                .join("abcdef0123456789")
        );
        assert_eq!(
            job.url,
            "https://resources.download.minecraft.net/ab/abcdef0123456789"
        );
    }

    #[test]
    fn legacy_assets_are_linked_into_the_index() {
        let root = std::env::temp_dir().join(format!("cation-assets-{}", std::process::id()));
        let hash = "0011223344556677889900aabbccddeeff001122";
        let object = AssetObject {
            hash: hash.to_owned(),
            size: 2,
        };
        let source = root.join("objects/00").join(hash);
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, b"hi").unwrap();
        let mut index = AssetIndexFile {
            is_virtual: true,
            ..Default::default()
        };
        index
            .objects
            .insert("minecraft/sounds/a.ogg".to_owned(), object);
        map_legacy_assets(&root, "legacy", &index).unwrap();
        assert!(root.join("virtual/legacy/minecraft/sounds/a.ogg").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_copy_names_the_paths() {
        let root = std::env::temp_dir().join(format!("cation-copy-{}", std::process::id()));
        let hash = "ffeeddccbbaa99887766554433221100aabbccdd";
        let object = AssetObject {
            hash: hash.to_owned(),
            size: 2,
        };
        let source = root.join("objects/ff").join(hash);
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, b"hi").unwrap();
        // A directory occupying the target path fails the link and the copy.
        let blocker = root.join("virtual/legacy/minecraft/sounds/a.ogg");
        std::fs::create_dir_all(&blocker).unwrap();
        let mut index = AssetIndexFile {
            is_virtual: true,
            ..Default::default()
        };
        index
            .objects
            .insert("minecraft/sounds/a.ogg".to_owned(), object);
        let err = map_legacy_assets(&root, "legacy", &index).unwrap_err();
        let message = err.to_string();
        // The paths are named; the separator is whatever the platform joined
        // with, so only the parts this test chose are matched.
        assert!(
            message.contains(hash),
            "the source is named by its hash, got: {message}"
        );
        assert!(
            message.contains("a.ogg"),
            "the target is named, got: {message}"
        );
        assert!(
            message.contains("copying also failed"),
            "both failures are reported, got: {message}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
