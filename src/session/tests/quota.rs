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

    /// Acts like a worker that MEGA refused, which pauses its download first.
    fn refuse(&mut self, download: &Download, retry_after: Option<Duration>) {
        download.pause();
        self.session
            .add_downloads([download.clone()])
            .expect("track download");
        self.report_limit(download, retry_after);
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
        fixture.refuse(&download, retry_after);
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

    fixture.refuse(&first, Some(10 * MINUTE));
    fixture.refuse(&second, Some(30 * MINUTE));
    fixture.refuse(&first, Some(5 * MINUTE));
    fixture.refuse(&first, None);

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

#[cfg(feature = "gui")]
#[tokio::test]
async fn a_download_the_user_paused_never_resumes_by_itself() {
    let later = SystemTime::now() + 48 * HOUR;
    for paused_before_first_report in [true, false] {
        let mut fixture = Fixture::new(vec![]);
        let (kept, other) = (fixture.download("kept.iso"), fixture.download("other.iso"));
        kept.pause();
        other.pause();
        fixture
            .session
            .add_downloads([kept.clone(), other.clone()])
            .expect("track downloads");

        if paused_before_first_report {
            fixture.session.note_user_pause(&kept.node.handle);
            fixture.report_limit(&other, Some(HOUR));
        } else {
            fixture.report_limit(&other, Some(HOUR));
            fixture.session.note_user_pause(&kept.node.handle);
        }
        // The worker of the kept download was refused before the user paused it.
        fixture.report_limit(&kept, Some(HOUR));

        assert_eq!(fixture.session.quota_wait().unwrap().1, 1);
        assert!(fixture.session.resume_after_quota(later));
        assert!(kept.is_paused() && !other.is_paused());
        fixture.session.abort_background();
    }
}

#[cfg(feature = "gui")]
#[tokio::test]
async fn a_download_the_user_resumed_only_waits_after_its_own_refusal() {
    let mut fixture = Fixture::new(vec![DriverAction::Hang]);
    let (resumed, other) = (fixture.download("a.iso"), fixture.download("b.iso"));
    fixture.refuse(&resumed, Some(HOUR));
    fixture.refuse(&other, Some(HOUR));

    fixture.session.note_user_resume(&resumed.node.handle);
    resumed.resume();
    fixture.report_limit(&resumed, Some(HOUR));
    fixture.report_limit(&other, Some(HOUR));
    assert!(
        !resumed.is_paused(),
        "both reports are older than the click"
    );
    assert_eq!(fixture.session.quota_wait().unwrap().1, 1);

    fixture.refuse(&resumed, Some(HOUR));
    assert_eq!(fixture.session.quota_wait().unwrap().1, 2);
    fixture.session.abort_background();
}
