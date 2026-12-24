use crate::RunnerMessage;
use crate::app::{App, Message};
use crate::config::Config;
use std::path::Path;
use std::time::Duration;
use tokio::sync::mpsc::{Receiver, channel};
use tokio::time::timeout;

mod bandwidth_limit;
mod saved_sessions;
mod settings;
mod stopped_downloads;

fn test_app(config: Config) -> (App, Receiver<RunnerMessage>) {
    let (sender, receiver) = channel(64);
    let mut app = App::from_config(config, Path::new(""), None);
    app.runner_sender = Some(sender);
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
