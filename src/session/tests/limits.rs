use crate::config::Config;
use crate::session::{SessionEvent, TransferSession};
use crate::worker::tests::{make_download, next_message};
use crate::worker::{Download, DownloadDriver, RunnerMessage};
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

const SMALL: u64 = 1024;
const WEIGHT_TWO: u64 = 8 * 1024 * 1024;

struct Started {
    handle: String,
    release: oneshot::Sender<()>,
}

// Stand in for the external downloader so each transfer completes on demand.
#[derive(Clone)]
struct GatedDriver(mpsc::UnboundedSender<Started>);

impl DownloadDriver for GatedDriver {
    async fn download_file(&self, download: &Download, dest_path: &Path) -> anyhow::Result<bool> {
        let (release, gate) = oneshot::channel();
        self.0
            .send(Started {
                handle: download.node.handle.clone(),
                release,
            })
            .expect("test is listening for download starts");
        gate.await?;
        tokio::fs::File::create(dest_path)
            .await?
            .set_len(download.node.size)
            .await?;
        Ok(true)
    }
}

struct Fixture {
    driver: GatedDriver,
    session: TransferSession<GatedDriver>,
    started: mpsc::UnboundedReceiver<Started>,
    runner: mpsc::Receiver<RunnerMessage>,
    dir: TempDir,
}

fn limits(max_workers: usize, concurrency_budget: usize) -> Config {
    Config {
        max_workers,
        concurrency_budget,
        ..Config::default()
    }
}

impl Fixture {
    fn new(workers: usize, budget: usize) -> Self {
        let (driver, started) = mpsc::unbounded_channel();
        let (sender, runner) = mpsc::channel(32);
        let driver = GatedDriver(driver);
        let mut session = TransferSession::new(driver.clone(), limits(workers, budget));
        session.set_runner_sender(sender);
        Self {
            driver,
            session,
            started,
            runner,
            dir: TempDir::new().expect("download directory"),
        }
    }

    fn resize(&mut self, workers: usize, budget: usize) {
        self.session
            .update_config(self.driver.clone(), limits(workers, budget))
            .expect("resize session");
    }

    fn queue(&mut self, name: &str, size: u64) -> Download {
        let download = make_download(name, size, self.dir.path().to_owned());
        assert_eq!(
            self.session
                .add_downloads([download.clone()])
                .expect("queue transfer"),
            1
        );
        download
    }

    async fn expect_start(&mut self, download: &Download) -> Started {
        let transfer = timeout(Duration::from_secs(5), self.started.recv())
            .await
            .expect("queued transfer never reached driver")
            .expect("driver disconnected");
        assert_eq!(transfer.handle, download.node.handle);
        transfer
    }

    async fn start(&mut self, name: &str, size: u64) -> Started {
        let download = self.queue(name, size);
        self.expect_start(&download).await
    }

    async fn expect_waiting(&mut self) {
        match timeout(Duration::from_millis(200), self.started.recv()).await {
            Err(_) => (),
            Ok(Some(transfer)) => panic!("{} started above the configured limit", transfer.handle),
            Ok(None) => panic!("driver disconnected"),
        }
    }

    async fn complete(&mut self, transfer: Started) {
        transfer
            .release
            .send(())
            .expect("running transfer was interrupted");
        loop {
            let message = next_message(&mut self.runner).await;
            for event in self.session.handle_runner_message(message) {
                match event {
                    SessionEvent::TransferTerminal(download, _) => {
                        assert_eq!(download.node.handle, transfer.handle);
                        return;
                    }
                    SessionEvent::TransferActive(_) => (),
                    other => panic!("unexpected transfer event {other:?}"),
                }
            }
        }
    }
}

#[tokio::test]
async fn shrinking_workers_waits_for_in_flight_transfers_to_drain() {
    let mut f = Fixture::new(3, 10);
    let a = f.start("part-a.bin", SMALL).await;
    let b = f.start("part-b.bin", SMALL).await;
    let c = f.start("part-c.bin", SMALL).await;
    let queued = f.queue("part-d.bin", SMALL);

    f.resize(1, 10);
    f.complete(a).await;
    f.expect_waiting().await;
    f.complete(b).await;
    f.expect_waiting().await;
    f.complete(c).await;
    let d = f.expect_start(&queued).await;
    f.complete(d).await;
    f.session.finish().await;
}

#[tokio::test]
async fn repeated_worker_resizes_admit_exactly_the_final_worker_count() {
    let mut f = Fixture::new(1, 10);
    let a = f.start("disc-a.iso", SMALL).await;
    f.resize(3, 10);
    f.resize(1, 10);
    f.resize(3, 10);
    f.resize(1, 10);
    f.resize(2, 10);

    let b = f.start("disc-b.iso", SMALL).await;
    let queued = f.queue("disc-c.iso", SMALL);
    f.expect_waiting().await;
    f.complete(a).await;
    let c = f.expect_start(&queued).await;
    f.complete(b).await;
    f.complete(c).await;
    f.session.finish().await;
}

#[tokio::test]
async fn added_workers_share_the_weighted_budget_with_running_workers() {
    let mut f = Fixture::new(1, 3);
    let archive = f.start("archive.zip", WEIGHT_TWO).await;
    f.resize(3, 3);
    let index = f.start("index.txt", SMALL).await;
    let queued = f.queue("checksums.txt", SMALL);
    f.expect_waiting().await;
    f.complete(index).await;
    let checksums = f.expect_start(&queued).await;
    f.complete(checksums).await;
    f.complete(archive).await;
    f.session.finish().await;
}

#[tokio::test]
async fn budget_only_growth_wakes_a_waiting_transfer() {
    let mut f = Fixture::new(3, 1);
    let a = f.start("chapter-a.flac", WEIGHT_TWO).await;
    let queued = f.queue("chapter-b.flac", WEIGHT_TWO);
    f.expect_waiting().await;
    f.resize(3, 3);
    f.expect_waiting().await;
    f.resize(3, 4);
    let b = f.expect_start(&queued).await;
    let next = f.queue("chapter-c.flac", WEIGHT_TWO);
    f.expect_waiting().await;
    f.complete(a).await;
    let c = f.expect_start(&next).await;
    f.complete(b).await;
    f.complete(c).await;
    f.session.finish().await;
}

#[tokio::test]
async fn budget_only_shrink_counts_weight_already_in_flight() {
    let mut f = Fixture::new(3, 4);
    let a = f.start("volume-a.zip", WEIGHT_TWO).await;
    let b = f.start("volume-b.zip", WEIGHT_TWO).await;
    let queued = f.queue("manifest.txt", SMALL);
    f.expect_waiting().await;
    f.resize(3, 2);
    f.complete(a).await;
    f.expect_waiting().await;
    f.complete(b).await;
    let manifest = f.expect_start(&queued).await;
    f.complete(manifest).await;
    f.session.finish().await;
}
