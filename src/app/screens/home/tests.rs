use super::{Home, Message};
use crate::app::metrics::Metric;
use crate::mega_client::tests::file_node;
use crate::{Download, MegaFile};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MB: u64 = 1_048_576;

/// Names and statuses of the rows that offer Retry.
pub(crate) fn stopped_statuses(home: &Home) -> Vec<(&str, &str)> {
    home.stopped_downloads
        .iter()
        .map(|stopped| {
            (
                stopped.queued.download.node.name.as_str(),
                stopped.status.as_str(),
            )
        })
        .collect()
}

#[test]
fn bulk_control_resumes_when_all_visible_downloads_are_paused() {
    let first_file = MegaFile::new(
        file_node("paused-first", "first.bin", 1_024),
        PathBuf::from("downloads"),
    );
    let second_file = MegaFile::new(
        file_node("paused-second", "second.bin", 2_048),
        PathBuf::from("downloads"),
    );
    let first_download = Download::new(&first_file, Path::new("downloads"));
    let second_download = Download::new(&second_file, Path::new("downloads"));
    first_download.pause();
    second_download.pause();
    let mut home = Home::new();
    home.add_active_download(first_download);
    home.add_active_download(second_download);

    assert!(matches!(
        home.bulk_control_message(),
        Message::ResumeDownloads
    ));
}

#[test]
fn bulk_control_pauses_when_all_visible_downloads_are_running() {
    let first_file = MegaFile::new(
        file_node("running-first", "first.bin", 1_024),
        PathBuf::from("downloads"),
    );
    let second_file = MegaFile::new(
        file_node("running-second", "second.bin", 2_048),
        PathBuf::from("downloads"),
    );
    let mut home = Home::new();
    home.add_active_download(Download::new(&first_file, Path::new("downloads")));
    home.add_active_download(Download::new(&second_file, Path::new("downloads")));

    assert!(matches!(
        home.bulk_control_message(),
        Message::PauseDownloads
    ));
}

#[test]
fn graph_history_ignores_restored_bytes_and_keeps_progress_from_finished_downloads() {
    let file = MegaFile::new(
        file_node("tclTk38", "Python3.8_TclTk_1a5d0099c3.7z", 8 * MB),
        PathBuf::from("PythonXP/Old"),
    );
    let download = Download::new(&file, Path::new("downloads"));
    // Bytes already on disk from a previous session are not new throughput.
    download.set_downloaded(2 * MB);
    let mut home = Home::new();
    home.add_active_download(download.clone());

    download.set_downloaded(5 * MB);
    home.remove_active_download("tclTk38");
    home.sample_metrics(Instant::now() + Duration::from_secs(1));

    let throughput = home.metrics.series(Metric::Throughput, 60);
    assert_eq!(throughput.len(), 1);
    assert!(
        (throughput[0] - 3.0).abs() < 0.01,
        "expected about 3 MB/s, got {throughput:?}"
    );
    assert_eq!(home.metrics.series(Metric::ActiveDownloads, 60), [0.0]);
}

#[test]
fn cancel_all_clears_graph_history() {
    let file = MegaFile::new(
        file_node("venv38", "Python3.8_venv.7z", 4 * MB),
        PathBuf::from("PythonXP"),
    );
    let download = Download::new(&file, Path::new("downloads"));
    let mut home = Home::new();
    home.add_active_download(download.clone());
    download.set_downloaded(MB);
    home.sample_metrics(Instant::now() + Duration::from_secs(1));
    assert_eq!(home.metrics.series(Metric::Throughput, 60).len(), 1);

    home.update(Message::CancelDownloads);

    assert!(home.metrics.series(Metric::Throughput, 60).is_empty());
    assert!(download.stop.is_cancelled());
}

#[test]
fn bulk_control_pauses_when_visible_downloads_are_mixed() {
    let paused_file = MegaFile::new(
        file_node("paused", "paused.bin", 1_024),
        PathBuf::from("downloads"),
    );
    let running_file = MegaFile::new(
        file_node("running", "running.bin", 2_048),
        PathBuf::from("downloads"),
    );
    let paused_download = Download::new(&paused_file, Path::new("downloads"));
    paused_download.pause();
    let mut home = Home::new();
    home.add_active_download(paused_download);
    home.add_active_download(Download::new(&running_file, Path::new("downloads")));

    assert!(matches!(
        home.bulk_control_message(),
        Message::PauseDownloads
    ));
}
