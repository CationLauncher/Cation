//! Concurrent downloads of one stage, with throttled byte progress.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::net::download::{self, Object};
use crate::net::{ApiError, Result, client};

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
    clients: &client::Clients,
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
        let clients = clients.clone();
        let on_bytes: download::OnBytes = {
            let progress = Arc::clone(&progress);
            Arc::new(move |bytes| progress.update(index, bytes))
        };
        queue.spawn(async move {
            let size = job.size();
            download::download(
                &clients,
                &job.url,
                &job.path,
                &job.object,
                &budget,
                &on_bytes,
            )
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
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const BODY: &[u8] = b"abcd";

    /// A scratch directory removed at the end of the test.
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("cation-jobs-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn clients(server: &MockServer) -> client::Clients {
        client::Clients::at(server.uri(), "").unwrap()
    }

    fn job(server: &MockServer, path: &Path) -> Job {
        Job {
            url: format!("{}/file", server.uri()),
            path: path.to_path_buf(),
            object: Object::raw(download::sha1_hex(BODY), BODY.len() as u64),
        }
    }

    #[tokio::test]
    async fn every_job_is_fetched_and_counted() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(BODY.to_vec()))
            .mount(&server)
            .await;
        let root = scratch("count");
        // Already the right size, so only `run` fetching it can explain the
        // request count: skipping is the caller's job, not the stage's.
        let present = root.join("present");
        std::fs::write(&present, BODY).unwrap();
        let absent = root.join("absent");

        let seen = Arc::new(Mutex::new(Vec::new()));
        let on_progress: OnProgress = {
            let seen = Arc::clone(&seen);
            Arc::new(move |done, total| {
                seen.lock().unwrap().push((done, total));
            })
        };
        let outcome = run(
            &clients(&server),
            vec![job(&server, &present), job(&server, &absent)],
            2,
            Some(on_progress),
        )
        .await
        .unwrap();

        assert_eq!(outcome, Outcome { files: 2, bytes: 8 });
        assert_eq!(
            server.received_requests().await.unwrap().len(),
            2,
            "every job is fetched"
        );
        assert_eq!(
            seen.lock().unwrap().last().copied(),
            Some((8, 8)),
            "progress ends at the stage total"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn a_permanent_failure_is_not_retried() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let root = scratch("fail");

        let err = run(
            &clients(&server),
            vec![job(&server, &root.join("missing"))],
            1,
            None,
        )
        .await
        .unwrap_err();

        assert!(
            matches!(err, ApiError::Status(status, _) if status.as_u16() == 404),
            "a missing object surfaces as its status, got: {err}"
        );
        assert_eq!(
            server.received_requests().await.unwrap().len(),
            1,
            "a 404 does not spend the retry budget"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
