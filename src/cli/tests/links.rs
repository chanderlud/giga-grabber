//! Which links a run downloads and where their files go.

use super::{URL, sequential};
use crate::Download;
use crate::cli::{CliArgs, LimitPolicy, RequestedLink, download_files, load_downloads};
use crate::worker::tests::share_server::{ShareServer, link};
use clap::Parser;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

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
