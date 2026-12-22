//! What a run reports when it ends.

use super::{driver, sequential};
use crate::cli::download_files;
use crate::worker::tests::fake_driver::DriverAction;
use crate::worker::tests::make_download;
use tempfile::TempDir;

#[tokio::test]
async fn a_run_with_a_failed_file_is_not_a_success() {
    let temp = TempDir::new().expect("temp dir");
    let downloads = ["cover.jpg", "track.flac", "booklet.pdf"]
        .map(|name| make_download(name, 4, temp.path().to_path_buf()));
    let driver = driver(vec![
        DriverAction::Complete,
        DriverAction::Fail("MEGA download API error code -9".to_string()),
        DriverAction::Complete,
    ]);

    let summary = download_files(driver, sequential(), downloads.to_vec())
        .await
        .expect("run downloads");

    assert!(!summary.succeeded());
    assert_eq!(summary.describe(), "2 downloaded, 1 failed");
    let [failure] = summary.failed.as_slice() else {
        panic!("expected one failure, got {:?}", summary.failed);
    };
    assert!(failure.contains("track.flac"), "{failure}");
    assert!(failure.ends_with("error code -9"), "{failure}");
}

#[tokio::test]
async fn files_left_when_the_bandwidth_limit_stops_a_run_are_unfinished() {
    let temp = TempDir::new().expect("temp dir");
    let downloads = ["disc-1.iso", "disc-2.iso", "disc-3.iso"]
        .map(|name| make_download(name, 4, temp.path().to_path_buf()));
    let driver = driver(vec![DriverAction::Complete, DriverAction::OutOfBandwidth]);

    let summary = download_files(driver, sequential(), downloads.to_vec())
        .await
        .expect("run downloads");

    assert!(!summary.succeeded());
    assert_eq!(summary.describe(), "1 downloaded, 2 unfinished");
}

#[tokio::test]
async fn files_already_on_disk_count_as_downloaded() {
    let temp = TempDir::new().expect("temp dir");
    std::fs::write(temp.path().join("cover.jpg"), b"done").expect("write existing file");
    let downloads = vec![make_download("cover.jpg", 4, temp.path().to_path_buf())];

    let summary = download_files(driver(vec![]), sequential(), downloads)
        .await
        .expect("run downloads");

    assert!(summary.succeeded());
    assert_eq!(summary.describe(), "1 downloaded");
}
