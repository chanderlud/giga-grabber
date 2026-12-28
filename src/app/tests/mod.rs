use crate::RunnerMessage;
use crate::app::{App, Host, Message};
use crate::config::Config;
use futures::StreamExt;
use iced::Task;
use iced_runtime::{Action, task::into_stream, window};
use std::path::Path;
use std::time::Duration;
use tokio::sync::mpsc::{Receiver, channel};
use tokio::time::timeout;

mod bandwidth_limit;
mod host;
mod saved_sessions;
mod settings;
mod stopped_downloads;

/// An app that keeps its files in `data_dir`.
fn test_app(config: Config, data_dir: &Path) -> (App, Receiver<RunnerMessage>) {
    let (sender, receiver) = channel(64);
    let mut app = App::from_config(Host::default(), config, data_dir, None);
    app.runner_sender = Some(sender);
    (app, receiver)
}

/// Runs a task and everything that follows from it, as iced would with one
/// window open. Returns whether the app closed that window.
async fn run_task(app: &mut App, task: Task<Message>) -> bool {
    let open_window = iced::window::Id::unique();
    let mut closes_window = false;
    let mut tasks = vec![task];
    while let Some(task) = tasks.pop() {
        let Some(mut actions) = into_stream(task) else {
            continue;
        };
        while let Some(action) = actions.next().await {
            match action {
                Action::Output(message) => tasks.push(app.update(message)),
                Action::Window(window::Action::GetLatest(answer)) => {
                    answer.send(Some(open_window)).expect("the app waits");
                }
                Action::Window(window::Action::Close(id)) => closes_window = id == open_window,
                _ => (),
            }
        }
    }
    closes_window
}

/// Sends a message to the app and runs what follows from it.
async fn send(app: &mut App, message: Message) -> bool {
    let task = app.update(message);
    run_task(app, task).await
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
