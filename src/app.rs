use crate::app::components::{modal, nav_sidebar};
use crate::app::helpers::*;
use crate::app::screens::choose_files::QueuedDownload;
use crate::app::screens::import::ImportedFiles;
use crate::app::screens::*;
use crate::config::Config;
use crate::mega_client::MegaClient;
use crate::session_persistence::{self, DownloadSessionRecord};
use crate::update_check::{self, ReleaseInfo, UpdateCheckError, UpdateStatus};
use crate::worker::mega_client::mega_builder;
use crate::{
    Download, MegaFile, NodeKind, RunnerMessage, SessionEvent, TransferOutcome, TransferSession,
};
use iced::font::{Family, Weight};
use iced::time::every;
use iced::widget::{Row, container, text};
use iced::{Element, Font, Length, Subscription, Task, Theme, window};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use tokio::sync::mpsc::Sender as TokioSender;

mod components;
mod helpers;
mod metrics;
mod screens;
mod styles;

pub(crate) const MONOSPACE: Font = Font {
    family: Family::Name("Inconsolata"),
    weight: Weight::Medium,
    ..Font::DEFAULT
};

pub(crate) struct App {
    settings: Settings,
    import: Import,
    choose_files: Option<ChooseFiles>,
    home: Home,
    mega: MegaClient,
    session: Option<TransferSession<MegaClient>>,
    runner_sender: Option<TokioSender<RunnerMessage>>,
    file_handles: HashSet<String>,
    download_records: HashMap<String, DownloadSessionRecord>,
    persist_download_sessions: bool,
    restore_started: bool,
    close_pending: bool,
    route: Route,
    error_modal: Option<String>,
    update_release: Option<ReleaseInfo>,
}

#[derive(Debug, Clone)]
pub(crate) struct RestoredDownloads {
    downloads: Vec<QueuedDownload>,
    retained_records: Vec<DownloadSessionRecord>,
    errors: Vec<String>,
}

impl App {
    fn new() -> (Self, Task<Message>) {
        // load config from disk, falling back to a default config if needed
        let (mut config, mut error_modal) = Config::new();
        let persist_download_sessions = config.persist_download_sessions;
        if !config.persist_download_sessions
            && let Err(error) = session_persistence::remove()
        {
            error_modal.get_or_insert_with(|| {
                format!("Failed to remove disabled download session: {error}")
            });
        }
        // build the mega client, falling back to default config if needed
        let mega = loop {
            if let Ok(client) = mega_builder(&config) {
                break client;
            } else {
                error_modal =
                    Some("Invalid config loaded from disk, applying default options".to_string());
                config = Config::default();
            }
        };

        let check_for_updates = config.check_for_updates;
        let app = Self {
            settings: Settings::new(config),
            import: Import::new(),
            choose_files: None,
            home: Home::new(),
            mega,
            session: None,
            runner_sender: None,
            file_handles: HashSet::new(),
            download_records: HashMap::new(),
            persist_download_sessions,
            restore_started: false,
            close_pending: false,
            route: Route::Home,
            error_modal,
            update_release: None,
        };

        let task = if check_for_updates {
            Self::check_for_updates(false)
        } else {
            Task::none()
        };

        (app, task)
    }

    fn title(&self) -> String {
        let mut title = String::from("Giga Grabber");

        // runner is None when not in use
        if self
            .session
            .as_ref()
            .is_some_and(TransferSession::is_running)
        {
            title.push_str(" - downloads active");
        }

        if !self.home.has_active_downloads() {
        } else {
            title.push_str(&format!(
                " - {} running",
                self.home.active_downloads().len()
            ));
        }

        let queued = self
            .session
            .as_ref()
            .map_or(0, TransferSession::pending_count);
        if queued > 0 {
            title.push_str(&format!(" - {} queued", queued));
        }

        title
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Refresh => {
                if self.home.has_active_downloads() {
                    self.home.sample_metrics(std::time::Instant::now());
                }
                Task::none()
            }
            Message::Home(msg) => match self.home.update(msg) {
                HomeAction::None => Task::none(),
                HomeAction::StopWorkers => {
                    self.remove_persisted_session();
                    self.download_records.clear();
                    if let Some(session) = &mut self.session {
                        session.abort_background();
                    }
                    self.session = None;
                    Task::none()
                }
                HomeAction::Retry(queued) => {
                    let retry = QueuedDownload {
                        download: queued.download.retry(),
                        source_url: queued.source_url,
                    };
                    if let Err(error) = self.queue_downloads(vec![retry]) {
                        self.error_modal = Some(error);
                    }
                    Task::none()
                }
            },
            Message::Import(msg) => match self.import.update(msg, &self.mega) {
                ImportAction::None => Task::none(),
                ImportAction::Run(task) => task.map(Message::Import),
                ImportAction::FilesLoaded(files) => {
                    let mut tracked_handles = self.file_handles.clone();
                    tracked_handles.extend(
                        self.session
                            .as_ref()
                            .map_or_else(HashSet::new, TransferSession::handles),
                    );
                    let mut accepted: Vec<MegaFile> = Vec::new();
                    for file in files.files {
                        let Some(file) = file.without_handles(&tracked_handles) else {
                            continue;
                        };

                        for handle in file.iter().map(|entry| entry.node.handle.clone()) {
                            tracked_handles.insert(handle.clone());
                            self.file_handles.insert(handle);
                        }

                        accepted.push(file);
                    }

                    if !accepted.is_empty() {
                        let accepted = ImportedFiles {
                            files: accepted,
                            source_url: files.source_url,
                        };
                        if let Some(choose_files) = &mut self.choose_files {
                            choose_files.add_files(vec![accepted]);
                        } else {
                            self.choose_files = Some(ChooseFiles::new(vec![accepted]));
                        }
                    }
                    Task::none()
                }
                ImportAction::ShowError(error) => {
                    self.error_modal = Some(error);
                    Task::none()
                }
            },
            Message::ChooseFiles(msg) => {
                if let Some(choose_files) = &mut self.choose_files {
                    let session_handles = self
                        .session
                        .as_ref()
                        .map_or_else(HashSet::new, TransferSession::handles);
                    match choose_files.update(msg, &session_handles) {
                        ChooseFilesAction::None => Task::none(),
                        ChooseFilesAction::QueueDownloads(downloads) => {
                            if !downloads.is_empty()
                                && let Err(error) = self.queue_downloads(downloads)
                            {
                                self.error_modal = Some(error);
                                return Task::none();
                            }

                            // Navigate to home
                            self.route = Route::Home;
                            // Clear the screen
                            self.choose_files = None;
                            Task::perform(async {}, |_| Message::ClearFiles)
                        }
                        ChooseFilesAction::ClearFiles => {
                            self.choose_files = None;
                            Task::perform(async {}, |_| Message::ClearFiles)
                        }
                    }
                } else {
                    Task::none()
                }
            }
            Message::RunnerReady(sender) => {
                if let Some(session) = &mut self.session {
                    session.set_runner_sender(sender.clone());
                }
                self.runner_sender = Some(sender);
                if self.persist_download_sessions && !self.restore_started {
                    self.restore_started = true;
                    let mega = self.mega.clone();
                    Task::perform(restore_downloads(mega), Message::RestoreFinished)
                } else {
                    Task::none()
                }
            }
            Message::RestoreFinished(result) => match result {
                Ok(restored) if restored.downloads.is_empty() => {
                    self.retain_download_records(restored.retained_records);
                    if restored.errors.is_empty() {
                        self.remove_persisted_session();
                    } else {
                        self.home.add_error(restored.errors.join("\n"));
                    }
                    Task::none()
                }
                Ok(restored) => {
                    self.retain_download_records(restored.retained_records);
                    match self.queue_downloads(restored.downloads) {
                        Ok(accepted) => {
                            for download in accepted {
                                self.home.add_active_download(download);
                            }
                            if !restored.errors.is_empty() {
                                self.home.add_error(restored.errors.join("\n"));
                            }
                        }
                        Err(error) => {
                            self.error_modal =
                                Some(format!("Failed to restore downloads: {error}"));
                        }
                    }
                    Task::none()
                }
                Err(error) => {
                    self.error_modal = Some(format!("Failed to restore downloads: {error}"));
                    Task::none()
                }
            },
            Message::CloseRequested => {
                if self.close_pending {
                    return Task::none();
                }
                self.close_pending = true;
                if !self.persist_download_sessions {
                    return self.close_window();
                }

                let records = match snapshot_records(
                    Path::new("download-session.json"),
                    &self.download_records,
                ) {
                    Ok(records) => records,
                    Err(error) => {
                        self.close_pending = false;
                        self.error_modal =
                            Some(format!("Failed to load download session: {error}"));
                        return Task::none();
                    }
                };
                Task::perform(
                    async move {
                        if records.is_empty() {
                            session_persistence::remove()
                        } else {
                            session_persistence::save(&records)
                        }
                        .map_err(|error| error.to_string())
                    },
                    Message::CloseSnapshotFinished,
                )
            }
            Message::CloseSnapshotFinished(result) => match result {
                Ok(()) => self.close_window(),
                Err(error) => {
                    self.close_pending = false;
                    self.error_modal = Some(format!("Failed to save download session: {error}"));
                    Task::none()
                }
            },
            Message::RunnerBatch(messages) => {
                for message in messages {
                    self.handle_runner_message(message);
                }
                Task::none()
            }
            Message::Navigate(route) => {
                match route {
                    Route::Home | Route::Import | Route::Settings => self.route = route,
                    // only navigate to ChooseFiles if files are loaded
                    Route::ChooseFiles => {
                        if self.choose_files.is_none() {
                            self.error_modal = Some("No files imported".to_string())
                        } else {
                            self.route = route
                        }
                    }
                }

                Task::none()
            }
            Message::CloseModal => {
                self.error_modal = None;
                self.update_release = None;
                Task::none()
            }
            Message::OpenUrl(url) => {
                self.update_release = None;
                if let Err(error) = open_url_in_browser(&url) {
                    self.error_modal = Some(error);
                }
                Task::none()
            }
            Message::Settings(msg) => match self.settings.update(msg) {
                SettingsAction::None => Task::none(),
                SettingsAction::ConfigSaved => {
                    self.persist_download_sessions = self.settings.config.persist_download_sessions;
                    if !self.persist_download_sessions {
                        self.remove_persisted_session();
                    }
                    Task::none()
                }
                SettingsAction::CheckForUpdates => Self::check_for_updates(true),
                SettingsAction::RebuildRequired(config) => match mega_builder(&config) {
                    Ok(mega) => {
                        if let Some(session) = &mut self.session
                            && let Err(error) = session.update_config(mega.clone(), config.clone())
                        {
                            self.error_modal = Some(format!(
                                "Failed to apply active download configuration: {error}"
                            ));
                            return Task::none();
                        }

                        self.mega = mega;
                        // Keep the user on the tab they applied from.
                        let section = self.settings.section();
                        self.settings = Settings::new(config.clone());
                        self.settings.select_section(section);
                        self.settings.set_rebuild_available(false);
                        Task::none()
                    }
                    Err(error) => {
                        self.error_modal = Some(format!("Failed to build mega client: {}", error));
                        Task::none()
                    }
                },
                SettingsAction::ShowError(error) => {
                    self.error_modal = Some(error);
                    Task::none()
                }
            },
            Message::ClearFiles => {
                self.file_handles.clear(); // clear file handles tracking
                self.choose_files = None;

                // clear loaded URL inputs
                self.import.clear_loaded_inputs();

                // navigate to import if still on choose files
                if self.route == Route::ChooseFiles {
                    self.route = Route::Import;
                }

                Task::none()
            }
            Message::UpdateCheckFinished { manual, result } => {
                match result {
                    Ok(UpdateStatus::Available(release)) => {
                        self.update_release = Some(release);
                    }
                    Ok(UpdateStatus::Current) if manual => {
                        self.error_modal = Some("Giga Grabber is up to date".to_string());
                    }
                    Err(error) if manual => {
                        self.error_modal = Some(format!("Failed to check for updates: {error}"));
                    }
                    Ok(UpdateStatus::Current) | Err(_) => {}
                }

                Task::none()
            }
        }
    }

    fn check_for_updates(manual: bool) -> Task<Message> {
        Task::perform(
            async {
                update_check::check_latest_release()
                    .await
                    .map_err(UpdateCheckError::new)
            },
            move |result| Message::UpdateCheckFinished { manual, result },
        )
    }

    fn view(&self) -> Element<'_, Message> {
        // build content
        let content = match self.route {
            Route::Home => container(
                self.home
                    .view(self.settings.config.layout)
                    .map(Message::Home),
            ),
            Route::Import => container(self.import.view().map(Message::Import)),
            Route::ChooseFiles => {
                if let Some(choose_files) = &self.choose_files {
                    container(choose_files.view().map(Message::ChooseFiles))
                } else {
                    container(text("No files loaded"))
                }
            }
            Route::Settings => container(self.settings.view().map(Message::Settings)),
        };

        // nav + content = body
        let body = container(
            Row::new()
                .push(
                    nav_sidebar::nav_sidebar(&self.route, self.choose_files.is_none())
                        .map(Message::Navigate),
                )
                .push(content.padding(10).width(Length::Fill)),
        )
        .width(Length::Fill)
        .height(Length::Fill);

        if let Some(release) = &self.update_release {
            modal::update_modal(
                &release.version,
                body.into(),
                Message::OpenUrl(release.url.clone()),
                Message::CloseModal,
            )
        } else if let Some(error_message) = &self.error_modal {
            modal::error_modal(error_message, body.into()).map(|_| Message::CloseModal)
        } else {
            body.into()
        }
    }

    fn theme(&self) -> Option<Theme> {
        // Return None for system theme
        self.settings.config.get_theme()
    }

    fn subscription(&self) -> Subscription<Message> {
        // reads runner messages from channel and sends them to the UI
        let runner_subscription = Subscription::run(runner_worker);

        // forces the UI to refresh every second
        // this is needed because changes to the active downloads don't trigger a refresh
        let refresh = every(Duration::from_secs(1)).map(|_| Message::Refresh);
        let close_requests = window::close_requests().map(|_| Message::CloseRequested);

        // run all subscriptions in parallel
        Subscription::batch(vec![runner_subscription, refresh, close_requests])
    }

    fn handle_runner_message(&mut self, message: RunnerMessage) {
        let mut drained = false;

        if let Some(session) = &mut self.session {
            for event in session.handle_runner_message(message) {
                match event {
                    SessionEvent::TransferActive(download) => {
                        self.home.add_active_download(*download);
                    }
                    SessionEvent::TransferTerminal(download, outcome) => {
                        let handle = &download.node.handle;
                        self.home.remove_active_download(handle);
                        let record = self.download_records.remove(handle);
                        if let (Some(record), Some(status)) = (record, stopped_status(outcome)) {
                            let queued = QueuedDownload {
                                download: *download,
                                source_url: record.source_url,
                            };
                            self.home.add_stopped_download(queued, status);
                        }
                    }
                    SessionEvent::Error(error) => {
                        self.home.add_error(error);
                    }
                    SessionEvent::OutOfBandwidth(error) => {
                        self.home.add_error(error.clone());
                        self.home.update(HomeMessage::PauseDownloads);
                        self.error_modal = Some(error);
                    }
                    SessionEvent::Drained => {
                        drained = true;
                    }
                }
            }
        }

        if drained {
            self.download_records.clear();
            // Without saved sessions the file was already removed at startup or on save.
            if self.persist_download_sessions {
                self.remove_persisted_session();
            }
            self.home.reset_metrics();
            if let Some(session) = &mut self.session {
                session.finish_background();
            }
            self.session = None;
        }
    }

    /// Adds downloads to the active session, starting one when needed, and
    /// returns the ones that were not already part of it.
    fn queue_downloads(&mut self, downloads: Vec<QueuedDownload>) -> Result<Vec<Download>, String> {
        let runner_sender = self
            .runner_sender
            .clone()
            .ok_or("Download runner is not ready yet")?;
        let session = self.session.get_or_insert_with(|| {
            TransferSession::new(self.mega.clone(), self.settings.config.clone())
        });
        session.set_runner_sender(runner_sender);

        let existing_handles = session.handles();
        session
            .add_downloads(downloads.iter().map(|queued| queued.download.clone()))
            .map_err(|error| format!("Failed to queue downloads: {error}"))?;

        let mut accepted = Vec::new();
        for queued in downloads {
            let handle = &queued.download.node.handle;
            if existing_handles.contains(handle) {
                continue;
            }
            // The session may have numbered the file name, so use its copy.
            let Some(download) = session.transfer(handle) else {
                continue;
            };
            self.home.remove_stopped_download(handle);
            self.download_records.insert(
                handle.clone(),
                session_record(download, queued.source_url.clone()),
            );
            accepted.push(download.clone());
        }
        Ok(accepted)
    }

    fn retain_download_records(&mut self, records: Vec<DownloadSessionRecord>) {
        retain_download_records(&mut self.download_records, records);
    }

    fn remove_persisted_session(&mut self) {
        if let Err(error) = session_persistence::remove() {
            self.error_modal = Some(format!("Failed to remove download session: {error}"));
        }
    }

    fn close_window(&mut self) -> Task<Message> {
        if let Some(session) = &mut self.session {
            session.abort_background();
        }
        self.session = None;
        window::latest().and_then(window::close)
    }
}

/// Describes a download that needs the user's attention. Returns None when
/// there is nothing left to do.
fn stopped_status(outcome: TransferOutcome) -> Option<String> {
    match outcome {
        TransferOutcome::Completed | TransferOutcome::Cancelled => None,
        TransferOutcome::Failed(reason) => Some(format!("Failed: {reason}")),
        // The name comes first because a long status is cut off at the end.
        TransferOutcome::Unverified(path) => Some(format!(
            "Checksum mismatch. Saved as {} in {}",
            path.file_name().unwrap_or_default().display(),
            path.parent().unwrap_or(Path::new("")).display()
        )),
    }
}

fn session_record(download: &Download, source_url: String) -> DownloadSessionRecord {
    DownloadSessionRecord {
        source_url,
        node_handle: download.node.handle.clone(),
        destination_dir: download.file_path.clone(),
        file_name: Some(download.file_name.clone()),
        expected_size: download.node.size,
    }
}

fn retain_download_records(
    download_records: &mut HashMap<String, DownloadSessionRecord>,
    records: Vec<DownloadSessionRecord>,
) {
    for record in records {
        download_records
            .entry(record.node_handle.clone())
            .or_insert(record);
    }
}

fn merge_download_records(
    records: &mut HashMap<String, DownloadSessionRecord>,
    additional: impl IntoIterator<Item = DownloadSessionRecord>,
) {
    for record in additional {
        records.entry(record.node_handle.clone()).or_insert(record);
    }
}

fn snapshot_records(
    path: &Path,
    download_records: &HashMap<String, DownloadSessionRecord>,
) -> Result<Vec<DownloadSessionRecord>, session_persistence::Error> {
    let mut records = session_persistence::load_from(path)?
        .into_iter()
        .map(|record| (record.node_handle.clone(), record))
        .collect();
    merge_download_records(&mut records, download_records.values().cloned());
    Ok(records.into_values().collect())
}

async fn restore_downloads(mega: MegaClient) -> Result<RestoredDownloads, String> {
    let records = session_persistence::load().map_err(|error| error.to_string())?;
    let mut records_by_url: HashMap<String, Vec<DownloadSessionRecord>> = HashMap::new();
    for record in records {
        records_by_url
            .entry(record.source_url.clone())
            .or_default()
            .push(record);
    }

    let mut downloads = Vec::new();
    let mut retained_records = Vec::new();
    let mut errors = Vec::new();
    for (source_url, records) in records_by_url {
        let nodes = match mega.fetch_public_nodes(&source_url).await {
            Ok(nodes) => nodes,
            Err(error) => {
                errors.push(format!("Failed to restore {source_url}: {error}"));
                retained_records.extend(records);
                continue;
            }
        };
        for record in records {
            let Some(node) = nodes.get(&record.node_handle) else {
                continue;
            };
            if node.kind != NodeKind::File || node.size != record.expected_size {
                continue;
            }
            // Versions before 1.4.4 saved folder names exactly as they were shared.
            if !record.is_contained() {
                errors.push(format!(
                    "Skipped {} because its saved folder is outside the download folder. Import its link again to download it.",
                    node.name
                ));
                continue;
            }
            let mut file = MegaFile::new(node.clone(), record.destination_dir);
            if let Some(file_name) = record.file_name {
                file = file.with_file_name(file_name);
            }
            let download = Download::restore(&file)
                .await
                .map_err(|error| format!("Failed to inspect {}: {error}", node.name))?;
            if let Some(download) = download {
                downloads.push(QueuedDownload {
                    download,
                    source_url: record.source_url,
                });
            }
        }
    }
    Ok(RestoredDownloads {
        downloads,
        retained_records,
        errors,
    })
}

fn open_url_in_browser(url: &str) -> Result<(), String> {
    let mut command = browser_command(url);
    match command.status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!(
            "Failed to open release page: browser exited with {status}"
        )),
        Err(error) => Err(format!("Failed to open release page: {error}")),
    }
}

#[cfg(target_os = "macos")]
fn browser_command(url: &str) -> Command {
    let mut command = Command::new("open");
    command.arg(url);
    command
}

#[cfg(target_os = "windows")]
fn browser_command(url: &str) -> Command {
    let mut command = Command::new("cmd");
    command.args(["/C", "start", "", url]);
    command
}

#[cfg(all(unix, not(target_os = "macos")))]
fn browser_command(url: &str) -> Command {
    let mut command = Command::new("xdg-open");
    command.arg(url);
    command
}

/// builds the iced app
pub(crate) fn build_app() -> iced::Application<impl iced::Program<Message = Message, Theme = Theme>>
{
    iced::application(App::new, App::update, App::view)
        .title(App::title)
        .subscription(App::subscription)
        .theme(App::theme)
        .exit_on_close_request(false)
        .window_size((700.0, 550.0))
        .font(CABIN_REGULAR)
        .font(INCONSOLATA_MEDIUM)
        .default_font(Font::with_name("Cabin"))
}

#[cfg(test)]
mod tests {
    use super::{App, Import, Message, Route, Settings, mega_builder, retain_download_records};
    use crate::app::screens::HomeMessage;
    use crate::app::screens::choose_files::QueuedDownload;
    use crate::app::screens::home::Home;
    use crate::config::Config;
    use crate::mega_client::Node;
    use crate::session_persistence::{self, DownloadSessionRecord};
    use crate::worker::checksum_tests::{MegaServer, damaged, recording, recording_download};
    use crate::{Download, MegaFile, RunnerMessage};
    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    use tokio::sync::mpsc::{Receiver, channel};
    use tokio::time::timeout;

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
            restore_started: false,
            close_pending: false,
            route: Route::Home,
            error_modal: None,
            update_release: None,
        };
        (app, receiver)
    }

    #[tokio::test]
    async fn settings_apply_routes_an_active_download_retry_through_the_new_proxy()
    -> anyhow::Result<()> {
        use super::SettingsMessage;
        use crate::ProxyMode;
        use crate::app::screens::settings::Section as SettingsSection;
        use anyhow::{Context, ensure};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::{TcpListener, TcpStream};

        async fn accept_connect(listener: &TcpListener) -> anyhow::Result<TcpStream> {
            let (mut stream, _) = listener.accept().await?;
            let mut request_line = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut request_line)
                .await?;
            ensure!(
                request_line.starts_with("CONNECT "),
                "received {request_line:?}"
            );
            Ok(stream)
        }

        let original = TcpListener::bind("127.0.0.1:0").await?;
        let applied = TcpListener::bind("127.0.0.1:0").await?;
        let config = Config {
            proxy_mode: ProxyMode::Single,
            proxies: vec![format!("http://{}", original.local_addr()?).parse()?],
            max_workers: 1,
            max_retries: 2,
            min_retry_delay: Duration::ZERO,
            max_retry_delay: Duration::ZERO,
            check_for_updates: false,
            ..Config::default()
        };
        let (mut app, _receiver) = test_app(config);
        app.route = Route::Settings;
        let temp = tempfile::tempdir()?;
        let download = Download::new(&MegaFile::new(
            Node::test_file("A1b2C3", "concert.flac", 2_097_152),
            temp.path().to_path_buf(),
        ));
        app.queue_downloads(vec![QueuedDownload {
            download,
            source_url: "https://mega.nz/file/A1b2C3#key".to_string(),
        }])
        .map_err(anyhow::Error::msg)?;

        let deadline = Duration::from_secs(5);
        let observation = timeout(deadline, async {
            let mut first = accept_connect(&original).await?;
            let proxy_url = format!("http://{}", applied.local_addr()?);
            let _ = app.update(Message::Settings(SettingsMessage::ProxyUrlChanged(proxy_url)));
            let _ = app.update(Message::Settings(SettingsMessage::SectionSelected(
                SettingsSection::General,
            )));
            let _ = app.update(Message::Settings(SettingsMessage::RebuildMega));
            ensure!(app.error_modal.is_none(), "Apply failed: {:?}", app.error_modal);
            ensure!(
                app.settings.section() == SettingsSection::General,
                "Apply moved settings to {:?}",
                app.settings.section()
            );

            // Refuse the tunnel only after Apply, so the existing worker retries the same file.
            first.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n").await?;
            tokio::select! {
                result = accept_connect(&applied) => { result?; }
                _ = original.accept() => anyhow::bail!("the retry used the original proxy after Apply"),
            }
            Ok(())
        }).await;

        let session = app
            .session
            .as_mut()
            .context("Apply removed the active session")?;
        timeout(deadline, session.finish())
            .await
            .context("worker did not stop")?;
        observation.context("timed out waiting for the transfer's proxy CONNECT")?
    }

    #[tokio::test]
    async fn accepted_downloads_keep_the_details_needed_to_restore_them() {
        // A blocked parent folder keeps the workers from reaching MEGA.
        let temp = tempfile::TempDir::new().expect("temp dir");
        let blocker = temp.path().join("blocker");
        std::fs::write(&blocker, b"").expect("write blocker");
        let folder = blocker.join("courses/rust");
        let queued = |handle: &str, share: &str| QueuedDownload {
            download: Download::new(&MegaFile::new(
                Node::test_file(handle, "example-video.mkv", 2_097_152),
                folder.clone(),
            )),
            source_url: format!("https://mega.nz/folder/{share}#trusted-key"),
        };
        let (mut app, _receiver) = test_app(Config::default());

        let accepted = app
            .queue_downloads(vec![queued("A1b2C3", "AbCdEf"), queued("D4e5F6", "GhIjKl")])
            .expect("queue downloads");
        let repeated = app
            .queue_downloads(vec![queued("A1b2C3", "Another")])
            .expect("queue the same file again");
        app.session.take().unwrap().abort_background();

        assert_eq!(accepted.len(), 2);
        assert!(repeated.is_empty());
        let record = &app.download_records["A1b2C3"];
        assert_eq!(
            record.source_url,
            "https://mega.nz/folder/AbCdEf#trusted-key"
        );
        assert_eq!(record.node_handle, "A1b2C3");
        assert_eq!(record.destination_dir, folder);
        assert_eq!(record.file_name.as_deref(), Some("example-video.mkv"));
        assert_eq!(record.expected_size, 2_097_152);
        assert_eq!(
            app.download_records["D4e5F6"].file_name.as_deref(),
            Some("example-video (1).mkv"),
            "the record must hold the name chosen by the session"
        );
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

    #[tokio::test]
    async fn an_unverified_download_can_be_retried_until_it_matches() {
        let temp = tempfile::TempDir::new().expect("temp dir");
        let contents = recording();
        let bad = damaged(&contents);
        let server = MegaServer::start(vec![bad.clone(), bad, contents.clone()], true).await;
        let (mut app, mut receiver) = test_app(immediate_failure());
        app.mega = server.client();
        let unverified = temp.path().join("concert.wav.unverified");
        let status = format!(
            "Checksum mismatch. Saved as concert.wav.unverified in {}",
            temp.path().display()
        );
        let retry = || Message::Home(HomeMessage::RetryDownload("Rb3kQ1xT".to_string()));

        app.queue_downloads(vec![QueuedDownload {
            download: recording_download(temp.path(), &contents),
            source_url: "https://mega.nz/file/Rb3kQ1xT#key".to_string(),
        }])
        .expect("queue download");
        run_until_drained(&mut app, &mut receiver).await;
        assert_eq!(app.home.stopped_statuses(), [("concert.wav", &*status)]);
        assert!(!app.home.has_active_downloads());
        assert!(unverified.exists());

        // The first retry gets the same bad data and the second one matches.
        let _ = app.update(retry());
        assert!(app.home.stopped_statuses().is_empty());
        assert_eq!(
            app.download_records["Rb3kQ1xT"].source_url,
            "https://mega.nz/file/Rb3kQ1xT#key"
        );
        run_until_drained(&mut app, &mut receiver).await;
        assert_eq!(app.home.stopped_statuses(), [("concert.wav", &*status)]);

        let _ = app.update(retry());
        run_until_drained(&mut app, &mut receiver).await;
        assert!(app.home.stopped_statuses().is_empty());
        assert!(!unverified.exists());
        assert_eq!(
            std::fs::read(temp.path().join("concert.wav")).unwrap(),
            contents
        );
        assert_eq!(server.file_requests(), 3);
    }

    #[tokio::test]
    async fn a_failed_download_can_be_retried_or_dismissed() {
        let temp = tempfile::TempDir::new().expect("temp dir");
        let folder = temp.path().join("Live");
        std::fs::write(&folder, b"a file where the folder should go").expect("write blocker");
        let contents = recording();
        let server = MegaServer::start(vec![contents.clone()], true).await;
        let (mut app, mut receiver) = test_app(immediate_failure());
        app.mega = server.client();
        let queued = QueuedDownload {
            download: recording_download(&folder, &contents),
            source_url: "https://mega.nz/file/Rb3kQ1xT#key".to_string(),
        };

        app.queue_downloads(vec![queued.clone()]).expect("queue");
        run_until_drained(&mut app, &mut receiver).await;
        let [(name, status)] = app.home.stopped_statuses()[..] else {
            panic!("expected one row, got {:?}", app.home.stopped_statuses());
        };
        assert_eq!(name, "concert.wav");
        assert!(status.starts_with("Failed: Cannot save to "), "{status}");

        // A retry that cannot start keeps its row.
        let sender = app.runner_sender.take();
        let _ = app.update(Message::Home(HomeMessage::RetryDownload(
            "Rb3kQ1xT".to_string(),
        )));
        assert!(app.error_modal.take().is_some());
        assert_eq!(app.home.stopped_statuses().len(), 1);
        app.runner_sender = sender;

        // Importing the same file again replaces the row.
        app.queue_downloads(vec![QueuedDownload {
            download: queued.download.retry(),
            source_url: queued.source_url,
        }])
        .expect("queue again");
        assert!(app.home.stopped_statuses().is_empty());
        run_until_drained(&mut app, &mut receiver).await;

        let _ = app.update(Message::Home(HomeMessage::DismissDownload(
            "Rb3kQ1xT".to_string(),
        )));
        assert!(app.home.stopped_statuses().is_empty());

        std::fs::remove_file(&folder).expect("remove blocker");
        app.queue_downloads(vec![QueuedDownload {
            download: recording_download(&folder, &contents),
            source_url: "https://mega.nz/file/Rb3kQ1xT#key".to_string(),
        }])
        .expect("queue after dismissing");
        run_until_drained(&mut app, &mut receiver).await;
        assert!(app.home.stopped_statuses().is_empty());
        assert_eq!(std::fs::read(folder.join("concert.wav")).unwrap(), contents);
    }

    #[test]
    fn failed_restore_records_survive_without_replacing_queued_records() {
        let mut records = HashMap::from([(
            "active-handle".to_string(),
            DownloadSessionRecord {
                source_url: "https://mega.nz/file/active#key".to_string(),
                node_handle: "active-handle".to_string(),
                destination_dir: PathBuf::from("downloads/active"),
                file_name: None,
                expected_size: 4_096,
            },
        )]);

        retain_download_records(
            &mut records,
            vec![
                DownloadSessionRecord {
                    source_url: "https://mega.nz/file/stale#key".to_string(),
                    node_handle: "active-handle".to_string(),
                    destination_dir: PathBuf::from("downloads/stale"),
                    file_name: None,
                    expected_size: 4_096,
                },
                DownloadSessionRecord {
                    source_url: "https://mega.nz/folder/retry#key".to_string(),
                    node_handle: "retry-handle".to_string(),
                    destination_dir: PathBuf::from("downloads/retry"),
                    file_name: None,
                    expected_size: 8_192,
                },
            ],
        );

        assert_eq!(records.len(), 2);
        assert_eq!(
            records["active-handle"].source_url,
            "https://mega.nz/file/active#key"
        );
        assert_eq!(
            records["retry-handle"].source_url,
            "https://mega.nz/folder/retry#key"
        );
    }

    #[test]
    fn close_snapshot_selects_persisted_and_queued_records() {
        let temp = tempfile::TempDir::new().expect("temp dir");
        let path = temp.path().join("download-session.json");
        session_persistence::save_to(
            &path,
            &[DownloadSessionRecord {
                source_url: "https://mega.nz/file/restore#key".to_string(),
                node_handle: "restore-handle".to_string(),
                destination_dir: PathBuf::from("downloads/restore"),
                file_name: None,
                expected_size: 8_192,
            }],
        )
        .expect("save persisted restore record");
        let records = HashMap::from([(
            "queued-handle".to_string(),
            DownloadSessionRecord {
                source_url: "https://mega.nz/file/queued#key".to_string(),
                node_handle: "queued-handle".to_string(),
                destination_dir: PathBuf::from("downloads/queued"),
                file_name: None,
                expected_size: 4_096,
            },
        )]);

        let selected = super::snapshot_records(Path::new(&path), &records)
            .expect("select close snapshot records");
        let selected: HashMap<_, _> = selected
            .into_iter()
            .map(|record| (record.node_handle.clone(), record))
            .collect();

        assert_eq!(selected.len(), 2);
        assert_eq!(selected["restore-handle"].expected_size, 8_192);
        assert_eq!(
            selected["queued-handle"].source_url,
            "https://mega.nz/file/queued#key"
        );
    }

    #[tokio::test]
    async fn accepted_restored_download_is_visible_with_seeded_progress() {
        use super::RestoredDownloads;

        let file = MegaFile::new(
            Node::test_file("restored-handle", "restored.bin", 1_024),
            PathBuf::from("saved"),
        );
        let download = Download::new(&file);
        download.set_downloaded(256);
        download.pause();
        let (mut app, _receiver) = test_app(Config::default());

        let _ = app.update(Message::RestoreFinished(Ok(RestoredDownloads {
            downloads: vec![QueuedDownload {
                download,
                source_url: "https://mega.nz/file/restored#key".to_string(),
            }],
            retained_records: Vec::new(),
            errors: Vec::new(),
        })));
        app.session.take().unwrap().abort_background();

        let visible = &app.home.active_downloads()["restored-handle"];
        assert!(visible.is_paused());
        assert_eq!(visible.downloaded.load(Ordering::Relaxed), 256);
        assert_eq!(visible.progress(), 0.25);
    }
}
