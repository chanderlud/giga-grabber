use crate::config::{Config, DEFAULT_DOWNLOAD_DIR, prepare_download_dir};
use crate::input_files::{parse_proxy, read_lines, read_proxies};
use crate::mega_client::{MegaClient, NodeKind, mega_builder};
use crate::public_link::PublicLink;
use crate::{
    Download, DownloadDriver, MegaFile, ProxyMode, RunnerMessage, SessionEvent, TransferOutcome,
    TransferSession, fetch_files, format_size, format_wait,
};
use anyhow::{Context, Result, bail};
use clap::Parser;
use indicatif::{ProgressBar, ProgressStyle};
use log::error;
use std::collections::HashSet;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime};
use tokio::select;
use tokio::sync::mpsc::channel;
use url::Url;

#[derive(Parser, Debug, Clone)]
#[command(
    name = "giga-grabber",
    version,
    about = "High-performance MEGA downloader"
)]
pub(crate) struct CliArgs {
    /// MEGA links to download
    #[arg(
        value_name = "URL",
        required_unless_present = "input_file",
        help = "MEGA links to download"
    )]
    pub(crate) urls: Vec<String>,

    /// Text file with one MEGA link per line
    #[arg(
        short = 'i',
        long,
        value_name = "FILE",
        help = "Text file with one MEGA link per line, or - to read from standard input"
    )]
    pub(crate) input_file: Option<PathBuf>,

    /// Folder to save files in
    #[arg(
        short,
        long,
        value_name = "DIR",
        help = "Folder to save files in, created when missing (default: downloads)"
    )]
    pub(crate) output: Option<PathBuf>,

    /// Maximum number of concurrent download workers (1-10, default: 10)
    #[arg(
        long,
        help = "Maximum number of concurrent download workers (1-10, default: 10)"
    )]
    pub(crate) max_workers: Option<usize>,

    /// Concurrency budget for weighted downloads (1-100, default: 10)
    #[arg(
        long,
        help = "Concurrency budget for weighted downloads (1-100, default: 10)"
    )]
    pub(crate) concurrency_budget: Option<usize>,

    /// Maximum number of retry attempts (default: 3)
    #[arg(long, help = "Maximum number of retry attempts (default: 3)")]
    pub(crate) max_retries: Option<u32>,

    /// Request timeout in seconds (default: 20)
    #[arg(long, help = "Request timeout in seconds (default: 20)")]
    pub(crate) timeout: Option<u64>,

    /// Maximum retry delay in seconds (default: 30)
    #[arg(long, help = "Maximum retry delay in seconds (default: 30)")]
    pub(crate) max_retry_delay: Option<u64>,

    /// Minimum retry delay in seconds (default: 10)
    #[arg(long, help = "Minimum retry delay in seconds (default: 10)")]
    pub(crate) min_retry_delay: Option<u64>,

    /// Proxy mode: none, single, or random (default: chosen from --proxies)
    #[arg(
        long,
        value_enum,
        help = "Proxy mode: none, single, or random (default: single for one proxy, random for several)"
    )]
    pub(crate) proxy_mode: Option<ProxyMode>,

    /// Proxy URL (can be specified multiple times for random mode)
    #[arg(
        long = "proxies",
        help = "Proxy URL (can be specified multiple times for random mode)"
    )]
    pub(crate) proxies: Vec<String>,

    /// Text file with one proxy per line
    #[arg(
        long,
        value_name = "FILE",
        help = "Text file with one proxy per line. An address without a scheme is an HTTP proxy"
    )]
    pub(crate) proxy_file: Option<PathBuf>,

    /// Wait for MEGA's bandwidth limit to end and continue
    #[arg(
        long,
        help = "Wait for MEGA's bandwidth limit to end and continue, which can take hours"
    )]
    pub(crate) wait_for_quota: bool,
}

/// What a run does when it reaches MEGA's bandwidth limit.
#[derive(Debug, Clone, Copy)]
enum LimitPolicy {
    Stop,
    /// Continue when the limit ends, according to this clock.
    Wait(fn() -> SystemTime),
}

/// A link the user asked for and where it came from.
struct RequestedLink {
    text: String,
    /// Names the link in error messages.
    source: String,
}

impl CliArgs {
    pub(crate) fn timeout_duration(&self) -> Option<Duration> {
        self.timeout.map(Duration::from_secs)
    }

    pub(crate) fn max_retry_delay_duration(&self) -> Option<Duration> {
        self.max_retry_delay.map(Duration::from_secs)
    }

    pub(crate) fn min_retry_delay_duration(&self) -> Option<Duration> {
        self.min_retry_delay.map(Duration::from_secs)
    }

    /// Collects the proxies from the command line and the proxy file. Any line
    /// that is not a proxy is an error, so a typo cannot go unnoticed.
    fn requested_proxies(&self) -> Result<Vec<Url>> {
        let mut proxies = self
            .proxies
            .iter()
            .map(|proxy| parse_proxy(proxy))
            .collect::<Result<Vec<Url>>>()?;
        if let Some(path) = &self.proxy_file {
            let name = path.display();
            let (listed, invalid) = File::open(path)
                .and_then(read_proxies)
                .with_context(|| format!("Failed to read {name}"))?;
            if let Some(line) = invalid.first() {
                bail!(
                    "{name} line {}: Invalid proxy URL: {}",
                    line.number,
                    line.text
                );
            }
            if listed.is_empty() {
                bail!("No proxies found in {name}");
            }
            proxies.extend(listed);
        }
        Ok(proxies)
    }

    /// Proxies given without a mode are used, so traffic never goes out
    /// directly when the user asked for a proxy.
    fn selected_proxy_mode(&self, proxy_count: usize) -> Result<ProxyMode> {
        match (self.proxy_mode, proxy_count) {
            (Some(ProxyMode::None), 1..) => {
                bail!("proxies cannot be combined with --proxy-mode none")
            }
            (Some(proxy_mode), _) => Ok(proxy_mode),
            (None, 0) => Ok(ProxyMode::None),
            (None, 1) => Ok(ProxyMode::Single),
            (None, _) => Ok(ProxyMode::Random),
        }
    }

    /// Collects the links from the command line and the input file, in order.
    fn requested_links(&self) -> Result<Vec<RequestedLink>> {
        let mut links: Vec<RequestedLink> = self
            .urls
            .iter()
            .map(|url| RequestedLink {
                text: url.clone(),
                source: url.clone(),
            })
            .collect();
        if let Some(path) = &self.input_file {
            let (name, lines) = if path.as_os_str() == "-" {
                ("standard input".to_string(), read_lines(io::stdin()))
            } else {
                let lines = File::open(path).and_then(read_lines);
                (path.display().to_string(), lines)
            };
            let lines = lines.with_context(|| format!("Failed to read {name}"))?;
            if lines.is_empty() && links.is_empty() {
                bail!("No links found in {name}");
            }
            links.extend(lines.into_iter().map(|line| RequestedLink {
                source: format!("{name} line {}", line.number),
                text: line.text,
            }));
        }
        Ok(links)
    }
}

/// What happened to the files of one CLI run.
#[derive(Debug, Default)]
struct RunSummary {
    completed: usize,
    failed: Vec<String>,
    unverified: Vec<String>,
    unfinished: usize,
}

impl RunSummary {
    fn record(&mut self, download: &Download, outcome: TransferOutcome) {
        match outcome {
            TransferOutcome::Completed => self.completed += 1,
            TransferOutcome::Cancelled => self.unfinished += 1,
            TransferOutcome::Unverified(path) => self.unverified.push(path.display().to_string()),
            TransferOutcome::Failed(reason) => self
                .failed
                .push(format!("{}: {reason}", download.final_path().display())),
        }
    }

    fn succeeded(&self) -> bool {
        self.failed.is_empty() && self.unverified.is_empty() && self.unfinished == 0
    }

    fn describe(&self) -> String {
        let mut parts = vec![format!("{} downloaded", self.completed)];
        if !self.failed.is_empty() {
            parts.push(format!("{} failed", self.failed.len()));
        }
        if !self.unverified.is_empty() {
            parts.push(format!("{} unverified", self.unverified.len()));
        }
        if self.unfinished > 0 {
            parts.push(format!("{} unfinished", self.unfinished));
        }
        parts.join(", ")
    }
}

fn merge_config_with_args(args: &CliArgs) -> Result<Config> {
    let mut base_config = Config::default();

    if let Some(max_workers) = args.max_workers {
        base_config.max_workers = max_workers;
    }
    if let Some(concurrency_budget) = args.concurrency_budget {
        base_config.concurrency_budget = concurrency_budget;
    }
    if let Some(max_retries) = args.max_retries {
        base_config.max_retries = max_retries;
    }
    if let Some(timeout) = args.timeout_duration() {
        base_config.timeout = timeout;
    }
    if let Some(max_retry_delay) = args.max_retry_delay_duration() {
        base_config.max_retry_delay = max_retry_delay;
    }
    if let Some(min_retry_delay) = args.min_retry_delay_duration() {
        base_config.min_retry_delay = min_retry_delay;
    }
    let output = args.output.clone();
    base_config.download_dir = Some(output.unwrap_or_else(|| DEFAULT_DOWNLOAD_DIR.into()));
    base_config.proxies = args.requested_proxies()?;
    base_config.proxy_mode = args.selected_proxy_mode(base_config.proxies.len())?;

    base_config.normalize();
    base_config.validate().map_err(|msg| anyhow::anyhow!(msg))?;
    Ok(base_config)
}

/// Runs the CLI and returns the exit code for the process. It is 0 only when
/// every file was downloaded.
pub(crate) fn main(args: CliArgs) -> i32 {
    let runtime = tokio::runtime::Runtime::new().expect("Failed to create Tokio runtime");
    match runtime.block_on(run_cli(args)) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(error) => {
            error!("CLI error: {error:?}");
            eprintln!("Error: {error:#}");
            1
        }
    }
}

/// Downloads the files behind every requested link with the same worker
/// pipeline as the GUI. Returns whether every link and file succeeded.
async fn run_cli(args: CliArgs) -> Result<bool> {
    let config = merge_config_with_args(&args)?;
    let links = args.requested_links()?;
    let client = mega_builder(&config)?;

    let folder = config.download_dir();
    let (downloads, failed_links) = load_downloads(&client, &links, &folder).await;
    if downloads.is_empty() {
        if failed_links == 0 {
            println!("No downloadable files found");
        }
        return Ok(failed_links == 0);
    }
    prepare_download_dir(&folder)
        .with_context(|| format!("Cannot save files in {}", folder.display()))?;

    println!("Starting download of {} file(s)", downloads.len());
    let policy = if args.wait_for_quota {
        LimitPolicy::Wait(SystemTime::now)
    } else {
        LimitPolicy::Stop
    };
    let summary = download_files(client, config, downloads, policy).await?;

    for failure in &summary.failed {
        eprintln!("Failed: {failure}");
    }
    for path in &summary.unverified {
        eprintln!("Checksum mismatch: saved as {path}");
    }
    let mut description = summary.describe();
    if failed_links > 0 {
        description.push_str(&format!(", {failed_links} link(s) could not be loaded"));
    }
    println!("{description}");
    Ok(summary.succeeded() && failed_links == 0)
}

/// Loads the files behind each link and reports the links that do not work.
/// Files that several links share are listed once. Returns the downloads and
/// how many links failed.
async fn load_downloads(
    client: &MegaClient,
    links: &[RequestedLink],
    folder: &Path,
) -> (Vec<Download>, usize) {
    let mut handles = HashSet::new();
    let mut downloads = Vec::new();
    let mut failed_links = 0;

    for link in links {
        let files = match load_files(client, link).await {
            Ok(files) => files,
            Err(error) => {
                error!("{}: {error:?}", link.source);
                eprintln!("Error: {}: {error:#}", link.source);
                failed_links += 1;
                continue;
            }
        };
        downloads.extend(
            files
                .iter()
                .flat_map(MegaFile::iter)
                .filter(|file| file.node.kind == NodeKind::File)
                .filter(|file| handles.insert(file.node.handle.clone()))
                .map(|file| Download::new(file, folder)),
        );
    }

    (downloads, failed_links)
}

async fn load_files(client: &MegaClient, link: &RequestedLink) -> Result<Vec<MegaFile>> {
    fetch_files(client, &PublicLink::parse(&link.text)?).await
}

/// Downloads every file with a progress bar and reports how each one ended.
async fn download_files<D: DownloadDriver>(
    client: D,
    config: Config,
    downloads: Vec<Download>,
    policy: LimitPolicy,
) -> Result<RunSummary> {
    let total_bytes: u64 = downloads.iter().map(|download| download.node.size).sum();

    // progress bar
    let pb = if total_bytes > 0 {
        ProgressBar::new(total_bytes)
    } else {
        // degenerate case: no sizes reported, just a spinner
        ProgressBar::new(0)
    };

    if total_bytes > 0 {
        pb.set_style(
            ProgressStyle::with_template(
                "[{elapsed_precise} / {eta_precise}] {bar:40} {bytes}/{total_bytes} {bytes_per_sec}",
            )?
                .progress_chars("=>-"),
        );
    } else {
        pb.set_style(ProgressStyle::with_template(
            "{spinner} Downloading files...",
        )?);
    }

    // channel for downloads and UI messages
    let (message_sender, mut message_receiver) = channel::<RunnerMessage>(100);
    let mut session = TransferSession::new(client, config);
    session.set_runner_sender(message_sender);
    session.add_downloads(downloads.clone())?;

    // progress updater task: sum all `downloaded` counters
    let downloads_for_progress = downloads.clone();
    let pb_for_progress = pb.clone();
    let total_bytes_for_progress = total_bytes;

    let progress_task = tokio::spawn(async move {
        // avoid division by zero weirdness
        if total_bytes_for_progress == 0 {
            return;
        }

        let mut ticker = tokio::time::interval(Duration::from_millis(200));
        loop {
            ticker.tick().await;
            let downloaded: u64 = downloads_for_progress
                .iter()
                .map(|d| d.downloaded.load(Ordering::Relaxed) as u64)
                .sum();
            pb_for_progress.set_position(downloaded.min(total_bytes_for_progress));
            if downloaded >= total_bytes_for_progress {
                break;
            }
        }
    });

    let mut summary = RunSummary::default();
    let mut limit_checks = tokio::time::interval(Duration::from_secs(1));
    loop {
        let msg = select! {
            msg = message_receiver.recv() => msg,
            _ = limit_checks.tick() => {
                if let LimitPolicy::Wait(now) = policy
                    && session.resume_after_quota(now())
                {
                    pb.suspend(|| eprintln!("Trying again after the bandwidth limit"));
                }
                continue;
            }
        };
        let Some(msg) = msg else {
            break;
        };
        let events = session.handle_runner_message(msg);
        let mut drained = false;

        for event in events {
            match event {
                SessionEvent::TransferActive(download) => {
                    pb.println(format!(
                        "→ {} ({})",
                        download.node.name,
                        format_size(download.node.size)
                    ));
                }
                SessionEvent::TransferTerminal(download, outcome) => {
                    summary.record(&download, outcome);
                }
                SessionEvent::Error(err) => {
                    pb.suspend(|| eprintln!("Error: {err}"));
                }
                SessionEvent::OutOfBandwidth(err) => match policy {
                    LimitPolicy::Stop => {
                        pb.suspend(|| eprintln!("Error: {err}"));
                        drained = true;
                    }
                    LimitPolicy::Wait(now) => {
                        let wait = session
                            .quota_wait()
                            .and_then(|(resume_at, _)| resume_at.duration_since(now()).ok())
                            .unwrap_or_default();
                        pb.suspend(|| {
                            eprintln!(
                                "MEGA's bandwidth limit was reached. Trying again in {}",
                                format_wait(wait)
                            );
                        });
                    }
                },
                SessionEvent::Drained => {
                    drained = true;
                }
            }
        }

        if drained {
            break;
        }
    }

    session.finish().await;
    if !progress_task.is_finished() {
        progress_task.abort();
    }
    let _ = progress_task.await;

    // Other files may have finished while the bandwidth limit ended the run.
    // Whatever the session still tracks was queued, running or paused.
    while let Ok(message) = message_receiver.try_recv() {
        for event in session.handle_runner_message(message) {
            if let SessionEvent::TransferTerminal(download, outcome) = event {
                summary.record(&download, outcome);
            }
        }
    }
    summary.unfinished += session.handles().len();
    if summary.succeeded() {
        pb.finish();
    } else {
        pb.abandon();
    }

    Ok(summary)
}

#[cfg(test)]
mod tests;
