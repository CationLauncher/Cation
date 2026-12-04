//! Streaming downloads with SHA1 verification, range splitting and retries.

use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use reqwest::StatusCode;
use reqwest::header::{ACCEPT_ENCODING, CONTENT_RANGE, RANGE};
use sha1::{Digest, Sha1};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::net::{ApiError, Result, client};

/// Attempts per file before giving up, once every piece has had its own.
const ATTEMPTS: u32 = 3;

/// Attempts per piece before the failure is handed to the file-level retry.
const PIECE_ATTEMPTS: u32 = 3;

/// First backoff delay, doubled per attempt.
const BACKOFF: std::time::Duration = std::time::Duration::from_millis(500);

/// Smallest piece worth its own connection, so the tail never dissolves into
/// fragments that cost more than the requests fetching them.
const MIN_PIECE: u64 = 256 * 1024;

/// Lowercase hex SHA1 of `bytes`.
pub fn sha1_hex(bytes: &[u8]) -> String {
    hex(&Sha1::digest(bytes))
}

fn hex(digest: &[u8]) -> String {
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Whether `path` holds a file of the expected size.
pub fn is_current(path: &Path, size: u64) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() == size)
}

/// Fetches a URL into memory, verifying its SHA1.
pub async fn fetch(clients: &client::Clients, url: &str, sha1: &str) -> Result<Vec<u8>> {
    let response = clients.minecraft.get(clients.url(url)).send().await?;
    let bytes = client::check_status(response).await?.bytes().await?;
    let actual = sha1_hex(&bytes);
    if !actual.eq_ignore_ascii_case(sha1) {
        return Err(ApiError::Sha1Mismatch {
            expected: sha1.to_owned(),
            actual,
        });
    }
    Ok(bytes.to_vec())
}

/// Bytes of one file now on disk, as an absolute count so a retried range is
/// not counted twice.
pub type OnBytes = Arc<dyn Fn(u64) + Send + Sync>;

/// A downloadable body, plus the digest of its decoded content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Object {
    pub sha1: String,
    /// Set instead of `sha1` when only a SHA-256 is published.
    pub sha256: Option<String>,
    pub size: u64,
    /// Digest of the decoded file; `None` when the body is the file.
    pub decoded_sha1: Option<String>,
}

impl Object {
    /// A body that is the file.
    pub fn raw(sha1: impl Into<String>, size: u64) -> Self {
        Self {
            sha1: sha1.into(),
            sha256: None,
            size,
            decoded_sha1: None,
        }
    }

    /// A body that is the file, checked against its SHA-256.
    pub fn raw_sha256(sha256: impl Into<String>, size: u64) -> Self {
        Self {
            sha256: Some(sha256.into()),
            sha1: String::new(),
            size,
            decoded_sha1: None,
        }
    }

    /// A compressed body.
    pub fn compressed(sha1: impl Into<String>, size: u64, decoded_sha1: impl Into<String>) -> Self {
        Self {
            sha1: sha1.into(),
            sha256: None,
            size,
            decoded_sha1: Some(decoded_sha1.into()),
        }
    }
}

/// Streams a URL into `path`, verifying its SHA1, retrying transient failures.
///
/// The body lands in a sibling `.part` file first, so an interrupted run never
/// leaves a truncated file under the final name. Large files are split across
/// the connections `budget` has free, so callers cap sockets, not files.
pub async fn download(
    clients: &client::Clients,
    url: &str,
    path: &Path,
    object: &Object,
    budget: &Arc<Semaphore>,
    on_bytes: &OnBytes,
) -> Result<()> {
    let part = part_path(path);
    let mut delay = BACKOFF;
    let mut attempt = 1;
    loop {
        match download_once(clients, url, &part, object, budget, on_bytes).await {
            Ok(()) => break,
            Err(err) if attempt < ATTEMPTS && is_retryable(&err) => {
                tracing::warn!("download of {url} failed (attempt {attempt}): {err}");
                tokio::time::sleep(delay).await;
                delay *= 2;
                attempt += 1;
            }
            Err(err) => {
                // Nothing resumes from this file, so it would only take space.
                let _ = std::fs::remove_file(&part);
                return Err(err);
            }
        }
    }

    if let Err(err) = verify_object(&part, object) {
        let _ = std::fs::remove_file(&part);
        return Err(err);
    }
    // A compressed body is checked twice: once as downloaded, once decoded,
    // so a corrupt stream cannot pass as a truncated file.
    if let Some(expected) = &object.decoded_sha1 {
        let decoded = decode_lzma(&part, path).await?;
        let _ = std::fs::remove_file(&part);
        if !decoded.eq_ignore_ascii_case(expected) {
            let _ = std::fs::remove_file(path);
            return Err(ApiError::Sha1Mismatch {
                expected: expected.clone(),
                actual: decoded,
            });
        }
        return Ok(());
    }
    std::fs::rename(&part, path)?;
    Ok(())
}

/// Unpacks `source` into `destination`, returning the decoded digest.
async fn decode_lzma(source: &Path, destination: &Path) -> Result<String> {
    let source = source.to_path_buf();
    let destination = destination.to_path_buf();
    smol::unblock(move || {
        let mut input = std::io::BufReader::new(std::fs::File::open(&source)?);
        let mut output = std::fs::File::create(&destination)?;
        lzma_rs::lzma_decompress(&mut input, &mut output)
            .map_err(|err| ApiError::Other(format!("lzma decode failed: {err}")))?;
        output.flush()?;
        let mut file = std::fs::File::open(&destination)?;
        let mut hasher = Sha1::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
        Ok(hex(&hasher.finalize()))
    })
    .await
}

/// Whether a retry could plausibly succeed; a bad checksum or a 404 will not
/// change.
fn is_retryable(err: &ApiError) -> bool {
    match err {
        // A connection that drops mid-body surfaces as a body error.
        ApiError::Http(err) => {
            err.is_timeout() || err.is_connect() || err.is_request() || err.is_body()
        }
        ApiError::Status(status, _) => status.is_server_error() || *status == 429,
        ApiError::Io(_) => true,
        _ => false,
    }
}

async fn download_once(
    clients: &client::Clients,
    url: &str,
    part: &Path,
    object: &Object,
    budget: &Arc<Semaphore>,
    on_bytes: &OnBytes,
) -> Result<()> {
    if let Some(parent) = part.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let size = object.size;
    // Large files spread over whatever connections the budget has free; a
    // small one takes a single slot of its own.
    let mut whole = None;
    let mut ranged = false;
    if size >= 2 * MIN_PIECE {
        match segments(clients, url, part, size, budget, on_bytes).await? {
            Split::Ranged => ranged = true,
            Split::Whole(body) => whole = Some(body),
        }
    }
    if !ranged {
        let permit = Arc::clone(budget)
            .acquire_owned()
            .await
            .map_err(|_| ApiError::Other("download budget closed".to_owned()))?;
        let result = stream(clients, url, part, size, on_bytes, whole).await;
        drop(permit);
        result?;
    }
    Ok(())
}

/// How the range path ended.
enum Split {
    /// Every range landed in the part file.
    Ranged,
    /// The server sent the whole file, whose body is now the stream.
    Whole(reqwest::Response),
}

/// Opens a body for `url`.
async fn request_body(clients: &client::Clients, url: &str) -> Result<reqwest::Response> {
    // The size in the manifest describes the file, not a compressed body.
    client::check_status(
        clients
            .minecraft
            .get(clients.url(url))
            .header(ACCEPT_ENCODING, "identity")
            .send()
            .await?,
    )
    .await
}

/// Streams the body into `part` over one connection.
///
/// `first` is a body the caller already opened, so a server that answers a
/// range with the whole file is not asked twice.
async fn stream(
    clients: &client::Clients,
    url: &str,
    part: &Path,
    size: u64,
    on_bytes: &OnBytes,
    first: Option<reqwest::Response>,
) -> Result<()> {
    let mut body = match first {
        Some(body) => body,
        None => request_body(clients, url).await?,
    };
    let mut file = std::fs::File::create(part)?;
    let mut written = 0;
    while let Some(chunk) = body.chunk().await? {
        let room = usize::try_from(size.saturating_sub(written)).unwrap_or(usize::MAX);
        if room == 0 {
            break;
        }
        let chunk = &chunk[..chunk.len().min(room)];
        file.write_all(chunk)?;
        written += chunk.len() as u64;
        on_bytes(written);
    }
    file.flush()?;
    if written < size {
        return Err(ApiError::Io(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            format!("{url} stopped after {written} of {size} bytes"),
        )));
    }
    Ok(())
}

/// A `Content-Range: bytes start-end/total` header.
struct ContentRange {
    start: u64,
    end: u64,
}

/// Parses the range a partial response carries.
fn parse_content_range(value: &str) -> Option<ContentRange> {
    let spec = value.trim().strip_prefix("bytes")?.trim_start();
    let (bounds, _) = spec.split_once('/')?;
    let (start, end) = bounds.split_once('-')?;
    let start: u64 = start.trim().parse().ok()?;
    let end: u64 = end.trim().parse().ok()?;
    (start <= end).then_some(ContentRange { start, end })
}

/// Why a piece stopped.
enum PieceError {
    /// The server answered with the whole body instead of the range.
    Unsupported(Box<reqwest::Response>),
    Api(ApiError),
}

impl From<ApiError> for PieceError {
    fn from(err: ApiError) -> Self {
        Self::Api(err)
    }
}

impl From<reqwest::Error> for PieceError {
    fn from(err: reqwest::Error) -> Self {
        Self::Api(ApiError::Http(err))
    }
}

impl From<std::io::Error> for PieceError {
    fn from(err: std::io::Error) -> Self {
        Self::Api(ApiError::Io(err))
    }
}

/// One byte range of the file, written from `pos` up to `end`.
///
/// `end` can shrink when an idle connection splits the piece; the owner
/// re-reads it before every write and stops at the new bound.
struct Segment {
    /// First byte of the piece; `pos` only moves forward from here.
    start: u64,
    pos: u64,
    end: u64,
    claimed: bool,
}

fn lock(segments: &Mutex<Vec<Segment>>) -> MutexGuard<'_, Vec<Segment>> {
    segments.lock().unwrap_or_else(PoisonError::into_inner)
}

fn bounds(segments: &Mutex<Vec<Segment>>, index: usize) -> (u64, u64) {
    let segments = lock(segments);
    let segment = &segments[index];
    (segment.pos, segment.end)
}

/// Whether another connection could start: an unclaimed piece, or one large
/// enough to split.
fn is_claimable(segments: &[Segment]) -> bool {
    segments.iter().any(|segment| {
        (!segment.claimed && segment.pos < segment.end) || segment.remaining() >= 2 * MIN_PIECE
    })
}

fn is_finished(segments: &[Segment]) -> bool {
    segments.iter().all(|segment| segment.pos >= segment.end)
}

impl Segment {
    /// Bytes not on disk yet.
    fn remaining(&self) -> u64 {
        self.end.saturating_sub(self.pos)
    }

    /// Bytes already on disk.
    fn written(&self) -> u64 {
        self.pos.saturating_sub(self.start)
    }
}

/// Claims the largest unclaimed piece, or splits off half of the largest one.
///
/// The largest goes first because the slowest piece decides when the file
/// finishes.
fn claim(segments: &mut Vec<Segment>) -> Option<usize> {
    if let Some(index) = segments
        .iter()
        .enumerate()
        .filter(|(_, segment)| !segment.claimed && segment.pos < segment.end)
        .max_by_key(|(_, segment)| segment.remaining())
        .map(|(index, _)| index)
    {
        segments[index].claimed = true;
        return Some(index);
    }

    let index = segments
        .iter()
        .enumerate()
        .filter(|(_, segment)| segment.remaining() >= 2 * MIN_PIECE)
        .max_by_key(|(_, segment)| segment.remaining())
        .map(|(index, _)| index)?;
    let end = segments[index].end;
    let split = segments[index].pos + segments[index].remaining() / 2;
    segments.push(Segment {
        start: split,
        pos: split,
        end,
        claimed: true,
    });
    // Shrinking the parent ends its connection at the new bound.
    segments[index].end = split;
    Some(segments.len() - 1)
}

/// Fetches the file in ranges, one connection per free permit.
///
/// A server that answers a range with the whole body hands it back, so the
/// caller can stream it instead of asking again.
async fn segments(
    clients: &client::Clients,
    url: &str,
    part: &Path,
    size: u64,
    budget: &Arc<Semaphore>,
    on_bytes: &OnBytes,
) -> Result<Split> {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(part)?;
    file.set_len(size)?;
    let file = Arc::new(file);
    let segments = Arc::new(Mutex::new(vec![Segment {
        start: 0,
        pos: 0,
        end: size,
        claimed: false,
    }]));

    // Owned permits keep a connection's permit alive inside its task.
    let owner = Arc::clone(budget);
    let mut workers = JoinSet::new();
    let mut whole = None;
    loop {
        let finished = is_finished(&lock(&segments));
        if finished && workers.is_empty() {
            break;
        }
        let splittable = !finished && is_claimable(&lock(&segments));
        tokio::select! {
            Some(joined) = workers.join_next(), if !workers.is_empty() => {
                let result = joined.map_err(|err| ApiError::Other(err.to_string()))?;
                match result {
                    // A whole body cannot be spliced, so it becomes the stream.
                    Err(PieceError::Unsupported(body)) => {
                        whole = Some(*body);
                        break;
                    }
                    Err(PieceError::Api(err)) => return Err(err),
                    Ok(()) => {}
                }
            }
            permit = Arc::clone(&owner).acquire_owned(), if splittable => {
                let permit =
                    permit.map_err(|_| ApiError::Other("download budget closed".to_owned()))?;
                let url = url.to_owned();
                let file = Arc::clone(&file);
                let segments = Arc::clone(&segments);
                let on_bytes = Arc::clone(on_bytes);
                let clients = clients.clone();
                workers.spawn(async move {
                    // Held for the connection's lifetime.
                    let _permit = permit;
                    piece(&clients, &url, &file, &segments, &on_bytes).await
                });
            }
            else => break,
        }
    }
    // Drain, don't abort: a cancelled task could still write while the caller
    // rewrites the file.
    while let Some(joined) = workers.join_next().await {
        let result = joined.map_err(|err| ApiError::Other(err.to_string()))?;
        match result {
            Err(PieceError::Unsupported(body)) => {
                // The first whole body is the one worth keeping.
                whole.get_or_insert(*body);
            }
            Err(PieceError::Api(err)) => return Err(err),
            Ok(()) => {}
        }
    }
    Ok(match whole {
        Some(body) => Split::Whole(body),
        None => Split::Ranged,
    })
}

/// Downloads the piece this connection claimed, following splits of it.
///
/// A failure costs this piece its own retries, not the whole file: a wide
/// download runs hundreds of pieces, so one flaky connection would otherwise
/// throw away everything already on disk.
async fn piece(
    clients: &client::Clients,
    url: &str,
    file: &std::fs::File,
    segments: &Mutex<Vec<Segment>>,
    on_bytes: &OnBytes,
) -> Result<(), PieceError> {
    let Some(index) = claim(&mut lock(segments)) else {
        return Ok(());
    };
    let mut delay = BACKOFF;
    let mut failures = 0;
    loop {
        let (pos, end) = bounds(segments, index);
        if pos >= end {
            return Ok(());
        }
        // Bytes arriving mean the connection works, so its budget resets and
        // the next round continues from where this one stopped.
        let failure = match fetch_piece(clients, url, file, segments, index, on_bytes).await {
            Ok(received) if received > 0 => {
                failures = 0;
                delay = BACKOFF;
                continue;
            }
            Ok(_) => ApiError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                format!("{url} closed before byte {end}"),
            )),
            Err(PieceError::Unsupported(body)) => return Err(PieceError::Unsupported(body)),
            Err(PieceError::Api(err)) if !is_retryable(&err) => {
                return Err(PieceError::Api(err));
            }
            Err(PieceError::Api(err)) => err,
        };
        failures += 1;
        tracing::warn!("piece of {url} at {pos} failed (attempt {failures}): {failure}");
        // The cause goes up as it is, so a file-level retry and the message
        // the user sees both describe what actually went wrong.
        if failures >= PIECE_ATTEMPTS {
            return Err(PieceError::Api(failure));
        }
        tokio::time::sleep(delay).await;
        delay *= 2;
    }
}

/// Asks for the piece's next stretch and writes the bytes as they arrive.
///
/// Returns how many bytes landed, which is zero when the connection ended
/// without delivering any.
async fn fetch_piece(
    clients: &client::Clients,
    url: &str,
    file: &std::fs::File,
    segments: &Mutex<Vec<Segment>>,
    index: usize,
    on_bytes: &OnBytes,
) -> Result<u64, PieceError> {
    let (pos, end) = bounds(segments, index);
    let response = clients
        .minecraft
        .get(clients.url(url))
        .header(RANGE, format!("bytes={pos}-{}", end - 1))
        // Compressed bytes have their own offsets and would land wrong.
        .header(ACCEPT_ENCODING, "identity")
        .send()
        .await?;
    let mut response = client::check_status(response).await?;
    // A plain body carries no offset, so it cannot fill a piece; it can
    // still be streamed over one connection.
    if response.status() != StatusCode::PARTIAL_CONTENT {
        return Err(PieceError::Unsupported(Box::new(response)));
    }
    // The bytes land at `pos`, so the server must confirm the range. A
    // shorter one than asked for is allowed.
    let content_range = response
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_content_range)
        .ok_or_else(|| {
            PieceError::Api(ApiError::Other(format!(
                "{url} sent no usable Content-Range for bytes={pos}-{}",
                end - 1
            )))
        })?;
    if content_range.start != pos || content_range.end >= end {
        return Err(PieceError::Api(ApiError::Other(format!(
            "{url} answered bytes {}-{} for a request of bytes={pos}-{}",
            content_range.start,
            content_range.end,
            end - 1
        ))));
    }

    let mut received = 0;
    loop {
        let (pos, end) = bounds(segments, index);
        if pos >= end {
            return Ok(received);
        }
        let Some(chunk) = response.chunk().await? else {
            return Ok(received);
        };
        match write_chunk(file, segments, index, &chunk)? {
            Some((here, total)) => {
                received += here;
                on_bytes(total);
            }
            None => return Ok(received),
        }
    }
}

/// Writes one chunk into its piece, clipped to the piece's current end.
///
/// The end is read again here because the piece can be split while the chunk
/// is in flight; writing past the new end would leave those bytes counted
/// twice, once here and once by the piece that took over.
///
/// Returns the bytes written and the new file total, or `None` when the piece
/// has already been taken over and the chunk is worthless.
fn write_chunk(
    file: &std::fs::File,
    segments: &Mutex<Vec<Segment>>,
    index: usize,
    chunk: &[u8],
) -> std::io::Result<Option<(u64, u64)>> {
    let (pos, end) = bounds(segments, index);
    if pos >= end {
        return Ok(None);
    }
    let room = usize::try_from(end - pos).unwrap_or(usize::MAX);
    let chunk = &chunk[..chunk.len().min(room)];
    write_at(file, chunk, pos)?;
    let mut segments = lock(segments);
    segments[index].pos = pos + chunk.len() as u64;
    Ok(Some((
        chunk.len() as u64,
        segments.iter().map(Segment::written).sum(),
    )))
}

#[cfg(unix)]
fn write_at(file: &std::fs::File, mut buf: &[u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt as _;
    while !buf.is_empty() {
        let written = file.write_at(buf, offset)?;
        if written == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::WriteZero));
        }
        buf = &buf[written..];
        offset += written as u64;
    }
    Ok(())
}

#[cfg(windows)]
fn write_at(file: &std::fs::File, mut buf: &[u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt as _;
    while !buf.is_empty() {
        let written = file.seek_write(buf, offset)?;
        if written == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::WriteZero));
        }
        buf = &buf[written..];
        offset += written as u64;
    }
    Ok(())
}

fn verify(part: &Path, sha1: &str) -> Result<()> {
    let mut file = std::fs::File::open(part)?;
    let mut hasher = Sha1::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let actual = hex(&hasher.finalize());
    if !actual.eq_ignore_ascii_case(sha1) {
        return Err(ApiError::Sha1Mismatch {
            expected: sha1.to_owned(),
            actual,
        });
    }
    Ok(())
}

/// Checks the body against whichever digest the publisher gave.
fn verify_object(part: &Path, object: &Object) -> Result<()> {
    match &object.sha256 {
        None => verify(part, &object.sha1),
        Some(expected) => {
            let actual = sha256_hex_file(part)?;
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(ApiError::Other(format!(
                    "SHA-256 mismatch: expected {expected}, got {actual}"
                )));
            }
            Ok(())
        }
    }
}

/// Lowercase hex SHA-256 of a file's contents.
fn sha256_hex_file(path: &Path) -> Result<String> {
    use sha2::Digest as _;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = sha2::Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

fn part_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_matches_known_digest() {
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    #[test]
    fn current_file_requires_a_matching_size() {
        let path = std::env::temp_dir().join(format!("cation-dl-{}", std::process::id()));
        std::fs::write(&path, b"abc").unwrap();
        assert!(is_current(&path, 3));
        assert!(!is_current(&path, 4));
        assert!(!is_current(&path.with_file_name("missing"), 3));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_chunk_stops_at_the_pieces_current_end() {
        let path = std::env::temp_dir().join(format!("cation-chunk-{}", std::process::id()));
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(64).unwrap();
        // The piece was cut from 64 bytes down to 8 while its chunk was in
        // flight, as happens when a slow connection is split.
        let segments = Mutex::new(vec![segment(0, 8, true)]);

        let written = write_chunk(&file, &segments, 0, &[7; 32]).unwrap();

        assert_eq!(written, Some((8, 8)), "only the piece's own bytes count");
        assert_eq!(lock(&segments)[0].pos, 8, "the piece stops at its end");
        drop(file);
        // Nothing past the new end was written either.
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..8], &[7; 8], "the piece's bytes landed");
        assert_eq!(
            &bytes[8..],
            &[0; 56],
            "the next piece's bytes are untouched"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_chunk_for_a_finished_piece_is_dropped() {
        let path = std::env::temp_dir().join(format!("cation-taken-{}", std::process::id()));
        let file = std::fs::File::create(&path).unwrap();
        // A split already moved this piece's end up to the byte it reached.
        let segments = Mutex::new(vec![segment(8, 8, true)]);

        assert_eq!(write_chunk(&file, &segments, 0, &[7; 4]).unwrap(), None);
        drop(file);

        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.iter().all(|byte| *byte == 0), "nothing was written");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn part_path_keeps_the_extension() {
        assert_eq!(
            part_path(Path::new("/tmp/a/b.jar")),
            PathBuf::from("/tmp/a/b.jar.part")
        );
    }

    fn segment(pos: u64, end: u64, claimed: bool) -> Segment {
        Segment {
            start: pos,
            pos,
            end,
            claimed,
        }
    }

    #[test]
    fn a_claim_takes_the_whole_file_first() {
        let mut segments = vec![segment(0, 8 * MIN_PIECE, false)];
        assert_eq!(claim(&mut segments), Some(0));
        assert_eq!(segments[0].remaining(), 8 * MIN_PIECE);
    }

    #[test]
    fn the_next_claim_splits_the_largest_piece() {
        let mut segments = vec![
            segment(0, 8 * MIN_PIECE, true),
            segment(8 * MIN_PIECE, 9 * MIN_PIECE, true),
        ];
        let index = claim(&mut segments).unwrap();
        assert_eq!(segments[index].pos, 4 * MIN_PIECE);
        assert_eq!(segments[index].end, 8 * MIN_PIECE);
        assert_eq!(segments[0].end, 4 * MIN_PIECE, "the parent stops early");
    }

    #[test]
    fn splits_stop_once_pieces_are_small() {
        let mut segments = vec![segment(0, 16 * MIN_PIECE, false)];
        while is_claimable(&segments) {
            assert!(claim(&mut segments).is_some());
        }
        // Equal-sized slow pieces are not a straggler, so nothing is split.
        assert_eq!(claim(&mut segments), None);
        assert!(
            segments
                .iter()
                .all(|segment| segment.remaining() >= MIN_PIECE)
        );
    }

    #[test]
    fn content_range_yields_the_bytes_it_carries() {
        let range = parse_content_range("bytes 100-199/1000").unwrap();
        assert_eq!(range.start, 100);
        assert_eq!(range.end, 199);
        // An unknown total still names the bytes that arrived.
        let range = parse_content_range("bytes 0-0/*").unwrap();
        assert_eq!((range.start, range.end), (0, 0));
    }

    #[test]
    fn a_malformed_content_range_is_rejected() {
        for value in ["", "items 0-1/2", "bytes 0/2", "bytes 5-1/9", "bytes a-b/2"] {
            assert!(
                parse_content_range(value).is_none(),
                "{value:?} must not parse"
            );
        }
    }
}
