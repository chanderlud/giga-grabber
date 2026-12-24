#[cfg(feature = "gui")]
use crate::app::build_app;
use crate::app_folders::data_dir;
use crate::cli::CliArgs;
use crate::local_name::{local_name, unique_local_names};
use crate::mega_client::{MegaClient, Node, NodeKind};
use crate::public_link::PublicLink;
use anyhow::Context;
use clap::Parser;
use log::LevelFilter;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
#[cfg(feature = "gui")]
use std::env;
use std::fmt::Display;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::task::JoinHandle;

#[cfg(feature = "gui")]
mod app;
mod app_folders;
mod cli;
mod config;
mod input_files;
#[cfg(feature = "gui")]
mod launch_folder_import;
mod local_name;
mod public_link;
mod session;
mod session_persistence;
#[cfg(feature = "gui")]
mod update_check;
mod worker;

/// A log larger than this is set aside when the program starts.
const MAX_LOG_SIZE: u64 = 5 * 1024 * 1024;

type WorkerHandle = JoinHandle<anyhow::Result<()>>;
pub(crate) use session::*;
pub(crate) use worker::*;

#[derive(Debug, PartialEq, Copy, Clone, Serialize, Deserialize, Eq, clap::ValueEnum)]
enum ProxyMode {
    /// No proxy
    None,
    /// Use a single proxy
    Single,
    /// Use a random proxy from the list
    Random,
}

impl ProxyMode {
    #[cfg(feature = "gui")]
    pub const ALL: [Self; 3] = [Self::None, Self::Single, Self::Random];
}

impl Display for ProxyMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            match self {
                Self::None => "No Proxy",
                Self::Single => "Single Proxy",
                Self::Random => "Proxy List",
            }
        )
    }
}

#[derive(Debug, Clone)]
struct MegaFile {
    node: Node,
    /// Folder that holds this item, relative to the download folder.
    file_path: PathBuf,
    /// Name on disk. The original name stays in `node.name` for display.
    file_name: String,
    children: Vec<Self>,
}

impl MegaFile {
    fn new(node: Node, file_path: PathBuf) -> Self {
        Self {
            file_name: local_name(&node.name),
            node,
            file_path,
            children: Vec::new(),
        }
    }

    fn with_file_name(mut self, file_name: String) -> Self {
        self.file_name = file_name;
        self
    }

    fn add_children(mut self, children: Vec<Self>) -> Self {
        self.children.extend(children);
        self
    }

    /// Saves this item directly in the download folder, without the folders
    /// that contain it in the share.
    fn at_top_level(self) -> Self {
        let parent = self.file_path.clone();
        self.relative_to(&parent)
    }

    fn relative_to(mut self, folder: &Path) -> Self {
        if let Ok(relative) = self.file_path.strip_prefix(folder) {
            self.file_path = relative.to_path_buf();
        }
        self.children = self
            .children
            .into_iter()
            .map(|child| child.relative_to(folder))
            .collect();
        self
    }

    fn iter(&self) -> FileIter<'_> {
        FileIter { stack: vec![self] }
    }

    fn without_handles(mut self, excluded_handles: &HashSet<String>) -> Option<Self> {
        self.children = self
            .children
            .into_iter()
            .filter_map(|child| child.without_handles(excluded_handles))
            .collect();

        if excluded_handles.contains(&self.node.handle) && self.children.is_empty() {
            return None;
        }

        Some(self)
    }
}

struct FileIter<'a> {
    stack: Vec<&'a MegaFile>,
}

impl<'a> Iterator for FileIter<'a> {
    type Item = &'a MegaFile;

    fn next(&mut self) -> Option<Self::Item> {
        let node = self.stack.pop()?;
        self.stack.extend(node.children.iter().rev());
        Some(node)
    }
}

/// Logs warnings and panics to the data folder. The program also works without a log.
fn start_logging() {
    let folder = data_dir();
    match open_log(&folder) {
        Ok(file) => {
            simple_logging::log_to(file, LevelFilter::Warn);
            log_panics::init();
        }
        Err(error) => eprintln!(
            "Warning: cannot write a log to {}: {error}",
            folder.display()
        ),
    }
}

/// Opens the log for appending, because every running copy of the program shares it.
fn open_log(folder: &Path) -> io::Result<File> {
    fs::create_dir_all(folder)?;
    let path = folder.join("giga-grabber.log");
    if fs::metadata(&path).is_ok_and(|log| log.len() > MAX_LOG_SIZE) {
        // Another copy may hold the log open. It is moved on a later start then.
        let _ = fs::rename(&path, folder.join("giga-grabber.old.log"));
    }
    OpenOptions::new().create(true).append(true).open(path)
}

/// main entry point which runs the Iced UI
#[cfg(feature = "gui")]
fn main() -> iced::Result {
    start_logging();

    let mut args = env::args();
    let _exe = args.next(); // skip program name
    let has_cli_args = args.len() > 0;

    if has_cli_args {
        // CLI mode: parse args with clap, then run downloads inside a Tokio runtime
        std::process::exit(cli::main(CliArgs::parse()))
    } else {
        // No CLI args → launch GUI
        build_app().run()
    }
}

#[cfg(not(feature = "gui"))]
fn main() {
    start_logging();

    // CLI-only build always runs in CLI mode
    std::process::exit(cli::main(CliArgs::parse()))
}

/// Loads the files a link points to. Each MegaFile is ready to become a Download.
async fn fetch_files(mega: &MegaClient, link: &PublicLink) -> anyhow::Result<Vec<MegaFile>> {
    // Names are assigned across the whole share first, so an item gets the same
    // name whether it is downloaded on its own or with everything around it.
    let files = build_file_tree(&mega.fetch_public_nodes(link).await?);
    let Some(handle) = link.selected() else {
        return Ok(files);
    };

    let selected = files
        .iter()
        .flat_map(MegaFile::iter)
        .find(|file| file.node.handle == handle)
        .with_context(|| format!("the shared folder has no item with ID {handle}"))?;
    Ok(vec![selected.clone().at_top_level()])
}

/// Build a tree of `MegaFile`s from a flat `HashMap` of nodes in O(n)
fn build_file_tree(nodes: &HashMap<String, Node>) -> Vec<MegaFile> {
    // Map: parent_handle -> children
    // Keys are &str pointing into the Node's `parent` String.
    let mut children_by_parent: HashMap<&str, Vec<&Node>> = HashMap::new();
    let mut roots: Vec<&Node> = Vec::new();

    for node in nodes.values() {
        if let Some(parent) = node.parent.as_deref() {
            children_by_parent.entry(parent).or_default().push(node);
        } else {
            // Parent is None → this is a root node
            roots.push(node);
        }
    }

    parse_folder(roots, PathBuf::new(), &children_by_parent)
}

/// Recursive function that builds the file structure using a precomputed
/// parent -> children index.
///
/// `path` is the directory that holds `nodes`.
fn parse_folder<'a>(
    mut nodes: Vec<&'a Node>,
    path: PathBuf,
    children_by_parent: &HashMap<&'a str, Vec<&'a Node>>,
) -> Vec<MegaFile> {
    // Oldest first, so an item keeps its name on disk when its owner later
    // adds another one with the same name.
    nodes.sort_by_key(|node| (node.created_at, &node.handle));
    let names: Vec<&str> = nodes.iter().map(|node| node.name.as_str()).collect();

    nodes
        .iter()
        .zip(unique_local_names(&names))
        .map(|(node, file_name)| {
            let children = match children_by_parent.get(node.handle.as_str()) {
                Some(children) if node.kind == NodeKind::Folder => {
                    parse_folder(children.clone(), path.join(&file_name), children_by_parent)
                }
                _ => Vec::new(),
            };
            MegaFile::new((*node).clone(), path.clone())
                .with_file_name(file_name)
                .add_children(children)
        })
        .collect()
}

/// Formats a wait in whole minutes, rounded up, such as "1 h 5 min"
fn format_wait(wait: Duration) -> String {
    let minutes = wait.as_secs().div_ceil(60).max(1);
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

/// Format a byte count into a human-readable string
fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{b} B")
    }
}

#[cfg(test)]
mod tests {
    use super::{MegaFile, format_wait};
    use crate::mega_client::tests::{file_node, folder_node};
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::time::Duration;

    #[test]
    fn waits_are_shown_in_whole_minutes() {
        for (seconds, expected) in [
            (0, "1 min"),
            (60, "1 min"),
            (61, "2 min"),
            (3_600, "1 h"),
            (3_841, "1 h 5 min"),
        ] {
            assert_eq!(format_wait(Duration::from_secs(seconds)), expected);
        }
    }

    #[test]
    fn test_without_handles_keeps_non_duplicate_descendants() {
        let root =
            MegaFile::new(folder_node("folder", "folder"), PathBuf::new()).add_children(vec![
                MegaFile::new(
                    file_node("duplicate", "duplicate.bin", 1),
                    PathBuf::from("folder"),
                ),
                MegaFile::new(file_node("fresh", "fresh.bin", 1), PathBuf::from("folder")),
            ]);

        let filtered = root
            .without_handles(&HashSet::from([String::from("duplicate")]))
            .expect("folder should still contain fresh files");

        let remaining_handles: Vec<_> = filtered
            .iter()
            .map(|file| file.node.handle.clone())
            .collect();
        assert_eq!(
            remaining_handles,
            vec!["folder".to_string(), "fresh".to_string()]
        );
    }
}
