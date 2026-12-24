//! Version 1.5.0 and earlier kept the config and the saved session in the folder
//! the app was started in. This brings them into the data folder.

use crate::config::{CONFIG_FILE, Config, DEFAULT_DOWNLOAD_DIR, Error};
use crate::session_persistence::{self, SESSION_FILE};
use log::warn;
use std::io::ErrorKind;
use std::path::Path;

/// Imports the files in `launch_dir` and returns the config with a message about
/// anything that went wrong. Returns None when there is no config to import.
pub(crate) fn import(launch_dir: &Path, data_dir: &Path) -> Option<(Config, Option<String>)> {
    let old_config = launch_dir.join(CONFIG_FILE);
    let mut config = match Config::load(&old_config) {
        Ok(config) => config,
        Err(Error::Io(error)) if error.kind() == ErrorKind::NotFound => return None,
        Err(error) => {
            // It may belong to another program, so it stays as it is.
            warn!("Did not import {}: {error}", old_config.display());
            return None;
        }
    };
    // Existing users keep the folder their downloads already go to.
    let download_dir = config
        .download_dir
        .as_deref()
        .unwrap_or(Path::new(DEFAULT_DOWNLOAD_DIR));
    config.download_dir = Some(launch_dir.join(download_dir));

    let old_session = launch_dir.join(SESSION_FILE);
    let mut problem = None;
    if config.persist_download_sessions {
        match session_persistence::load_from(&old_session) {
            Ok(mut records) if !records.is_empty() => {
                for record in &mut records {
                    let output_root = record
                        .output_root
                        .as_deref()
                        .unwrap_or(Path::new(DEFAULT_DOWNLOAD_DIR));
                    record.output_root = Some(launch_dir.join(output_root));
                }
                if let Err(error) =
                    session_persistence::store(&data_dir.join(SESSION_FILE), &records)
                {
                    // Without a saved config, the next launch tries again.
                    return Some((config, Some(format!("Failed to import downloads: {error}"))));
                }
            }
            Ok(_) => (),
            Err(error) => {
                problem = Some(format!(
                    "Failed to import downloads from {}: {error}",
                    old_session.display()
                ));
            }
        }
    }

    // The config goes last because its presence marks the import as done.
    if let Err(error) = config.save(&data_dir.join(CONFIG_FILE)) {
        return Some((config, Some(format!("Failed to import settings: {error}"))));
    }
    // The old session holds links with their keys. Nothing would remove it later,
    // even when the user turns saved downloads off.
    if problem.is_none()
        && let Err(error) = session_persistence::remove_from(&old_session)
    {
        warn!("Failed to remove {}: {error}", old_session.display());
    }
    Some((config, problem))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_folders::default_download_dir;
    use crate::session_persistence::DownloadSessionRecord;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::TempDir;

    /// config.json as written by Giga Grabber 1.4.3.
    const OLD_CONFIG: &str = r#"{
        "theme": "Dracula",
        "check_for_updates": false,
        "persist_download_sessions": true,
        "max_workers": 4,
        "concurrency_budget": 25,
        "max_retries": 5,
        "timeout": { "secs": 20, "nanos": 0 },
        "max_retry_delay": { "secs": 30, "nanos": 0 },
        "min_retry_delay": { "secs": 10, "nanos": 0 },
        "proxy_mode": "None",
        "proxies": []
    }"#;

    fn record(handle: &str, output_root: Option<PathBuf>) -> DownloadSessionRecord {
        DownloadSessionRecord {
            source_url: format!("https://mega.nz/file/{handle}#key"),
            node_handle: handle.to_string(),
            output_root,
            destination_dir: PathBuf::from("Live/2026 — Köln"),
            file_name: Some("intro (1).flac".to_string()),
            expected_size: 2_097_152,
            stopped: None,
        }
    }

    #[test]
    fn existing_users_keep_their_settings_downloads_and_folder() {
        let launch = TempDir::new().expect("launch folder");
        let data = TempDir::new().expect("data folder");
        let archive = data.path().join("archive");
        fs::write(launch.path().join(CONFIG_FILE), OLD_CONFIG).unwrap();
        let old_session = launch.path().join(SESSION_FILE);
        let records = [
            record("from-1-4", None),
            record("from-1-5", Some(PathBuf::from("downloads"))),
            record("chosen", Some(archive.clone())),
        ];
        session_persistence::store(&old_session, &records).unwrap();

        let (config, problem) = Config::new(data.path(), launch.path());

        let old_downloads = launch.path().join("downloads");
        assert_eq!(problem, None);
        assert_eq!(config.theme, "Dracula");
        assert_eq!(config.download_dir(), old_downloads);
        let imported = session_persistence::load_from(&data.path().join(SESSION_FILE)).unwrap();
        assert_eq!(
            imported,
            [
                record("from-1-4", Some(old_downloads.clone())),
                record("from-1-5", Some(old_downloads.clone())),
                record("chosen", Some(archive)),
            ]
        );
        assert!(!old_session.exists());

        // Later launches use the data folder, wherever they start.
        let elsewhere = TempDir::new().expect("another folder");
        let (config, _) = Config::new(data.path(), elsewhere.path());
        assert_eq!(config.max_workers, 4);
        assert_eq!(config.download_dir(), old_downloads);
    }

    #[test]
    fn a_config_from_another_program_is_left_alone() {
        let launch = TempDir::new().expect("launch folder");
        let data = TempDir::new().expect("data folder");
        let foreign = r#"{ "editor": "vim", "plugins": ["rust.vim"] }"#;
        fs::write(launch.path().join(CONFIG_FILE), foreign).unwrap();

        let (config, problem) = Config::new(data.path(), launch.path());

        assert_eq!(problem, None);
        assert_eq!(config.download_dir(), default_download_dir());
        assert!(data.path().join(CONFIG_FILE).exists());
        let left: Vec<_> = fs::read_dir(launch.path()).unwrap().collect();
        assert_eq!(left.len(), 1, "{left:?}");
        assert_eq!(
            fs::read_to_string(launch.path().join(CONFIG_FILE)).unwrap(),
            foreign
        );
    }

    #[test]
    fn an_import_that_cannot_be_saved_runs_again_on_the_next_launch() {
        let launch = TempDir::new().expect("launch folder");
        let parent = TempDir::new().expect("parent of the data folder");
        let data = parent.path().join("giga-grabber");
        let old_session = launch.path().join(SESSION_FILE);
        fs::write(launch.path().join(CONFIG_FILE), OLD_CONFIG).unwrap();
        session_persistence::store(&old_session, &[record("saved", None)]).unwrap();

        // The data folder does not exist, so nothing can be written to it.
        let (config, problem) = Config::new(&data, launch.path());
        assert_eq!(config.theme, "Dracula");
        assert!(problem.is_some());
        assert!(old_session.exists());

        fs::create_dir(&data).unwrap();
        let (config, problem) = Config::new(&data, launch.path());
        assert_eq!(config.theme, "Dracula");
        assert_eq!(problem, None);
        let imported = session_persistence::load_from(&data.join(SESSION_FILE)).unwrap();
        assert_eq!(imported.len(), 1);
        assert!(!old_session.exists());
    }

    #[test]
    fn unreadable_saved_downloads_are_reported_and_kept() {
        let launch = TempDir::new().expect("launch folder");
        let data = TempDir::new().expect("data folder");
        let old_session = launch.path().join(SESSION_FILE);
        fs::write(launch.path().join(CONFIG_FILE), OLD_CONFIG).unwrap();
        fs::write(&old_session, r#"{ "version": 1, "records": ["#).unwrap();

        let (config, problem) = Config::new(data.path(), launch.path());

        assert_eq!(config.theme, "Dracula");
        assert!(problem.unwrap().contains(SESSION_FILE));
        assert!(old_session.exists());
        assert!(data.path().join(CONFIG_FILE).exists());
    }
}
