//! Follows downloads through MEGA's bandwidth limit with a supplied clock.

use crate::config::Config;
use crate::session::{SessionEvent, TransferSession};
use crate::worker::tests::fake_driver::{DriverAction, FakeDriver};
use crate::worker::tests::{make_download, make_driver, next_message};
use crate::worker::{Download, RunnerMessage};
use std::time::{Duration, SystemTime};
use tokio::sync::mpsc::{Receiver, channel};
use tokio::time::timeout;

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(60 * 60);

struct Fixture {
    session: TransferSession<FakeDriver>,
    receiver: Receiver<RunnerMessage>,
    folder: tempfile::TempDir,
}

impl Fixture {
    fn new(actions: Vec<DriverAction>) -> Self {
        let (sender, receiver) = channel(64);
        let config = Config {
            max_workers: 1,
            ..Config::default()
        };
        let mut session = TransferSession::new(make_driver(actions), config);
        session.set_runner_sender(sender);
        Self {
            session,
            receiver,
            folder: tempfile::TempDir::new().expect("temp dir"),
        }
    }

    fn download(&self, name: &str) -> Download {
        make_download(name, 4, self.folder.path().to_path_buf())
    }

    /// Handles messages until an event matches.
    async fn run_until(&mut self, matches: impl Fn(&SessionEvent) -> bool) {
        timeout(Duration::from_secs(5), async {
            loop {
                let message = next_message(&mut self.receiver).await;
                let events = self.session.handle_runner_message(message);
                if events.iter().any(&matches) {
                    return;
                }
            }
        })
        .await
        .expect("expected event never came");
    }

    async fn run_until_limited(&mut self) {
        self.run_until(|event| matches!(event, SessionEvent::OutOfBandwidth(_)))
            .await;
    }

    fn report_limit(&mut self, download: &Download, retry_after: Option<Duration>) {
        self.session
            .handle_runner_message(RunnerMessage::OutOfBandwidth {
                session_id: self.session.id,
                handle: download.node.handle.clone(),
                error: "limit".to_string(),
                retry_after,
            });
    }

    /// Whether the wait ends between these two moments from now.
    fn wait_ends_between(&self, earliest: Duration, latest: Duration) -> bool {
        let (resume_at, _) = self.session.quota_wait().expect("session is waiting");
        let now = SystemTime::now();
        resume_at > now + earliest && resume_at <= now + latest
    }
}

#[tokio::test]
async fn running_and_queued_downloads_resume_when_the_limit_ends() {
    let mut fixture = Fixture::new(vec![DriverAction::OutOfBandwidth(Some(2 * HOUR))]);
    let running = fixture.download("running.iso");
    let queued = fixture.download("queued.iso");
    let kept = fixture.download("paused-by-user.iso");
    kept.pause();
    let downloads = [running.clone(), queued.clone(), kept.clone()];
    fixture.session.add_downloads(downloads).expect("queue");

    fixture.run_until_limited().await;

    assert!(running.is_paused() && queued.is_paused());
    assert_eq!(fixture.session.quota_wait().unwrap().1, 2);
    let now = SystemTime::now();
    assert!(!fixture.session.resume_after_quota(now + 2 * HOUR - MINUTE));
    assert!(running.is_paused() && queued.is_paused());

    assert!(fixture.session.resume_after_quota(now + 2 * HOUR + MINUTE));
    assert!(fixture.session.quota_wait().is_none());
    assert!(kept.is_paused(), "the user paused this one");
    kept.cancel();
    fixture
        .run_until(|event| matches!(event, SessionEvent::Drained))
        .await;
    for name in ["running.iso", "queued.iso"] {
        assert!(fixture.folder.path().join(name).exists(), "{name}");
    }
    fixture.session.finish().await;
}

#[tokio::test]
async fn the_wait_follows_megas_answer_within_limits() {
    for (retry_after, earliest, latest) in [
        (None, 59 * MINUTE, HOUR),
        (Some(20 * MINUTE), 19 * MINUTE, 20 * MINUTE),
        (Some(Duration::from_secs(1)), 59 * MINUTE / 60, MINUTE),
        (Some(1_000 * HOUR), 23 * HOUR, 24 * HOUR),
    ] {
        let mut fixture = Fixture::new(vec![]);
        let download = fixture.download("disc.iso");
        fixture.report_limit(&download, retry_after);
        assert!(
            fixture.wait_ends_between(earliest, latest),
            "{retry_after:?} gave {:?}",
            fixture.session.quota_wait()
        );
    }
}

#[tokio::test]
async fn several_reports_give_one_event_and_the_latest_time() {
    let mut fixture = Fixture::new(vec![]);
    let (first, second) = (fixture.download("a.iso"), fixture.download("b.iso"));

    fixture.report_limit(&first, Some(10 * MINUTE));
    fixture.report_limit(&second, Some(30 * MINUTE));
    fixture.report_limit(&first, Some(5 * MINUTE));
    fixture.report_limit(&first, None);

    assert!(fixture.wait_ends_between(29 * MINUTE, 30 * MINUTE));
    assert_eq!(fixture.session.quota_wait().unwrap().1, 2);
}

#[tokio::test]
async fn a_second_limit_after_resuming_starts_a_new_wait() {
    let mut fixture = Fixture::new(vec![
        DriverAction::OutOfBandwidth(Some(10 * MINUTE)),
        DriverAction::OutOfBandwidth(Some(40 * MINUTE)),
    ]);
    let download = fixture.download("disc.iso");
    fixture.session.add_downloads([download]).expect("queue");

    fixture.run_until_limited().await;
    let later = SystemTime::now() + 11 * MINUTE;
    assert!(fixture.session.resume_after_quota(later));
    fixture.run_until_limited().await;

    assert!(fixture.wait_ends_between(39 * MINUTE, 40 * MINUTE));
    fixture.session.abort_background();
}

#[tokio::test]
async fn resuming_by_hand_includes_queued_downloads() {
    let mut fixture = Fixture::new(vec![DriverAction::OutOfBandwidth(None)]);
    let downloads = ["a.iso", "b.iso", "c.iso"].map(|name| fixture.download(name));
    fixture.session.add_downloads(downloads).expect("queue");
    fixture.run_until_limited().await;

    fixture.session.end_quota_wait();

    fixture
        .run_until(|event| matches!(event, SessionEvent::Drained))
        .await;
    fixture.session.finish().await;
}

#[tokio::test]
async fn downloads_added_during_the_wait_join_it() {
    let mut fixture = Fixture::new(vec![DriverAction::OutOfBandwidth(Some(HOUR))]);
    let first = fixture.download("first.iso");
    fixture.session.add_downloads([first]).expect("queue");
    fixture.run_until_limited().await;

    let added = fixture.download("added.iso");
    let restored = fixture.download("restored.iso");
    restored.pause();
    fixture
        .session
        .add_downloads([added.clone(), restored.clone()])
        .expect("queue during wait");
    assert!(added.is_paused());

    let later = SystemTime::now() + 2 * HOUR;
    assert!(fixture.session.resume_after_quota(later));
    assert!(!added.is_paused());
    assert!(restored.is_paused(), "restored downloads wait for the user");
    fixture.session.abort_background();
}

#[tokio::test]
async fn cancelling_the_last_waiting_download_ends_the_wait() {
    let mut fixture = Fixture::new(vec![DriverAction::OutOfBandwidth(None)]);
    let download = fixture.download("disc.iso");
    let downloads = [download.clone()];
    fixture.session.add_downloads(downloads).expect("queue");
    fixture.run_until_limited().await;

    download.cancel();
    fixture
        .run_until(|event| matches!(event, SessionEvent::Drained))
        .await;

    assert!(fixture.session.quota_wait().is_none());
    fixture.session.finish().await;
}
