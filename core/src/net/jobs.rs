//! Concurrent downloads of one stage, with throttled byte progress.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::net::download::{self, Object};
use crate::net::{ApiError, Result};

/// Minimum interval between progress messages.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// One file to fetch.
#[derive(Debug, Clone)]
pub struct Job {
    pub url: String,
    pub path: PathBuf,
    pub object: Object,
}

impl Job {
    /// Bytes this job adds to the stage total.
    pub fn size(&self) -> u64 {
        self.object.size
    }
}

/// Bytes and files fetched by a stage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    pub files: usize,
    pub bytes: u64,
}

/// Receives the bytes done so far and the stage total.
pub type OnProgress = Arc<dyn Fn(u64, u64) + Send + Sync>;

/// Downloads every job, reporting cumulative bytes.
pub async fn run(
    jobs: Vec<Job>,
    concurrency: usize,
    on_progress: Option<OnProgress>,
) -> Result<Outcome> {
    let mut outcome = Outcome::default();
    let total: u64 = jobs.iter().map(Job::size).sum();
    let progress = Arc::new(Progress {
        reporter: on_progress,
        total,
        files: Mutex::new(vec![0; jobs.len()]),
        last: Mutex::new(None),
    });
    progress.report(0);

    let budget = Arc::new(Semaphore::new(concurrency));
    let mut queue = JoinSet::new();
    for (index, job) in jobs.into_iter().enumerate() {
        let budget = Arc::clone(&budget);
        let on_bytes: download::OnBytes = {
            let progress = Arc::clone(&progress);
            Arc::new(move |bytes| progress.update(index, bytes))
        };
        queue.spawn(async move {
            let size = job.size();
            download::download(&job.url, &job.path, &job.object, &budget, &on_bytes)
                .await
                .map(|()| size)
        });
    }
    while let Some(joined) = queue.join_next().await {
        let size = joined.map_err(|err| ApiError::Other(err.to_string()))??;
        outcome.files += 1;
        outcome.bytes += size;
    }
    // The final chunk is often rate-limited away, so send it here.
    progress.report(progress.total);
    Ok(outcome)
}

/// Per-stage byte counter, rate-limited.
struct Progress {
    reporter: Option<OnProgress>,
    total: u64,
    /// Bytes on disk per file, indexed by the file's position.
    files: Mutex<Vec<u64>>,
    last: Mutex<Option<Instant>>,
}

impl Progress {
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

    /// Sends `done` unless a message was sent too recently.
    fn report(&self, done: u64) {
        let Some(on_progress) = &self.reporter else {
            return;
        };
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
        on_progress(done, self.total);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn job(path: &Path, size: u64) -> Job {
        Job {
            url: "https://example".to_owned(),
            path: path.to_path_buf(),
            object: Object::raw("body", size),
        }
    }

    #[tokio::test]
    async fn every_job_is_fetched() {
        let root = std::env::temp_dir().join(format!("cation-jobs-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let present = root.join("present");
        std::fs::write(&present, b"abcd").unwrap();

        let outcome = run(vec![job(&present, 4)], 1, None).await.unwrap_err();
        assert!(
            outcome.to_string().contains("https://example"),
            "the fetch was attempted: {outcome}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_job_reports_the_body_size() {
        assert_eq!(job(Path::new("/a"), 42).size(), 42);
    }
}
