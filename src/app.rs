use crate::app::components::{modal, navigation};
use crate::app::helpers::*;
use crate::app::screens::choose_files::QueuedDownload;
use crate::app::screens::import::ImportedFiles;
use crate::app::screens::*;
use crate::app::update_check::{ReleaseInfo, UpdateCheckError, UpdateStatus};
use crate::client::{MegaClient, Node, PublicLink};
use crate::config::{CONFIG_FILE, Config, DEFAULT_DOWNLOAD_DIR, data_dir};
use crate::session::persistence::{self, DownloadSessionRecord, SESSION_FILE, StopReason};
use crate::{
    Download, MegaFile, NodeKind, RunnerMessage, SessionEvent, TransferOutcome, TransferSession,
    format_size, format_wait,
};
use iced::font::{Family, Weight};
use iced::keyboard::{self, Key, key::Named};
use iced::theme::Mode;
use iced::time::every;
use iced::widget::{Column, Row, container, responsive, text};
use iced::{Element, Font, Length, Padding, Subscription, Task, Theme, system, window};
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime};
use tokio::sync::mpsc::Sender as TokioSender;
use tokio::task::spawn_blocking;

mod components;
mod helpers;
mod host;
mod metrics;
mod screens;
mod styles;
mod update_check;

pub use host::{Host, Picked};

/// Below this width the pages use one column and the navigation moves to the bottom.
const NARROW_WIDTH: f32 = 500.0;

const NOT_SAVED: &str = "Downloads in this window are not saved for the next start.";

pub(crate) const MONOSPACE: Font = Font {
    family: Family::Name("Inconsolata"),
    weight: Weight::Medium,
    ..Font::DEFAULT
};

pub(crate) struct App {
    host: Host,
    /// The last report to the system about running downloads.
    reported_transfers: Option<String>,
    /// Space covered by system bars and the on-screen keyboard.
    insets: Padding,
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
    config_file: PathBuf,
    session_file: PathBuf,
    /// Keeps other copies of the app away from the session file while this one runs.
    _session_lock: Option<File>,
    /// Why this window leaves the session file alone, when it does.
    save_blocked: Option<String>,
    /// Saved downloads that are still being restored, or could not be restored
    /// this time. They stay in the session file.
    unrestored: HashMap<String, DownloadSessionRecord>,
    restore_started: bool,
    restore_finished: bool,
    /// The session file does not match the download list yet.
    unsaved_changes: bool,
    save_running: bool,
    /// The last save failed and the user has been told.
    save_failed: bool,
    close_pending: bool,
    route: Route,
    error_modal: Option<String>,
    update_release: Option<ReleaseInfo>,
}

#[derive(Debug, Clone)]
pub(crate) struct RestoredDownloads {
    downloads: Vec<QueuedDownload>,
    stopped: Vec<(QueuedDownload, StopReason)>,
    retained_records: Vec<DownloadSessionRecord>,
    errors: Vec<String>,
}

impl App {
    fn new(host: Host) -> (Self, Task<Message>) {
        // load config from disk, falling back to a default config if needed
        let data_dir = data_dir();
        let launch_dir = env::current_dir().unwrap_or_default();
        let (config, error_modal) = Config::new(&data_dir, &launch_dir);
        let app = Self::from_config(host, config, &data_dir, error_modal);
        let update_check = if app.settings.config.check_for_updates {
            Self::check_for_updates(false)
        } else {
            Task::none()
        };

        let task = Task::batch([app.match_system_bars(), update_check]);
        (app, task)
    }

    fn from_config(
        host: Host,
        mut config: Config,
        data_dir: &Path,
        mut error_modal: Option<String>,
    ) -> Self {
        let persist_download_sessions = config.persist_download_sessions;
        // build the mega client, falling back to default config if needed
        let mega = loop {
            if let Ok(client) = host.build_client(&config) {
                break client;
            } else {
                error_modal =
                    Some("Invalid config loaded from disk, applying default options".to_string());
                config = Config::default();
            }
        };

        let session_file = data_dir.join(SESSION_FILE);
        let (session_lock, mut save_blocked) = match persistence::lock(&session_file) {
            Ok(lock) => (Some(lock), None),
            Err(TryLockError::WouldBlock) => {
                let reason = format!("Giga Grabber is already open. {NOT_SAVED}");
                (None, Some(reason))
            }
            Err(TryLockError::Error(error)) => {
                let reason = format!("Cannot lock the saved downloads: {error}. {NOT_SAVED}");
                (None, Some(reason))
            }
        };
        let mut unrestored = HashMap::new();
        if persist_download_sessions && save_blocked.is_none() {
            match persistence::load_from(&session_file) {
                Ok(records) => unrestored = records_by_handle(records),
                Err(error) => match persistence::set_aside(&session_file) {
                    Ok(backup) => {
                        error_modal.get_or_insert_with(|| {
                            let backup = backup.display();
                            format!("Failed to restore downloads: {error}. The saved list was kept as {backup}.")
                        });
                    }
                    // Saving would replace the only copy.
                    Err(_) => {
                        save_blocked =
                            Some(format!("Failed to restore downloads: {error}. {NOT_SAVED}"));
                    }
                },
            }
        }
        if persist_download_sessions && let Some(reason) = &save_blocked {
            error_modal.get_or_insert_with(|| reason.clone());
        }

        Self {
            host,
            reported_transfers: None,
            insets: Padding::ZERO,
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
            config_file: data_dir.join(CONFIG_FILE),
            session_file,
            _session_lock: session_lock,
            save_blocked,
            unrestored,
            restore_started: false,
            restore_finished: false,
            // A file left from before the setting was turned off has to go.
            unsaved_changes: !persist_download_sessions,
            save_running: false,
            save_failed: false,
            close_pending: false,
            route: Route::Home,
            error_modal,
            update_release: None,
        }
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
        let task = self.handle(message);
        self.report_transfers();
        task
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Refresh => {
                if self.home.has_active_downloads() {
                    self.home.sample_metrics(std::time::Instant::now());
                }
                self.resume_after_limit(SystemTime::now());
                self.save_session()
            }
            Message::Home(msg) => {
                self.note_manual_control(&msg);
                self.update_home(msg)
            }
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
                    match choose_files.update(
                        msg,
                        &session_handles,
                        &self.settings.config.download_dir(),
                    ) {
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
                if self.restore_started {
                    return Task::none();
                }
                self.restore_started = true;
                if self.unrestored.is_empty() {
                    return self.discard_unknown_downloads();
                }
                let records = self.unrestored.values().cloned().collect();
                Task::perform(
                    restore_records(self.mega.clone(), records),
                    Message::RestoreFinished,
                )
            }
            Message::RestoreFinished(mut restored) => {
                self.restore_finished = true;
                // The user may have queued some of them again in the meantime,
                // and even cancelled them since.
                let is_waiting = |handle: &String| self.unrestored.contains_key(handle);
                restored
                    .downloads
                    .retain(|queued| is_waiting(&queued.download.node.handle));
                restored
                    .stopped
                    .retain(|(queued, _)| is_waiting(&queued.download.node.handle));
                restored
                    .retained_records
                    .retain(|record| is_waiting(&record.node_handle));

                for (queued, reason) in restored.stopped {
                    self.add_stopped_download(queued, reason);
                }
                if !restored.errors.is_empty() {
                    self.home.add_error(restored.errors.join("\n"));
                }
                if !restored.downloads.is_empty() {
                    self.resume_running_downloads(&restored.downloads);
                    match self.queue_downloads(restored.downloads) {
                        Ok(accepted) => {
                            for download in accepted {
                                self.home.add_active_download(download);
                            }
                        }
                        Err(error) => {
                            // They are still in the unrestored list for the next start.
                            self.error_modal =
                                Some(format!("Failed to restore downloads: {error}"));
                            return Task::none();
                        }
                    }
                }
                self.unrestored = records_by_handle(restored.retained_records);
                self.unsaved_changes = true;
                self.discard_unknown_downloads()
            }
            Message::CloseRequested => {
                if self.close_pending {
                    return Task::none();
                }
                self.close_pending = true;
                self.close_when_saved()
            }
            Message::SessionSaved(result) => {
                self.save_running = false;
                if let Err(error) = result {
                    self.unsaved_changes = true;
                    if !self.save_failed {
                        self.save_failed = true;
                        self.close_pending = false;
                        self.error_modal = Some(format!(
                            "Failed to save the download list: {error}. If this continues, closing the window quits without saving it."
                        ));
                    } else if self.close_pending {
                        return self.close_window();
                    }
                    return Task::none();
                }
                self.save_failed = false;
                if self.close_pending {
                    self.close_when_saved()
                } else {
                    Task::none()
                }
            }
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
                if let Err(error) = (self.host.open_url)(&url) {
                    self.error_modal = Some(format!("Failed to open release page: {error}"));
                }
                Task::none()
            }
            Message::InsetsChanged(insets) => {
                let keyboard_opened = insets.bottom > self.insets.bottom;
                self.insets = insets;
                if keyboard_opened {
                    (self.host.scroll_to_focused)().discard()
                } else {
                    Task::none()
                }
            }
            Message::Back => {
                self.go_back();
                Task::none()
            }
            Message::Settings(msg) => match self.settings.update(msg) {
                SettingsAction::None => Task::none(),
                SettingsAction::ThemeChanged => self.match_system_bars(),
                SettingsAction::PickFolder => {
                    let picked = self.host.pick_folder.map_or_else(Task::none, |pick| pick());
                    picked.map(|folder| Message::Settings(SettingsMessage::FolderPicked(folder)))
                }
                SettingsAction::PickProxyList => {
                    let picked = self
                        .host
                        .pick_text_file
                        .map_or_else(Task::none, |pick| pick());
                    picked.map(|list| Message::Settings(SettingsMessage::ProxyListPicked(list)))
                }
                SettingsAction::SaveConfig => {
                    if let Err(error) = self.settings.config.save(&self.config_file) {
                        self.error_modal = Some(format!("Failed to save configuration: {error}"));
                        return Task::none();
                    }
                    let persist = self.settings.config.persist_download_sessions;
                    if persist != self.persist_download_sessions {
                        self.persist_download_sessions = persist;
                        self.unsaved_changes = true;
                        if persist {
                            self.error_modal = self.save_blocked.clone();
                        }
                    }
                    if !persist {
                        self.unrestored.clear();
                    }
                    self.save_session()
                }
                SettingsAction::CheckForUpdates => Self::check_for_updates(true),
                SettingsAction::RebuildRequired(config) => match self.host.build_client(&config) {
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
        let body =
            container(responsive(|size| self.page(size.width < NARROW_WIDTH))).padding(self.insets);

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

    /// The current page with the navigation beside it, or below it when `narrow`.
    fn page(&self, narrow: bool) -> Element<'_, Message> {
        let content = match self.route {
            Route::Home => container(
                self.home
                    .view(
                        self.settings.config.layout,
                        self.quota_notice(SystemTime::now()),
                        self.unrestored_count(),
                        narrow,
                    )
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
            Route::Settings => container(
                self.settings
                    .view(&self.host, narrow)
                    .map(Message::Settings),
            ),
        };

        let choose_files_disabled = self.choose_files.is_none();
        let content = content.padding(10).width(Length::Fill);
        if narrow {
            Column::new()
                .push(content.height(Length::Fill))
                .push(
                    navigation::bottom_bar(&self.route, choose_files_disabled)
                        .map(Message::Navigate),
                )
                .into()
        } else {
            Row::new()
                .push(
                    navigation::sidebar(&self.route, choose_files_disabled).map(Message::Navigate),
                )
                .push(content)
                .into()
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
        let insets = (self.host.insets)().map(Message::InsetsChanged);
        let back = if self.host.leave.is_some() {
            keyboard::listen().filter_map(back_gesture)
        } else {
            Subscription::none()
        };

        // run all subscriptions in parallel
        Subscription::batch([runner_subscription, refresh, close_requests, insets, back])
    }

    /// Closes what is open on top, then returns to the first page, then leaves the app.
    fn go_back(&mut self) {
        if self.error_modal.is_some() || self.update_release.is_some() {
            self.error_modal = None;
            self.update_release = None;
        } else if self.route != Route::Home {
            self.route = Route::Home;
        } else if let Some(leave) = self.host.leave {
            leave();
        }
    }

    /// Tells the system about running downloads when the last report is out of date.
    fn report_transfers(&mut self) {
        let Some(report) = self.host.report_transfers else {
            return;
        };
        let transfers = self.describe_transfers();
        if transfers != self.reported_transfers {
            report(transfers.as_deref());
            self.reported_transfers = transfers;
        }
    }

    /// Returns None when every download is paused or done.
    fn describe_transfers(&self) -> Option<String> {
        let mut count = 0;
        let mut remaining = 0;
        for download in self.session.as_ref()?.unpaused_transfers() {
            let downloaded = download.downloaded.load(Ordering::Relaxed) as u64;
            count += 1;
            remaining += download.node.size.saturating_sub(downloaded);
        }
        let left = format_size(remaining);
        match count {
            0 => None,
            1 => Some(format!("1 download, {left} left")),
            _ => Some(format!("{count} downloads, {left} left")),
        }
    }

    fn match_system_bars(&self) -> Task<Message> {
        let Some(set_dark) = self.host.set_system_bars_dark else {
            return Task::none();
        };
        if let Some(theme) = self.theme() {
            set_dark(theme.extended_palette().is_dark);
            return Task::none();
        }
        system::theme()
            .map(move |mode| set_dark(mode == Mode::Dark))
            .discard()
    }

    fn update_home(&mut self, message: HomeMessage) -> Task<Message> {
        match self.home.update(message) {
            HomeAction::None => Task::none(),
            HomeAction::StopWorkers => {
                if let Some(session) = &mut self.session {
                    session.abort_background();
                }
                self.session = None;
                self.keep_stopped_records();
                self.discard_unknown_downloads()
            }
            HomeAction::Retry(stopped) => {
                let retries = stopped
                    .into_iter()
                    .map(|queued| QueuedDownload {
                        download: queued.download.retry(),
                        source_url: queued.source_url,
                    })
                    .collect();
                if let Err(error) = self.queue_downloads(retries) {
                    self.error_modal = Some(error);
                }
                Task::none()
            }
            HomeAction::RemoveUnrestored => {
                self.unrestored.clear();
                self.unsaved_changes = true;
                Task::none()
            }
            HomeAction::Dismissed(handle) => {
                self.download_records.remove(&handle);
                self.unsaved_changes = true;
                Task::none()
            }
        }
    }

    /// Tells the session what the user pauses or resumes by hand, which takes
    /// precedence over the bandwidth limit.
    fn note_manual_control(&mut self, message: &HomeMessage) {
        let Some(session) = &mut self.session else {
            return;
        };
        match message {
            HomeMessage::PauseDownload(handle) => session.note_user_pause(handle),
            HomeMessage::ResumeDownload(handle) => session.note_user_resume(handle),
            HomeMessage::PauseDownloads => {
                for handle in self.home.active_downloads().keys() {
                    session.note_user_pause(handle);
                }
            }
            HomeMessage::ResumeDownloads => {
                for handle in self.home.active_downloads().keys() {
                    session.note_user_resume(handle);
                }
                session.end_quota_wait();
            }
            _ => {}
        }
    }

    fn resume_after_limit(&mut self, now: SystemTime) {
        if self.settings.config.resume_after_limit
            && let Some(session) = &mut self.session
        {
            session.resume_after_quota(now);
        }
    }

    /// Lets downloads go on that the system was running when the app stopped.
    fn resume_running_downloads(&self, restored: &[QueuedDownload]) {
        let Some(downloads) = self.host.system_downloads else {
            return;
        };
        for queued in restored {
            if downloads.was_running(&queued.download.node.handle) {
                queued.download.resume();
            }
        }
    }

    /// Stops what the system still downloads for files that are not listed anymore.
    fn discard_unknown_downloads(&self) -> Task<Message> {
        let Some(downloads) = self.host.system_downloads else {
            return Task::none();
        };
        let listed = self.download_records.keys().chain(self.unrestored.keys());
        Task::future(downloads.discard_except(listed.cloned().collect())).discard()
    }

    /// Tells the user why downloads are waiting and what happens next.
    fn quota_notice(&self, now: SystemTime) -> Option<String> {
        let (resume_at, count) = self.session.as_ref()?.quota_wait()?;
        let next = if self.settings.config.resume_after_limit {
            let remaining = resume_at.duration_since(now).unwrap_or_default();
            let downloads = if count == 1 {
                "download resumes"
            } else {
                "downloads resume"
            };
            format!("{count} {downloads} in {}.", format_wait(remaining))
        } else {
            "Resume the downloads to try again.".to_string()
        };
        Some(format!("MEGA's bandwidth limit was reached. {next}"))
    }

    /// How many saved downloads could not be restored since the app started.
    fn unrestored_count(&self) -> usize {
        if self.restore_finished {
            self.unrestored.len()
        } else {
            0
        }
    }

    fn handle_runner_message(&mut self, message: RunnerMessage) {
        let mut drained = false;
        let mut stopped = Vec::new();

        if let Some(session) = &mut self.session {
            for event in session.handle_runner_message(message) {
                match event {
                    SessionEvent::TransferActive(download) => {
                        self.home.add_active_download(*download);
                    }
                    SessionEvent::TransferTerminal(download, outcome) => {
                        let handle = &download.node.handle;
                        self.home.remove_active_download(handle);
                        // A retry can use the finished parts of a failed download.
                        if let Some(downloads) = self.host.system_downloads
                            && !matches!(outcome, TransferOutcome::Failed(_))
                        {
                            downloads.discard(handle);
                        }
                        let record = self.download_records.remove(handle);
                        self.unsaved_changes = true;
                        if let (Some(record), Some(reason)) = (record, stop_reason(outcome)) {
                            let queued = QueuedDownload {
                                download: *download,
                                source_url: record.source_url,
                            };
                            stopped.push((queued, reason));
                        }
                    }
                    SessionEvent::Error(error) => {
                        self.home.add_error(error);
                    }
                    SessionEvent::OutOfBandwidth(error) => {
                        self.home.add_error(error.clone());
                        // With automatic resume the notice says all there is to know.
                        if !self.settings.config.resume_after_limit {
                            self.error_modal = Some(error);
                        }
                    }
                    SessionEvent::Drained => {
                        drained = true;
                    }
                }
            }
        }

        for (queued, reason) in stopped {
            self.add_stopped_download(queued, reason);
        }
        if drained {
            self.home.reset_metrics();
            if let Some(session) = &mut self.session {
                session.finish_background();
            }
            self.session = None;
            self.keep_stopped_records();
        }
    }

    /// Lists a download that ended without a usable file until the user
    /// retries or dismisses it.
    fn add_stopped_download(&mut self, queued: QueuedDownload, reason: StopReason) {
        let mut record = session_record(&queued.download, queued.source_url.clone());
        self.home.add_stopped_download(queued, describe(&reason));
        record.stopped = Some(reason);
        self.unrestored.remove(&record.node_handle);
        self.download_records
            .insert(record.node_handle.clone(), record);
        self.unsaved_changes = true;
    }

    /// Forgets everything but the stopped downloads once no session is left.
    fn keep_stopped_records(&mut self) {
        self.download_records
            .retain(|_, record| record.stopped.is_some());
        self.unsaved_changes = true;
    }

    /// Writes the download list to the session file when it has changed. Only one
    /// save runs at a time, so an older list never replaces a newer one.
    fn save_session(&mut self) -> Task<Message> {
        if !self.unsaved_changes || self.save_running || self.save_blocked.is_some() {
            return Task::none();
        }
        self.unsaved_changes = false;
        self.save_running = true;
        Task::perform(
            store_records(self.session_file.clone(), self.records_to_save()),
            Message::SessionSaved,
        )
    }

    /// An empty list removes the session file.
    fn records_to_save(&self) -> Vec<DownloadSessionRecord> {
        if !self.persist_download_sessions {
            return Vec::new();
        }
        let mut records = self.unrestored.clone();
        records.extend(self.download_records.clone());
        records.into_values().collect()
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
            self.unrestored.remove(handle);
            self.unsaved_changes = true;
            self.download_records.insert(
                handle.clone(),
                session_record(download, queued.source_url.clone()),
            );
            accepted.push(download.clone());
        }
        Ok(accepted)
    }

    /// Closes the window, after saving the download list if that is still needed.
    fn close_when_saved(&mut self) -> Task<Message> {
        if self.save_running {
            // The end of that save continues here.
            return Task::none();
        }
        if self.unsaved_changes && self.save_blocked.is_none() {
            return self.save_session();
        }
        self.close_window()
    }

    fn close_window(&mut self) -> Task<Message> {
        if let Some(session) = &mut self.session {
            session.abort_background();
        }
        self.session = None;
        window::latest().and_then(window::close)
    }
}

/// Android reports its back gesture as a key.
fn back_gesture(event: keyboard::Event) -> Option<Message> {
    match event {
        keyboard::Event::KeyPressed {
            key: Key::Named(Named::BrowserBack),
            ..
        } => Some(Message::Back),
        _ => None,
    }
}

/// Returns None when a download left nothing for the user to do.
fn stop_reason(outcome: TransferOutcome) -> Option<StopReason> {
    match outcome {
        TransferOutcome::Completed | TransferOutcome::Cancelled => None,
        TransferOutcome::Failed(reason) => Some(StopReason::Failed(reason)),
        TransferOutcome::Unverified(path) => Some(StopReason::Unverified(path)),
    }
}

fn describe(reason: &StopReason) -> String {
    match reason {
        StopReason::Failed(reason) => format!("Failed: {reason}"),
        // The name comes first because a long status is cut off at the end.
        StopReason::Unverified(path) => format!(
            "Checksum mismatch. Saved as {} in {}",
            path.file_name().unwrap_or_default().display(),
            path.parent().unwrap_or(Path::new("")).display()
        ),
    }
}

fn session_record(download: &Download, source_url: String) -> DownloadSessionRecord {
    DownloadSessionRecord {
        source_url,
        node_handle: download.node.handle.clone(),
        output_root: Some(download.output_root.clone()),
        destination_dir: download.file_path.clone(),
        file_name: Some(download.file_name.clone()),
        expected_size: download.node.size,
        stopped: None,
    }
}

fn records_by_handle(
    records: Vec<DownloadSessionRecord>,
) -> HashMap<String, DownloadSessionRecord> {
    records
        .into_iter()
        .map(|record| (record.node_handle.clone(), record))
        .collect()
}

/// Waiting for the disk happens on a thread of its own, away from the downloads.
async fn store_records(
    session_file: PathBuf,
    records: Vec<DownloadSessionRecord>,
) -> Result<(), String> {
    spawn_blocking(move || persistence::store(&session_file, &records))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

async fn fetch_source(mega: &MegaClient, url: &str) -> anyhow::Result<HashMap<String, Node>> {
    mega.fetch_public_nodes(&PublicLink::parse(url)?).await
}

/// Rebuilds saved downloads from what MEGA lists now and what is on disk.
async fn restore_records(
    mega: MegaClient,
    records: Vec<DownloadSessionRecord>,
) -> RestoredDownloads {
    let mut records_by_url: HashMap<String, Vec<DownloadSessionRecord>> = HashMap::new();
    for record in records {
        records_by_url
            .entry(record.source_url.clone())
            .or_default()
            .push(record);
    }

    let mut downloads = Vec::new();
    let mut stopped = Vec::new();
    let mut retained_records = Vec::new();
    let mut errors = Vec::new();
    for (source_url, records) in records_by_url {
        let nodes = match fetch_source(&mega, &source_url).await {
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
            let mut file = MegaFile::new(node.clone(), record.destination_dir.clone());
            if let Some(file_name) = &record.file_name {
                file = file.with_file_name(file_name.clone());
            }
            let output_root = record
                .output_root
                .clone()
                .unwrap_or_else(|| DEFAULT_DOWNLOAD_DIR.into());

            // What blocked a stopped download may still be there. The user has
            // to see it either way, unless the file exists by now.
            if let Some(reason) = record.stopped {
                let download = Download::new(&file, &output_root);
                if !download.is_complete().await.unwrap_or(false) {
                    let queued = QueuedDownload {
                        download,
                        source_url: record.source_url,
                    };
                    stopped.push((queued, reason));
                }
                continue;
            }

            match Download::restore(&file, &output_root).await {
                Ok(Some(download)) => downloads.push(QueuedDownload {
                    download,
                    source_url: record.source_url,
                }),
                // The final file exists, so there is nothing left to download.
                Ok(None) => (),
                Err(error) => {
                    errors.push(format!("Failed to inspect {}: {error}", node.name));
                    retained_records.push(record);
                }
            }
        }
    }
    RestoredDownloads {
        downloads,
        stopped,
        retained_records,
        errors,
    }
}

/// Runs the GUI until its window is closed.
pub fn run_gui(host: Host) -> iced::Result {
    let mut app = iced::application(move || App::new(host), App::update, App::view)
        .title(App::title)
        .subscription(App::subscription)
        .theme(App::theme)
        .exit_on_close_request(false)
        .window_size((700.0, 550.0))
        .font(CABIN_REGULAR)
        .font(INCONSOLATA_MEDIUM)
        .default_font(Font::with_name("Cabin"));
    for font in (host.fonts)() {
        app = app.font(font);
    }
    app.run()
}

#[cfg(test)]
mod tests;
