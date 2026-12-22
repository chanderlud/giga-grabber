//! Follows names chosen by a share's owner through a session and onto disk.

use super::{SessionEvent, TransferSession};
use crate::config::Config;
use crate::mega_client::{Node, NodeKind};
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
    let mut nodes = HashMap::from([("root".to_string(), Node::test_folder("root", root_name))]);
    for (handle, name) in files {
        nodes.insert(handle.to_string(), Node::test_file(*handle, *name, 8));
    }
    build_file_tree(&nodes)
}

/// Creates downloads for every file, saved under `root` instead of ./downloads.
fn downloads_in(root: &Path, files: &[MegaFile]) -> Vec<Download> {
    files
        .iter()
        .flat_map(MegaFile::iter)
        .filter(|file| file.node.kind == NodeKind::File)
        .map(|file| {
            let mut download = Download::new(file);
            download.file_path = root.join(&download.file_path);
            download
        })
        .collect()
}

async fn run_to_completion(downloads: Vec<Download>) {
    let (sender, mut receiver) = channel(64);
    let mut session = TransferSession::new(HandleWriter, Config::default());
    session.set_runner_sender(sender);
    session.add_downloads(downloads).expect("queue downloads");
    timeout(Duration::from_secs(5), async {
        while session.has_live_transfers() {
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
}
