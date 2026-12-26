//! Downloads that the system runs for the app, so they go on while the app is suspended.
//!
//! A file is downloaded in parts. MEGA's servers send no ETag or modification date, so the
//! system cannot resume a broken download and starts that part over. Finished parts wait in a
//! folder until the app runs. It then decrypts them into the partial file, in order.

use super::{MegaClient, TransferEnd, file_cipher, pause_loop, seconds_left};
use crate::worker::{Download, OutOfBandwidthError};
use anyhow::{Context, Result, anyhow, bail};
use cipher::{StreamCipher, StreamCipherSeek};
use log::error;
#[cfg(feature = "gui")]
use std::collections::HashSet;
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use tokio::select;
use tokio::sync::{Semaphore, watch};
use tokio::task::spawn_blocking;

/// The requested parts of one file. A part that is not listed was never requested or was stopped.
type Parts = HashMap<Range<u64>, PartState>;

/// Every part costs the system some work, so parts of very large files are longer.
const MAX_PARTS: u64 = 512;
/// How many files ask MEGA for their download link at once.
const MAX_LINK_REQUESTS: usize = 6;
/// How many files are decrypted at once.
const MAX_DECRYPTIONS: usize = 2;
const DECRYPTION_BUFFER_LENGTH: usize = 1024 * 1024;
/// Exists in the folder of a file while its download is running.
const RUNNING_MARKER: &str = "running";

const HTTP_OK: u16 = 200;
const HTTP_PARTIAL_CONTENT: u16 = 206;
const HTTP_OUT_OF_BANDWIDTH: u16 = 509;

/// Downloads parts of files outside the app and reports to [`SystemDownloads`].
pub trait DownloadService: Send + Sync {
    /// Starts to download a range of bytes. Reports about it use the same name.
    fn start(&self, name: &str, url: &str, range: Range<u64>);
    /// Stops downloads without reporting their end.
    fn stop(&self, names: &[String]);
}

/// Hands downloads to a [`DownloadService`] and keeps track of them.
pub struct SystemDownloads {
    service: Box<dyn DownloadService>,
    /// Has a folder for each file with its finished parts.
    folder: PathBuf,
    min_part_length: u64,
    files: Mutex<HashMap<String, TrackedFile>>,
    /// Whether the downloads from before this start of the app are known.
    ready: watch::Sender<bool>,
    link_requests: Semaphore,
    decryptions: Semaphore,
}

#[derive(Default)]
struct TrackedFile {
    parts: watch::Sender<Parts>,
    /// Whether a transfer of this session waits for the parts.
    in_use: bool,
}

/// Names a part, also after a restart. As text it is the path of the finished part.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PartName {
    file: String,
    range: Range<u64>,
}

/// A file while a transfer uses its parts. Dropping this stops the parts that still run.
struct ActiveFile<'a> {
    downloads: &'a SystemDownloads,
    download: &'a Download,
    file: String,
    parts: watch::Receiver<Parts>,
    /// Ranges that are not in the partial file yet.
    remaining: VecDeque<Range<u64>>,
    finished: bool,
}

/// How a download of the system ended.
#[derive(Debug)]
pub enum PartEnd {
    Answered {
        status: u16,
        /// The header `x-mega-time-left`, in seconds.
        time_left: Option<i64>,
        /// Moved away before the report returns.
        contents: PathBuf,
    },
    Failed(String),
    /// The system stopped it, for example because the user closed the app.
    Stopped,
}

#[derive(Debug, Clone)]
enum PartState {
    Running { received: u64 },
    Saved,
    Failed(PartFailure),
}

#[derive(Debug, Clone)]
enum PartFailure {
    OutOfBandwidth(OutOfBandwidthError),
    Other(String),
}

/// What a transfer does next.
enum Step {
    Append(Range<u64>),
    Request(Vec<Range<u64>>),
    Wait,
    Fail(PartFailure),
    Finish,
}

impl SystemDownloads {
    /// Uses `folder` for finished parts, and nothing else may use it. No part except the last
    /// one of a file is shorter than `min_part_length` bytes.
    pub fn new(
        service: impl DownloadService + 'static,
        folder: PathBuf,
        min_part_length: u64,
    ) -> Self {
        Self {
            service: Box::new(service),
            folder,
            min_part_length,
            files: Mutex::default(),
            ready: watch::Sender::new(false),
            link_requests: Semaphore::new(MAX_LINK_REQUESTS),
            decryptions: Semaphore::new(MAX_DECRYPTIONS),
        }
    }

    /// Takes over the downloads that still run from before this start of the app, by name and
    /// with the bytes received so far. Transfers wait until this is called.
    pub fn restore(&self, running: impl IntoIterator<Item = (String, u64)>) {
        for (name, received) in running {
            if let Some(name) = PartName::parse(&name) {
                self.change_parts(&name.file, |parts| {
                    parts
                        .entry(name.range)
                        .or_insert(PartState::Running { received });
                });
            }
        }
        self.ready.send_replace(true);
    }

    pub fn report_progress(&self, name: &str, total_received: u64) {
        let Some(name) = PartName::parse(name) else {
            return;
        };
        self.change_parts(&name.file, |parts| {
            // Without an entry, the part was stopped a moment ago.
            if let Some(PartState::Running { received }) = parts.get_mut(&name.range) {
                *received = total_received;
            }
        });
    }

    pub fn report_end(&self, name: &str, end: PartEnd) {
        let Some(name) = PartName::parse(name) else {
            return;
        };
        let state = match end {
            PartEnd::Answered {
                status,
                time_left,
                contents,
            } => match self.save(&name, status, time_left, &contents) {
                Ok(()) => Some(PartState::Saved),
                Err(failure) => Some(PartState::Failed(failure)),
            },
            PartEnd::Failed(reason) => Some(PartState::Failed(PartFailure::Other(reason))),
            PartEnd::Stopped => None,
        };
        self.change_parts(&name.file, |parts| {
            if let Some(state) = state {
                parts.insert(name.range, state);
            } else {
                parts.remove(&name.range);
            }
        });
    }

    /// Moves the contents of a part to its place, unless the server sent something else.
    fn save(
        &self,
        name: &PartName,
        status: u16,
        time_left: Option<i64>,
        contents: &Path,
    ) -> Result<(), PartFailure> {
        match status {
            HTTP_OK | HTTP_PARTIAL_CONTENT => (),
            HTTP_OUT_OF_BANDWIDTH => {
                let retry_after = time_left.and_then(seconds_left);
                return Err(PartFailure::OutOfBandwidth(OutOfBandwidthError {
                    retry_after,
                }));
            }
            _ => {
                return Err(PartFailure::Other(format!(
                    "MEGA file download HTTP error: status {status}"
                )));
            }
        }

        let expected = name.range.end - name.range.start;
        fs::metadata(contents)
            .and_then(|metadata| {
                // A server that ignores the range sends the whole file.
                if metadata.len() != expected {
                    let length = metadata.len();
                    let reason = format!("MEGA sent {length} instead of {expected} bytes");
                    return Err(io::Error::other(reason));
                }
                fs::create_dir_all(self.folder.join(&name.file))?;
                fs::rename(contents, self.folder.join(name.to_string()))
            })
            .map_err(|error| PartFailure::Other(format!("saving a downloaded part: {error}")))
    }

    /// Whether the file was being downloaded when the app last stopped running.
    #[cfg(feature = "gui")]
    pub(crate) fn was_running(&self, handle: &str) -> bool {
        self.marker(&file_key(handle)).exists()
    }

    /// Stops the download of a file and deletes its finished parts.
    #[cfg(feature = "gui")]
    pub(crate) fn discard(&self, handle: &str) {
        self.discard_file(&file_key(handle));
    }

    /// Discards everything that is neither listed nor used by a running transfer.
    #[cfg(feature = "gui")]
    pub(crate) async fn discard_except(&self, handles: HashSet<String>) {
        self.wait_until_ready().await;
        let mut files: HashSet<String> = self.tracked_files().keys().cloned().collect();
        if let Ok(entries) = fs::read_dir(&self.folder) {
            files.extend(
                entries
                    .flatten()
                    .filter_map(|entry| entry.file_name().into_string().ok()),
            );
        }
        for handle in &handles {
            files.remove(&file_key(handle));
        }
        for file in files {
            let in_use = self
                .tracked_files()
                .get(&file)
                .is_some_and(|file| file.in_use);
            if !in_use {
                self.discard_file(&file);
            }
        }
    }

    fn discard_file(&self, file: &str) {
        self.stop_parts(file, |_| true);
        self.tracked_files().remove(file);
        if let Err(error) = fs::remove_dir_all(self.folder.join(file))
            && error.kind() != io::ErrorKind::NotFound
        {
            error!("Cannot delete downloaded parts: {error}");
        }
    }

    /// Stops those running parts of a file that `is_unwanted` selects.
    fn stop_parts(&self, file: &str, is_unwanted: impl Fn(&Range<u64>) -> bool) {
        let mut stopped = Vec::new();
        self.change_parts(file, |parts| {
            parts.retain(|range, state| {
                let stop = matches!(state, PartState::Running { .. }) && is_unwanted(range);
                if stop {
                    stopped.push(PartName::new(file, range).to_string());
                }
                !stop
            });
        });
        if !stopped.is_empty() {
            self.service.stop(&stopped);
        }
    }

    /// Lists finished parts that an earlier transfer, or an earlier start of the app, left.
    fn saved_parts(&self, file: &str) -> Vec<Range<u64>> {
        let Ok(entries) = fs::read_dir(self.folder.join(file)) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| parse_range(entry.file_name().to_str()?))
            .collect()
    }

    fn marker(&self, file: &str) -> PathBuf {
        self.folder.join(file).join(RUNNING_MARKER)
    }

    async fn wait_until_ready(&self) {
        // This fails only without a sender, and self owns it.
        let _ = self.ready.subscribe().wait_for(|ready| *ready).await;
    }

    fn change_parts(&self, file: &str, change: impl FnOnce(&mut Parts)) {
        let mut files = self.tracked_files();
        let tracked = files.entry(file.to_string()).or_default();
        tracked.parts.send_modify(change);
    }

    fn tracked_files(&self) -> MutexGuard<'_, HashMap<String, TrackedFile>> {
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Splits a file in the same way every time, so parts from before a restart fit.
    fn split(&self, size: u64) -> impl Iterator<Item = Range<u64>> {
        let length = size
            .div_ceil(MAX_PARTS)
            .max(1)
            .next_multiple_of(self.min_part_length);
        (0..size.div_ceil(length)).map(move |index| {
            let start = index * length;
            start..size.min(start + length)
        })
    }
}

impl PartName {
    fn new(file: &str, range: &Range<u64>) -> Self {
        Self {
            file: file.to_string(),
            range: range.clone(),
        }
    }

    fn parse(name: &str) -> Option<Self> {
        let (file, range) = name.split_once('/')?;
        Some(Self {
            file: file.to_string(),
            range: parse_range(range)?,
        })
    }
}

impl fmt::Display for PartName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}-{}", self.file, self.range.start, self.range.end)
    }
}

impl<'a> ActiveFile<'a> {
    /// Continues after the first `appended` bytes, with the parts that exist or still run.
    fn new(
        downloads: &'a SystemDownloads,
        download: &'a Download,
        appended: u64,
    ) -> io::Result<Self> {
        let file = file_key(&download.node.handle);
        // A part that was only appended in part is appended again.
        let remaining: VecDeque<_> = downloads
            .split(download.node.size)
            .filter(|range| range.end > appended)
            .collect();
        downloads.stop_parts(&file, |range| !remaining.contains(range));
        downloads.change_parts(&file, |parts| {
            parts.retain(|_, state| matches!(state, PartState::Running { .. }));
            for range in downloads.saved_parts(&file) {
                parts.insert(range, PartState::Saved);
            }
        });

        fs::create_dir_all(downloads.folder.join(&file))?;
        File::create(downloads.marker(&file))?;
        let mut files = downloads.tracked_files();
        let tracked = files.entry(file.clone()).or_default();
        tracked.in_use = true;
        let parts = tracked.parts.subscribe();
        drop(files);

        Ok(Self {
            downloads,
            download,
            file,
            parts,
            remaining,
            finished: false,
        })
    }

    fn next_step(&mut self) -> Step {
        let parts = self.parts.borrow_and_update();
        let Some(next) = self.remaining.front() else {
            return Step::Finish;
        };
        if matches!(parts.get(next), Some(PartState::Saved)) {
            return Step::Append(next.clone());
        }

        let missing: Vec<_> = self
            .remaining
            .iter()
            .filter(|range| !parts.contains_key(range))
            .cloned()
            .collect();
        if !missing.is_empty() {
            return Step::Request(missing);
        }

        // The other parts go on after one fails, so a new attempt has less to do.
        let mut failure = None;
        for range in &self.remaining {
            match parts.get(range) {
                Some(PartState::Running { .. }) => return Step::Wait,
                Some(PartState::Failed(reason)) => {
                    failure.get_or_insert(reason);
                }
                Some(PartState::Saved) | None => (),
            }
        }
        failure.map_or(Step::Wait, |reason| Step::Fail(reason.clone()))
    }

    /// Bytes in the partial file and in parts that are finished or running.
    fn downloaded(&self) -> u64 {
        let Some(next) = self.remaining.front() else {
            return self.download.node.size;
        };
        let parts = self.parts.borrow();
        let received: u64 = self
            .remaining
            .iter()
            .map(|range| match parts.get(range) {
                Some(PartState::Running { received }) => *received,
                Some(PartState::Saved) => range.end - range.start,
                Some(PartState::Failed(_)) | None => 0,
            })
            .sum();
        next.start + received
    }

    fn has_saved_parts(&self) -> bool {
        let parts = self.parts.borrow();
        self.remaining
            .iter()
            .any(|range| matches!(parts.get(range), Some(PartState::Saved)))
    }

    fn start(&self, url: &str, missing: Vec<Range<u64>>) {
        for range in missing {
            self.download.record_request();
            let name = PartName::new(&self.file, &range).to_string();
            self.downloads.change_parts(&self.file, |parts| {
                parts.insert(range.clone(), PartState::Running { received: 0 });
            });
            self.downloads.service.start(&name, url, range);
        }
    }

    /// Decrypts a finished part to its place in the partial file and deletes it.
    async fn append(&mut self, range: Range<u64>, dest_path: &Path) -> Result<()> {
        let _permit = self.downloads.decryptions.acquire().await?;
        let name = PartName::new(&self.file, &range).to_string();
        let part_path = self.downloads.folder.join(name);
        let dest_path = dest_path.to_path_buf();
        let mut cipher = file_cipher(&self.download.node);
        let start = range.start;
        spawn_blocking(move || {
            cipher.seek(start);
            let mut part = File::open(&part_path)?;
            let mut dest = OpenOptions::new().write(true).open(dest_path)?;
            dest.seek(SeekFrom::Start(start))?;
            let mut buffer = vec![0; DECRYPTION_BUFFER_LENGTH];
            loop {
                let length = part.read(&mut buffer)?;
                if length == 0 {
                    break;
                }
                cipher.apply_keystream(&mut buffer[..length]);
                dest.write_all(&buffer[..length])?;
            }
            fs::remove_file(part_path)
        })
        .await?
        .context("decrypting a downloaded part")?;

        self.remaining.pop_front();
        self.downloads.change_parts(&self.file, |parts| {
            parts.remove(&range);
        });
        Ok(())
    }
}

impl Drop for ActiveFile<'_> {
    fn drop(&mut self) {
        if self.download.stop.is_cancelled() {
            self.downloads.discard_file(&self.file);
            return;
        }
        self.downloads.stop_parts(&self.file, |_| true);
        // What the stopped parts had received is lost.
        self.download.set_downloaded(self.downloaded());
        if let Some(tracked) = self.downloads.tracked_files().get_mut(&self.file) {
            tracked.in_use = false;
        }
        // The app still has to check a finished file, so until then it counts as running.
        if !self.finished {
            let _ = fs::remove_file(self.downloads.marker(&self.file));
        }
    }
}

impl From<PartFailure> for anyhow::Error {
    fn from(failure: PartFailure) -> Self {
        match failure {
            PartFailure::OutOfBandwidth(limit) => limit.into(),
            PartFailure::Other(reason) => anyhow!(reason),
        }
    }
}

impl MegaClient {
    /// Downloads a file like `transfer_file`, but leaves the download itself to the system.
    pub(super) async fn transfer_by_system(
        &self,
        downloads: &SystemDownloads,
        download: &Download,
        dest_path: &Path,
    ) -> Result<TransferEnd> {
        let mut pause_receiver = download.pause_receiver();
        select! {
            _ = pause_loop(&mut pause_receiver) => {
                download.mark_paused_if_requested();
                Ok(TransferEnd::Paused)
            }
            result = self.transfer_parts(downloads, download, dest_path) => result,
        }
    }

    async fn transfer_parts(
        &self,
        downloads: &SystemDownloads,
        download: &Download,
        dest_path: &Path,
    ) -> Result<TransferEnd> {
        downloads.wait_until_ready().await;
        let appended = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dest_path)
            .and_then(|partial| partial.metadata())
            .with_context(|| format!("opening {dest_path:?}"))?
            .len();
        let mut file =
            ActiveFile::new(downloads, download, appended).context("preparing the download")?;
        let resumed = appended > 0 || file.has_saved_parts();
        download.start(file.downloaded()).await;

        loop {
            match file.next_step() {
                Step::Append(range) => file.append(range, dest_path).await?,
                Step::Request(missing) => {
                    let _permit = downloads.link_requests.acquire().await?;
                    download.record_request();
                    let (url, remote_size) = self.get_download_url(&download.node).await?;
                    if remote_size != download.node.size {
                        let expected = download.node.size;
                        bail!("MEGA has {remote_size} bytes of this file instead of {expected}");
                    }
                    file.start(&url, missing);
                }
                // This fails only without a sender. Then the file was discarded.
                Step::Wait => file.parts.changed().await?,
                Step::Fail(failure) => return Err(failure.into()),
                Step::Finish => {
                    file.finished = true;
                    return Ok(TransferEnd::Finished { resumed });
                }
            }
            download.set_downloaded(file.downloaded());
        }
    }
}

/// Handles come from links and servers and differ in case, which paths may not.
fn file_key(handle: &str) -> String {
    handle.bytes().map(|byte| format!("{byte:02x}")).collect()
}

fn parse_range(text: &str) -> Option<Range<u64>> {
    let (start, end) = text.split_once('-')?;
    let range = start.parse().ok()?..end.parse().ok()?;
    (!range.is_empty()).then_some(range)
}
