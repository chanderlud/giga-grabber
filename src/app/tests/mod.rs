use crate::RunnerMessage;
use crate::app::screens::home::Home;
use crate::app::{App, Import, Message, Route, Settings, mega_builder};
use crate::config::Config;
use crate::session_persistence::SESSION_PATH;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc::{Receiver, channel};
use tokio::time::timeout;

mod bandwidth_limit;
mod saved_sessions;
mod settings;
mod stopped_downloads;

fn test_app(config: Config) -> (App, Receiver<RunnerMessage>) {
    let (sender, receiver) = channel(64);
    let app = App {
        mega: mega_builder(&config).expect("build client"),
        settings: Settings::new(config),
        import: Import::new(),
        choose_files: None,
        home: Home::new(),
        session: None,
        runner_sender: Some(sender),
        file_handles: HashSet::new(),
        download_records: HashMap::new(),
        persist_download_sessions: false,
        session_file: PathBuf::from(SESSION_PATH),
        restore_started: false,
        restore_pending: false,
        close_pending: false,
        route: Route::Home,
        error_modal: None,
        update_release: None,
    };
    (app, receiver)
}

/// Feeds worker messages to the app until its session drains.
async fn run_until_drained(app: &mut App, receiver: &mut Receiver<RunnerMessage>) {
    timeout(Duration::from_secs(20), async {
        while app.session.is_some() {
            let message = receiver.recv().await.expect("workers are running");
            let _ = app.update(Message::RunnerBatch(vec![message]));
        }
    })
    .await
    .expect("session did not drain");
}

fn immediate_failure() -> Config {
    Config {
        max_retries: 1,
        min_retry_delay: Duration::ZERO,
        max_retry_delay: Duration::ZERO,
        ..Config::default()
    }
}
