//! Follows names chosen by a share's owner through a session and onto disk.

use crate::config::Config;
use crate::mega_client::tests::{file_node, folder_node};
use crate::mega_client::{Node, NodeKind};
use crate::session::{SessionEvent, TransferSession};
use crate::worker::tests::next_message;
use crate::worker::{Download, DownloadDriver};
use crate::{MegaFile, build_file_tree};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::mpsc::channel;
use tokio::time::timeout;

/// Stands in for MEGA's servers and writes each file's handle as its contents,
/// so a test can tell which file ended up at a path.
#[derive(Clone)]
struct HandleWriter;

impl DownloadDriver for HandleWriter {
    async fn download_file(&self, download: &Download, dest_path: &Path) -> anyhow::Result<bool> {
        tokio::fs::write(dest_path, &download.node.handle).await?;
        Ok(true)
    }
}

fn share(root_name: &str, files: &[(&str, &str)]) -> Vec<MegaFile> {
    let mut nodes = HashMap::from([("root".to_string(), folder_node("root", root_name))]);
    for (handle, name) in files {
        nodes.insert(handle.to_string(), file_node(*handle, *name, 8));
    }
    build_file_tree(&nodes)
}

/// Creates downloads for every file, saved under `root`.
fn downloads_in(root: &Path, files: &[MegaFile]) -> Vec<Download> {
    files
        .iter()
        .flat_map(MegaFile::iter)
        .filter(|file| file.node.kind == NodeKind::File)
        .map(|file| Download::new(file, root))
        .collect()
}

async fn run_to_completion(downloads: Vec<Download>) {
    let (sender, mut receiver) = channel(64);
    let mut session = TransferSession::new(HandleWriter, Config::default());
    session.set_runner_sender(sender);
    session.add_downloads(downloads).expect("queue downloads");
    timeout(Duration::from_secs(5), async {
        while !session.transfers.is_empty() {
            for event in session.handle_runner_message(next_message(&mut receiver).await) {
                if let SessionEvent::Error(error) = event {
                    panic!("unexpected download error: {error}");
                }
            }
        }
    })
    .await
    .expect("session did not drain");
    session.finish().await;
}

/// Every saved file as (path relative to `root`, handle), sorted by path.
fn saved_files(root: &Path) -> Vec<(PathBuf, String)> {
    let mut folders = vec![root.to_path_buf()];
    let mut files = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).expect("read folder") {
            let path = entry.expect("folder entry").path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let handle = std::fs::read_to_string(&path).expect("read saved file");
                files.push((path.strip_prefix(root).unwrap().to_path_buf(), handle));
            }
        }
    }
    files.sort();
    files
}

#[tokio::test]
async fn names_in_a_share_cannot_leave_the_download_folder() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().join("downloads");
    let absolute_target = temp.path().join("absolute.txt");
    let share = share(
        "../outside",
        &[
            ("absolute", absolute_target.to_str().unwrap()),
            ("parent", "../../parent.txt"),
            ("dots", ".."),
            ("empty", ""),
            ("unicode", "Año 2026 – résumé.txt"),
        ],
    );

    run_to_completion(downloads_in(&root, &share)).await;

    let outside: Vec<_> = std::fs::read_dir(temp.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(
        outside,
        ["downloads"],
        "something was saved outside the root"
    );
    let saved = saved_files(&root);
    assert!(saved.contains(&(
        PathBuf::from(".._outside").join("Año 2026 – résumé.txt"),
        "unicode".to_string()
    )));
    assert!(saved.contains(&(
        PathBuf::from(".._outside").join(".._.._parent.txt"),
        "parent".to_string()
    )));
    assert_eq!(saved.len(), 5, "every file must be saved: {saved:?}");
}

fn created(mut node: Node, parent: Option<&str>, created_at: i64) -> (String, Node) {
    node.parent = parent.map(str::to_string);
    node.created_at = Some(created_at);
    (node.handle.clone(), node)
}

#[tokio::test]
async fn files_and_folders_with_the_same_name_are_all_saved() {
    let nodes = HashMap::from([
        created(folder_node("root", "Course"), None, 1),
        created(file_node("newest", "notes.txt", 6), Some("root"), 30),
        created(file_node("oldest", "notes.txt", 6), Some("root"), 10),
        created(file_node("middle", "notes.txt", 6), Some("root"), 20),
        created(file_node("natural", "notes (1).txt", 7), Some("root"), 40),
        created(folder_node("week-a", "Week 1"), Some("root"), 50),
        created(folder_node("week-b", "Week 1"), Some("root"), 60),
        created(file_node("slides-a", "slides.pdf", 8), Some("week-a"), 51),
        created(file_node("slides-b", "slides.pdf", 8), Some("week-b"), 61),
    ]);
    let temp = TempDir::new().expect("temp dir");

    run_to_completion(downloads_in(temp.path(), &build_file_tree(&nodes))).await;

    let expected = [
        ("Course/Week 1 (1)/slides.pdf", "slides-b"),
        ("Course/Week 1/slides.pdf", "slides-a"),
        ("Course/notes (1).txt", "natural"),
        ("Course/notes (2).txt", "middle"),
        ("Course/notes (3).txt", "newest"),
        ("Course/notes.txt", "oldest"),
    ];
    let mut expected = expected.map(|(path, handle)| (PathBuf::from(path), handle.to_string()));
    expected.sort();
    assert_eq!(saved_files(temp.path()), expected);
}

#[tokio::test]
async fn shared_files_named_like_working_files_are_kept() {
    let share = share(
        "Session",
        &[
            ("audio", "take.wav"),
            ("partial", "take.wav.partial"),
            ("unverified", "take.wav.UNVERIFIED"),
        ],
    );
    let temp = TempDir::new().expect("temp dir");

    run_to_completion(downloads_in(temp.path(), &share)).await;

    assert_eq!(
        saved_files(&temp.path().join("Session")),
        [
            (PathBuf::from("take.wav"), "audio".to_string()),
            (
                PathBuf::from("take.wav.UNVERIFIED_"),
                "unverified".to_string()
            ),
            (PathBuf::from("take.wav.partial_"), "partial".to_string()),
        ]
    );
}

#[tokio::test]
async fn choosing_only_a_later_duplicate_keeps_its_number() {
    let share = share("Course", &[("a", "notes.txt"), ("b", "notes.txt")]);
    let temp = TempDir::new().expect("temp dir");
    let chosen = downloads_in(temp.path(), &share)
        .into_iter()
        .filter(|download| download.node.handle == "b")
        .collect();

    run_to_completion(chosen).await;
    run_to_completion(downloads_in(temp.path(), &share)).await;

    assert_eq!(
        saved_files(temp.path()),
        [
            (PathBuf::from("Course/notes (1).txt"), "b".to_string()),
            (PathBuf::from("Course/notes.txt"), "a".to_string()),
        ]
    );
}

#[tokio::test]
async fn the_same_file_name_from_two_links_is_saved_twice() {
    let temp = TempDir::new().expect("temp dir");
    let downloads = ["first-link", "second-link"].map(|handle| {
        let node = file_node(handle, "movie.mkv", 8);
        Download::new(
            &MegaFile::new(node, temp.path().to_path_buf()),
            Path::new("downloads"),
        )
    });

    run_to_completion(downloads.to_vec()).await;

    assert_eq!(
        saved_files(temp.path()),
        [
            (PathBuf::from("movie (1).mkv"), "second-link".to_string()),
            (PathBuf::from("movie.mkv"), "first-link".to_string()),
        ]
    );
}

#[tokio::test]
async fn a_file_named_like_a_folder_of_the_batch_is_numbered() {
    let temp = TempDir::new().expect("temp dir");
    let folder_share = share("Course", &[("notes", "notes.txt")]);
    let named_like_folder = MegaFile::new(file_node("file", "Course", 8), PathBuf::new());

    for file_comes_first in [false, true] {
        let root = temp.path().join(file_comes_first.to_string());
        let mut downloads = downloads_in(&root, &folder_share);
        downloads.extend(downloads_in(
            &root,
            std::slice::from_ref(&named_like_folder),
        ));
        if file_comes_first {
            downloads.reverse();
        }

        run_to_completion(downloads).await;

        assert_eq!(
            saved_files(&root),
            [
                (PathBuf::from("Course/notes.txt"), "notes".to_string()),
                (PathBuf::from("Course (1)"), "file".to_string()),
            ]
        );
    }
}

#[tokio::test]
async fn one_folder_written_in_two_ways_still_gives_two_names() {
    let temp = TempDir::new().expect("temp dir");
    let music = temp.path().join("music");
    std::fs::create_dir_all(temp.path().join("other")).expect("create folders");
    std::fs::create_dir(&music).expect("create folder");
    // This one does not exist yet, like the default folder on a first start.
    let missing = PathBuf::from("not-created-by-this-test");
    let pairs = [
        (music, temp.path().join("other/../music")),
        (
            missing.clone(),
            std::env::current_dir().unwrap().join(missing),
        ),
    ];

    for (first_root, second_root) in pairs {
        let (sender, _receiver) = channel(64);
        let mut session = TransferSession::new(HandleWriter, Config::default());
        session.set_runner_sender(sender);
        for (handle, root) in [("first", &first_root), ("second", &second_root)] {
            let file = MegaFile::new(file_node(handle, "movie.mkv", 8), PathBuf::new());
            let download = Download::new(&file, root);
            // Paused downloads keep their name without touching the disk.
            download.pause();
            session.add_downloads([download]).expect("queue");
        }

        assert_eq!(session.transfers["first"].file_name, "movie.mkv");
        assert_eq!(session.transfers["second"].file_name, "movie (1).mkv");
        session.abort_background();
    }
}
