//! Downloads that the system runs in parts, as on iOS, from a stand-in for that system.

use super::mega_server::{MegaServer, encrypt_ctr_zero_key, recording, recording_download};
use super::{next_message, wait_for_paused};
use crate::client::MegaClient;
use crate::client::tests::file_node_with_contents;
use crate::config::Config;
use crate::worker::{Download, OutOfBandwidthError, TransferOutcome};
use crate::{DownloadService, MegaFile, PartEnd, SessionEvent, SystemDownloads, TransferSession};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::mpsc::channel;
use tokio::task::AbortHandle;
use tokio::time::{sleep, timeout};

const PART: u64 = 1024 * 1024;

/// Downloads parts outside the client, like the system does.
#[derive(Clone, Default)]
pub(crate) struct FakeSystem(Arc<State>);

#[derive(Default)]
struct State {
    downloads: OnceLock<&'static SystemDownloads>,
    requested: Mutex<Vec<(String, Range<u64>)>>,
    running: Mutex<HashMap<String, AbortHandle>>,
    /// Parts by their start that never finish.
    stuck: Mutex<HashSet<u64>>,
    /// The next answer for a part by its start, in place of its contents.
    refusals: Mutex<HashMap<u64, (u16, Option<i64>)>>,
}

impl FakeSystem {
    /// The system as a new start of the app finds it, with finished parts in `folder`.
    pub(crate) fn start(folder: &Path) -> (Self, &'static SystemDownloads) {
        let system = Self::default();
        let downloads = SystemDownloads::new(system.clone(), folder.join("parts"), PART);
        // The app keeps it for as long as it runs, too.
        let downloads: &'static _ = Box::leak(Box::new(downloads));
        assert!(system.0.downloads.set(downloads).is_ok());
        (system, downloads)
    }

    pub(crate) fn hold(&self, parts: impl IntoIterator<Item = u64>) {
        *self.0.stuck.lock().unwrap() = parts.into_iter().collect();
    }

    fn refuse(&self, part: u64, status: u16, time_left: Option<i64>) {
        let mut refusals = self.0.refusals.lock().unwrap();
        refusals.insert(part, (status, time_left));
    }

    /// Where the requested parts start, sorted, since the last call.
    fn take_requested(&self) -> Vec<u64> {
        let requested = std::mem::take(&mut *self.0.requested.lock().unwrap());
        let mut starts: Vec<_> = requested
            .into_iter()
            .map(|(_, range)| range.start)
            .collect();
        starts.sort();
        starts
    }

    /// Runs downloads that an earlier start of the app requested. They wait for `finish`.
    pub(crate) fn take_over(&self, downloads: &[(String, u64)]) {
        let mut running = self.0.running.lock().unwrap();
        for (name, _) in downloads {
            let task = tokio::spawn(std::future::pending::<()>());
            running.insert(name.clone(), task.abort_handle());
        }
    }

    /// Ends a running part with what the server sends for it.
    pub(crate) fn finish(&self, name: &str, encrypted: &[u8]) {
        self.0.running.lock().unwrap().remove(name);
        let (file, path) = tempfile::NamedTempFile::new().unwrap().keep().unwrap();
        drop(file);
        std::fs::write(&path, encrypted).unwrap();
        let end = PartEnd::Answered {
            status: 206,
            time_left: None,
            contents: path,
        };
        self.0.downloads.get().unwrap().report_end(name, end);
    }

    pub(crate) fn running(&self) -> Vec<String> {
        self.0.running.lock().unwrap().keys().cloned().collect()
    }
}

impl DownloadService for FakeSystem {
    fn start(&self, name: &str, url: &str, range: Range<u64>) {
        let state = self.0.clone();
        let requested = (name.to_string(), range.clone());
        state.requested.lock().unwrap().push(requested);
        let (task_name, url) = (name.to_string(), url.to_string());
        let task = tokio::spawn(async move {
            let last = range.end - 1;
            let response = reqwest::Client::new()
                .get(url)
                .header("Range", format!("bytes={}-{last}", range.start))
                .send()
                .await
                .expect("local server answers");
            let mut status = response.status().as_u16();
            let contents = response.bytes().await.expect("read part");
            let downloads = state.downloads.get().expect("app is running");
            downloads.report_progress(&task_name, contents.len() as u64 / 2);
            if state.stuck.lock().unwrap().contains(&range.start) {
                std::future::pending::<()>().await;
            }

            let refusal = state.refusals.lock().unwrap().remove(&range.start);
            let mut time_left = None;
            if let Some(refusal) = refusal {
                (status, time_left) = refusal;
            }
            state.running.lock().unwrap().remove(&task_name);
            let file = tempfile::NamedTempFile::new().expect("temp file");
            std::fs::write(file.path(), contents).expect("write part");
            let contents = file.path().to_path_buf();
            let answered = PartEnd::Answered {
                status,
                time_left,
                contents,
            };
            downloads.report_end(&task_name, answered);
        });
        let mut running = self.0.running.lock().unwrap();
        running.insert(name.to_string(), task.abort_handle());
    }

    fn stop(&self, names: &[String]) {
        let mut running = self.0.running.lock().unwrap();
        for name in names {
            running.remove(name).expect("part is running").abort();
        }
    }
}

pub(crate) async fn wait_until(condition: impl Fn() -> bool) {
    timeout(Duration::from_secs(10), async {
        while !condition() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("condition was never met");
}

fn length(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |metadata| metadata.len())
}

/// Finished parts, without the marker of a running download.
fn finished_parts(folder: &Path) -> usize {
    let Ok(files) = std::fs::read_dir(folder.join("parts")) else {
        return 0;
    };
    files
        .flat_map(|file| std::fs::read_dir(file.unwrap().path()).unwrap())
        .filter(|part| part.as_ref().unwrap().file_name() != "running")
        .count()
}

struct Fixture {
    temp: TempDir,
    contents: Vec<u8>,
    server: MegaServer,
    download: Download,
    partial: PathBuf,
}

impl Fixture {
    /// A file of three parts.
    async fn new() -> Self {
        let temp = TempDir::new().expect("temp dir");
        let contents = recording();
        Self {
            server: MegaServer::start(vec![contents.clone()], true).await,
            download: recording_download(temp.path(), &contents),
            partial: temp.path().join("concert.wav.partial"),
            contents,
            temp,
        }
    }

    fn client(&self, downloads: &'static SystemDownloads) -> MegaClient {
        self.server.client().with_system_downloads(downloads)
    }

    fn assert_complete(&self) {
        assert!(std::fs::read(&self.partial).unwrap() == self.contents);
        assert_eq!(finished_parts(self.temp.path()), 0);
    }
}

#[tokio::test]
async fn parts_are_joined_whatever_order_they_finish_in() {
    let fixture = Fixture::new().await;
    let (system, downloads) = FakeSystem::start(fixture.temp.path());
    downloads.restore([]);
    system.hold([0]);
    let client = fixture.client(downloads);
    let transfer = client.download_file(&fixture.download, &fixture.partial);
    let release_first = async {
        wait_until(|| finished_parts(fixture.temp.path()) == 2).await;
        assert_eq!(length(&fixture.partial), 0, "the first part is missing");
        let downloaded = fixture.download.downloaded.load(Ordering::Relaxed) as u64;
        assert_eq!(downloaded, 2 * PART + PART / 2, "running parts count too");
        let [first] = system.running().try_into().expect("one part is running");
        let encrypted = encrypt_ctr_zero_key(&fixture.contents);
        system.finish(&first, &encrypted[..PART as usize]);
    };

    let (complete, ()) = tokio::join!(transfer, release_first);

    assert!(complete.expect("download"));
    assert_eq!(system.take_requested(), [0, PART, 2 * PART]);
    fixture.assert_complete();
}

#[tokio::test]
async fn a_download_goes_on_after_the_system_ended_the_app() {
    let fixture = Fixture::new().await;
    let handle = &fixture.download.node.handle;
    let (system, downloads) = FakeSystem::start(fixture.temp.path());
    downloads.restore([]);
    system.hold([PART]);
    let client = fixture.client(downloads);
    let mut transfer = Box::pin(client.download_file(&fixture.download, &fixture.partial));
    tokio::select! {
        _ = &mut transfer => panic!("one part is stuck"),
        () = wait_until(|| {
            length(&fixture.partial) == PART && finished_parts(fixture.temp.path()) == 1
        }) => (),
    }
    // Nothing gets to clean up when the system ends an app.
    std::mem::forget(transfer);
    let [running] = system.running().try_into().expect("one part is running");

    let (next_system, downloads) = FakeSystem::start(fixture.temp.path());
    assert!(downloads.was_running(handle));
    let encrypted = encrypt_ctr_zero_key(&fixture.contents);
    let client = fixture.client(downloads);
    let transfer = client.download_file(&fixture.download, &fixture.partial);
    let finish_part = async {
        downloads.restore([(running.clone(), 4096)]);
        let downloaded = || fixture.download.downloaded.load(Ordering::Relaxed) as u64;
        wait_until(|| downloaded() == 2 * PART + 4096).await;
        next_system.finish(&running, &encrypted[PART as usize..2 * PART as usize]);
    };
    let (complete, ()) = tokio::join!(transfer, finish_part);

    assert!(complete.expect("download"));
    assert!(
        next_system.take_requested().is_empty(),
        "nothing is downloaded twice"
    );
    fixture.assert_complete();
    assert!(
        downloads.was_running(handle),
        "until the app has the result"
    );
    downloads.discard(handle);
    assert!(!downloads.was_running(handle));
}

#[tokio::test]
async fn pausing_stops_running_parts_and_keeps_finished_ones() {
    let fixture = Fixture::new().await;
    let (system, downloads) = FakeSystem::start(fixture.temp.path());
    downloads.restore([]);
    system.hold([0]);
    let client = fixture.client(downloads);
    let transfer = client.download_file(&fixture.download, &fixture.partial);
    let mut stopped = String::new();
    let pause = async {
        wait_until(|| finished_parts(fixture.temp.path()) == 2).await;
        stopped = system.running().pop().expect("one part is running");
        fixture.download.pause();
        wait_for_paused(&fixture.download).await;
    };
    let (complete, ()) = tokio::join!(transfer, pause);
    assert!(!complete.expect("pausing is no failure"));
    let downloaded = fixture.download.downloaded.load(Ordering::Relaxed) as u64;
    assert_eq!(downloaded, 2 * PART, "only finished parts are kept");
    assert!(system.running().is_empty());
    assert!(!downloads.was_running(&fixture.download.node.handle));
    assert_eq!(system.take_requested().len(), 3);

    // A report can already be on its way when a part is stopped.
    downloads.report_progress(&stopped, 100);
    system.hold([]);
    fixture.download.resume();
    let complete = client.download_file(&fixture.download, &fixture.partial);

    assert!(complete.await.expect("download"));
    assert_eq!(system.take_requested(), [0]);
    fixture.assert_complete();
}

#[tokio::test]
async fn cancelling_stops_and_deletes_every_part() {
    let fixture = Fixture::new().await;
    let (system, downloads) = FakeSystem::start(fixture.temp.path());
    downloads.restore([]);
    system.hold([0]);
    let (sender, mut receiver) = channel(16);
    let mut session = TransferSession::new(fixture.client(downloads), Config::default());
    session.set_runner_sender(sender);
    session
        .add_downloads([fixture.download.clone()])
        .expect("queue download");
    wait_until(|| finished_parts(fixture.temp.path()) == 2).await;

    fixture.download.cancel();

    loop {
        let events = session.handle_runner_message(next_message(&mut receiver).await);
        if let Some(SessionEvent::TransferTerminal(_, outcome)) = events.first() {
            assert_eq!(*outcome, TransferOutcome::Cancelled);
            break;
        }
    }
    assert!(system.running().is_empty());
    assert_eq!(finished_parts(fixture.temp.path()), 0);
    session.finish().await;
}

#[tokio::test]
async fn a_refused_part_is_the_only_one_requested_again() {
    let fixture = Fixture::new().await;
    let (system, downloads) = FakeSystem::start(fixture.temp.path());
    downloads.restore([]);
    let client = fixture.client(downloads);

    system.refuse(PART, 509, Some(1800));
    let error = client
        .download_file(&fixture.download, &fixture.partial)
        .await
        .expect_err("out of bandwidth");
    let limit = error.downcast_ref::<OutOfBandwidthError>();
    let retry_after = limit.expect("bandwidth error").retry_after;
    assert_eq!(retry_after, Some(Duration::from_secs(1800)));
    assert_eq!(length(&fixture.partial), PART);
    assert_eq!(system.take_requested().len(), 3);

    // Download links expire while parts wait in a long queue.
    system.refuse(PART, 403, None);
    let error = client
        .download_file(&fixture.download, &fixture.partial)
        .await
        .expect_err("expired link");
    assert!(error.to_string().contains("403"), "{error}");
    assert_eq!(system.take_requested(), [PART]);

    let complete = client.download_file(&fixture.download, &fixture.partial);
    assert!(complete.await.expect("download"));
    assert_eq!(system.take_requested(), [PART]);
    fixture.assert_complete();
}

#[tokio::test]
async fn a_server_that_ignores_ranges_is_reported() {
    let fixture = Fixture::new().await;
    let (_system, downloads) = FakeSystem::start(fixture.temp.path());
    downloads.restore([]);
    let server = MegaServer::start(vec![fixture.contents.clone()], false).await;

    let error = server
        .client()
        .with_system_downloads(downloads)
        .download_file(&fixture.download, &fixture.partial)
        .await
        .expect_err("whole file in place of a part");

    assert!(
        error.to_string().contains("3145728 instead of 1048576"),
        "{error}"
    );
    assert_eq!(length(&fixture.partial), 0);
}

#[tokio::test]
async fn every_download_is_handed_over_at_once() {
    let fixture = Fixture::new().await;
    let (system, downloads) = FakeSystem::start(fixture.temp.path());
    downloads.restore([]);
    system.hold([0, PART, 2 * PART]);
    let (sender, _receiver) = channel(64);
    let one_at_a_time = Config {
        max_workers: 1,
        concurrency_budget: 1,
        ..Config::default()
    };
    let mut session = TransferSession::new(fixture.client(downloads), one_at_a_time);
    session.set_runner_sender(sender);

    // The app can only hand downloads over until it is suspended.
    for name in ["overture.wav", "aria.wav", "finale.wav"] {
        let node = file_node_with_contents(name, name, &fixture.contents);
        let file = MegaFile::new(node, PathBuf::from("Live"));
        let download = Download::new(&file, fixture.temp.path());
        session.add_downloads([download]).expect("queue download");
    }

    wait_until(|| system.running().len() == 9).await;
    session.abort_background();
    wait_until(|| system.running().is_empty()).await;
}
