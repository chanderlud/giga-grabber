use super::{CliArgs, download_files, merge_config_with_args};
use crate::ProxyMode;
use crate::config::Config;
use crate::worker::tests::fake_driver::{DriverAction, FakeDriver};
use crate::worker::tests::make_download;
use clap::Parser;
use std::collections::VecDeque;
use std::time::Duration;
use tempfile::TempDir;

const URL: &str = "https://mega.nz/file/QaUz1JqS#key";

fn driver(actions: Vec<DriverAction>) -> FakeDriver {
    FakeDriver::new(VecDeque::from(actions))
}

/// One worker, so files take the driver's actions in order.
fn sequential() -> Config {
    Config {
        max_workers: 1,
        max_retries: 1,
        min_retry_delay: Duration::ZERO,
        max_retry_delay: Duration::ZERO,
        ..Config::default()
    }
}

fn proxy_mode(options: &[&str]) -> anyhow::Result<ProxyMode> {
    let args = CliArgs::parse_from(["giga_grabber", URL].iter().chain(options));
    merge_config_with_args(&args).map(|config| config.proxy_mode)
}

#[test]
fn proxies_are_used_unless_the_mode_says_otherwise() {
    let first = ["--proxies", "http://10.0.0.1:3128"];
    let second = ["--proxies", "socks5://10.0.0.2:1080"];

    assert_eq!(proxy_mode(&[]).unwrap(), ProxyMode::None);
    assert_eq!(proxy_mode(&first).unwrap(), ProxyMode::Single);
    assert_eq!(
        proxy_mode(&[first, second].concat()).unwrap(),
        ProxyMode::Random
    );
    assert_eq!(
        proxy_mode(&[&["--proxy-mode", "single"][..], &first, &second].concat()).unwrap(),
        ProxyMode::Single
    );
    let error = proxy_mode(&[&["--proxy-mode", "none"][..], &first].concat()).unwrap_err();
    assert!(error.to_string().contains("--proxy-mode none"), "{error}");
    assert!(proxy_mode(&["--proxy-mode", "random"]).is_err());
}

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
