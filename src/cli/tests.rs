use super::{
    CliArgs, LimitPolicy, RequestedLink, download_files, load_downloads, merge_config_with_args,
};
use crate::Download;
use crate::ProxyMode;
use crate::config::Config;
use crate::worker::tests::fake_driver::{DriverAction, FakeDriver};
use crate::worker::tests::make_download;
use crate::worker::tests::share_server::{ShareServer, link};
use clap::Parser;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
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

    let summary = download_files(driver, sequential(), downloads.to_vec(), LimitPolicy::Stop)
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
    let driver = driver(vec![
        DriverAction::Complete,
        DriverAction::OutOfBandwidth(None),
    ]);

    let summary = download_files(driver, sequential(), downloads.to_vec(), LimitPolicy::Stop)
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

    let summary = download_files(driver(vec![]), sequential(), downloads, LimitPolicy::Stop)
        .await
        .expect("run downloads");

    assert!(summary.succeeded());
    assert_eq!(summary.describe(), "1 downloaded");
}

#[test]
fn proxy_files_are_used_like_proxy_options() {
    let temp = TempDir::new().expect("temp dir");
    let list = temp.path().join("proxies.txt");
    let options = ["--proxy-file", list.to_str().unwrap()];

    // The list format from issue #24.
    std::fs::write(&list, "1.2.3.4:1000\n5.6.7.8:2000\n9.10.11.12:3000\n").unwrap();
    assert_eq!(proxy_mode(&options).unwrap(), ProxyMode::Random);
    std::fs::write(&list, "# only one\nsocks5://1.2.3.4:1000\n").unwrap();
    assert_eq!(proxy_mode(&options).unwrap(), ProxyMode::Single);
    assert_eq!(
        proxy_mode(&[&options[..], &["--proxies", "10.0.0.1:3128"]].concat()).unwrap(),
        ProxyMode::Random
    );

    std::fs::write(&list, "1.2.3.4:1000\nnot a proxy\n").unwrap();
    let error = proxy_mode(&options).unwrap_err().to_string();
    assert!(
        error.ends_with("proxies.txt line 2: Invalid proxy URL: not a proxy"),
        "{error}"
    );
    std::fs::write(&list, "# nothing here\n").unwrap();
    assert!(
        proxy_mode(&options).is_err(),
        "an empty list must not connect directly"
    );
    std::fs::remove_file(&list).unwrap();
    assert!(proxy_mode(&options).is_err());
}

#[test]
fn links_come_from_the_command_line_and_the_input_file_in_order() {
    let temp = TempDir::new().expect("temp dir");
    let list = temp.path().join("links.txt");
    std::fs::write(
        &list,
        "\u{feff}# albums\r\nhttps://mega.nz/file/b#key\r\n\r\nbroken\r\n",
    )
    .unwrap();
    let args = CliArgs::parse_from(["giga_grabber", URL, "-i", list.to_str().unwrap()]);

    let links = args.requested_links().expect("read links");

    let texts: Vec<_> = links.iter().map(|link| link.text.as_str()).collect();
    assert_eq!(texts, [URL, "https://mega.nz/file/b#key", "broken"]);
    assert_eq!(links[0].source, URL);
    assert!(
        links[2].source.ends_with("links.txt line 4"),
        "{}",
        links[2].source
    );
}

#[test]
fn a_link_or_an_input_file_is_required() {
    assert!(CliArgs::try_parse_from(["giga_grabber"]).is_err());
    assert!(CliArgs::try_parse_from(["giga_grabber", URL, URL]).is_ok());
    assert!(CliArgs::try_parse_from(["giga_grabber", "--input-file", "-"]).is_ok());
}

async fn course_server() -> ShareServer {
    ShareServer::start(&[
        ("root", "outside", "Course", None),
        ("week1", "root", "Week 1", None),
        ("week1b", "root", "Week 1", None),
        ("slides", "week1", "slides.pdf", Some("first slides")),
        ("slides2", "week1b", "slides.pdf", Some("second slides")),
        ("extra", "week1b", "Extra", None),
        ("notes", "extra", "notes.txt", Some("extra notes")),
    ])
    .await
}

fn requested(links: &[String]) -> Vec<RequestedLink> {
    links
        .iter()
        .map(|link| RequestedLink {
            text: link.clone(),
            source: link.clone(),
        })
        .collect()
}

fn paths(downloads: &[Download]) -> Vec<(PathBuf, &str)> {
    let mut paths: Vec<_> = downloads
        .iter()
        .map(|download| {
            let path = download.file_path.join(&download.file_name);
            (path, download.node.handle.as_str())
        })
        .collect();
    paths.sort();
    paths
}

#[tokio::test]
async fn a_link_to_an_item_loads_only_that_item_at_the_top_level() {
    let server = course_server().await;
    let client = server.client();

    // The second "Week 1" keeps the number it has in the whole share.
    for (selected, expected) in [
        (
            "/folder/week1b",
            vec![
                ("Week 1 (1)/Extra/notes.txt", "notes"),
                ("Week 1 (1)/slides.pdf", "slides2"),
            ],
        ),
        (
            "/folder/week1b/folder/extra",
            vec![("Extra/notes.txt", "notes")],
        ),
        ("/file/slides2", vec![("slides.pdf", "slides2")]),
    ] {
        let (downloads, failed) = load_downloads(
            &client,
            &requested(&[link(selected)]),
            Path::new("downloads"),
        )
        .await;
        assert_eq!(failed, 0);
        let mut expected: Vec<_> = expected
            .into_iter()
            .map(|(path, handle)| (PathBuf::from(path), handle))
            .collect();
        expected.sort();
        assert_eq!(paths(&downloads), expected, "{selected}");
    }
}

#[tokio::test]
async fn a_batch_continues_past_bad_links_and_lists_shared_files_once() {
    let server = course_server().await;
    let links = [
        "not a link".to_string(),
        link("/file/slides"),
        link("/file/missing"),
        link(""),
    ];

    let (downloads, failed) =
        load_downloads(&server.client(), &requested(&links), Path::new("downloads")).await;

    assert_eq!(failed, 2);
    let handles: Vec<_> = paths(&downloads)
        .into_iter()
        .map(|(_, handle)| handle)
        .collect();
    assert_eq!(handles.len(), 3, "{handles:?}");
    // The first link that names a file decides where it is saved.
    assert_eq!(downloads[0].file_path, Path::new(""));
    assert_eq!(downloads[0].node.handle, "slides");
}

#[tokio::test]
async fn an_item_inside_a_share_downloads_and_verifies() {
    let temp = TempDir::new().expect("temp dir");
    let server = course_server().await;
    let client = server.client();
    let links = requested(&[link("/file/slides2"), link("/file/notes")]);
    let (downloads, _) = load_downloads(&client, &links, temp.path()).await;

    let summary = download_files(client, sequential(), downloads, LimitPolicy::Stop)
        .await
        .expect("run downloads");

    assert_eq!(summary.describe(), "2 downloaded");
    let read = |name: &str| std::fs::read_to_string(temp.path().join(name)).unwrap();
    assert_eq!(read("slides.pdf"), "second slides");
    assert_eq!(read("notes.txt"), "extra notes");
}

#[tokio::test]
async fn a_run_that_waits_for_the_limit_finishes_every_file() {
    let temp = TempDir::new().expect("temp dir");
    let downloads = ["disc-1.iso", "disc-2.iso", "disc-3.iso"]
        .map(|name| make_download(name, 4, temp.path().to_path_buf()));
    let three_hours = Some(Duration::from_secs(3 * 60 * 60));
    let driver = driver(vec![
        DriverAction::Complete,
        DriverAction::OutOfBandwidth(three_hours),
    ]);
    // The first check of the clock already finds the limit in the past.
    let tomorrow = || SystemTime::now() + Duration::from_secs(24 * 60 * 60);

    let summary = download_files(
        driver.clone(),
        sequential(),
        downloads.to_vec(),
        LimitPolicy::Wait(tomorrow),
    )
    .await
    .expect("run downloads");

    assert!(summary.succeeded());
    assert_eq!(summary.describe(), "3 downloaded");
    assert_eq!(
        driver.call_count(),
        4,
        "only the limited file is tried twice"
    );
}
