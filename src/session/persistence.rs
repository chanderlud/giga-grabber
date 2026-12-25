use crate::worker::naming::is_contained;
use serde::{Deserialize, Serialize};
use std::fmt::Display;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) const SESSION_FILE: &str = "download-session.json";
const FORMAT_VERSION: u32 = 1;

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub(crate) enum Error {
    Io(io::Error),
    Json(serde_json::Error),
    UnsupportedVersion(u32),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "IO error: {error}"),
            Self::Json(error) => write!(f, "JSON error: {error}"),
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported download-session version: {version}")
            }
        }
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DownloadSessionRecord {
    pub(crate) source_url: String,
    pub(crate) node_handle: String,
    /// Download folder. Missing in records written before 1.5, which always
    /// used the default one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) output_root: Option<PathBuf>,
    /// Folder inside the download folder.
    pub(crate) destination_dir: PathBuf,
    /// Name on disk. Missing in records written before 1.4.4.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) file_name: Option<String>,
    pub(crate) expected_size: u64,
    /// Set when the download ended and waits for the user to retry or dismiss it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) stopped: Option<StopReason>,
}

/// Why a download ended without a usable file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StopReason {
    Failed(String),
    /// Holds the path of the data that does not match MEGA's checksum.
    Unverified(PathBuf),
}

impl DownloadSessionRecord {
    /// Whether this record saves its file inside the download folder.
    pub(crate) fn is_contained(&self) -> bool {
        let has_safe_name = self.file_name.as_deref().is_none_or(|name| {
            let path = Path::new(name);
            is_contained(path) && path.components().count() == 1
        });
        has_safe_name && is_contained(&self.destination_dir)
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct SessionFile {
    version: u32,
    records: Vec<DownloadSessionRecord>,
}

#[derive(Serialize)]
struct SessionFileRef<'a> {
    version: u32,
    records: &'a [DownloadSessionRecord],
}

/// Claims the session file for this copy of the app until the returned file is
/// closed. Saving replaces the session file, so the lock is on a file beside it.
pub(crate) fn lock(path: &Path) -> std::result::Result<File, TryLockError> {
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))
        .map_err(TryLockError::Error)?;
    lock.try_lock()?;
    Ok(lock)
}

/// Replaces the saved session, or removes the file when nothing is left to save.
pub(crate) fn store(path: &Path, records: &[DownloadSessionRecord]) -> Result<()> {
    if records.is_empty() {
        remove_from(path)
    } else {
        save_to(path, records)
    }
}

pub(crate) fn load_from(path: &Path) -> Result<Vec<DownloadSessionRecord>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };

    let parsed = serde_json::from_reader::<_, SessionFile>(file).and_then(|file| {
        if file.version != FORMAT_VERSION {
            return Err(serde_json::Error::io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported version {}", file.version),
            )));
        }
        Ok(file.records)
    });

    match parsed {
        Ok(records) => Ok(records),
        Err(error) => {
            if let Some(version) = extract_version(path) {
                return Err(Error::UnsupportedVersion(version));
            }
            Err(error.into())
        }
    }
}

/// Moves a session file that cannot be loaded out of the way, so that saving
/// does not replace it. Returns its new path.
pub(crate) fn set_aside(path: &Path) -> io::Result<PathBuf> {
    let backup = backup_path(path);
    fs::rename(path, &backup)?;
    Ok(backup)
}

fn extract_version(path: &Path) -> Option<u32> {
    let file = File::open(path).ok()?;
    let value: serde_json::Value = serde_json::from_reader(file).ok()?;
    let version = value.get("version")?.as_u64()?;
    u32::try_from(version)
        .ok()
        .filter(|version| *version != FORMAT_VERSION)
}

pub(crate) fn save_to(path: &Path, records: &[DownloadSessionRecord]) -> Result<()> {
    let contents = serde_json::to_vec_pretty(&SessionFileRef {
        version: FORMAT_VERSION,
        records,
    })?;
    let temporary_path = temporary_path(path);
    // A crash can leave this file behind.
    remove_from(&temporary_path)?;
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;

            options.mode(0o600);
        }
        let mut file = options.open(&temporary_path)?;
        file.write_all(&contents)?;
        #[cfg(unix)]
        if let Ok(metadata) = fs::metadata(path) {
            file.set_permissions(metadata.permissions())?;
        }
        file.sync_all()?;
        // Windows cannot replace a file with one that is still open.
        drop(file);
        replace_file(&temporary_path, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary_path);
    }
    result
}

#[cfg(not(windows))]
fn replace_file(temporary_path: &Path, path: &Path) -> io::Result<()> {
    fs::rename(temporary_path, path)
}

#[cfg(windows)]
fn replace_file(temporary_path: &Path, path: &Path) -> io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    const REPLACEFILE_WRITE_THROUGH: u32 = 0x00000001;
    const MOVEFILE_REPLACE_EXISTING: u32 = 0x00000001;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x00000008;

    #[link(name = "Kernel32")]
    unsafe extern "system" {
        fn ReplaceFileW(
            replaced_file_name: *const u16,
            replacement_file_name: *const u16,
            backup_file_name: *const u16,
            replace_flags: u32,
            exclude: *mut c_void,
            reserved: *mut c_void,
        ) -> i32;
        fn MoveFileExW(
            existing_file_name: *const u16,
            new_file_name: *const u16,
            flags: u32,
        ) -> i32;
    }

    let target_exists = path.try_exists()?;
    let temporary_path: Vec<u16> = temporary_path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let replaced = if target_exists {
        unsafe {
            ReplaceFileW(
                path.as_ptr(),
                temporary_path.as_ptr(),
                ptr::null(),
                REPLACEFILE_WRITE_THROUGH,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        }
    } else {
        unsafe {
            MoveFileExW(
                temporary_path.as_ptr(),
                path.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        }
    };

    if replaced == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub(crate) fn remove_from(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn temporary_path(path: &Path) -> PathBuf {
    path.with_file_name(format!(
        ".{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("session")
    ))
}

fn backup_path(path: &Path) -> PathBuf {
    path.with_file_name(format!(
        "{}.backup.{}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("session"),
        timestamp_nanos()
    ))
}

fn timestamp_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn record() -> DownloadSessionRecord {
        DownloadSessionRecord {
            source_url: "https://mega.nz/file/example#key".to_string(),
            node_handle: "node-handle".to_string(),
            output_root: Some(PathBuf::from("/media/archive")),
            destination_dir: PathBuf::from("downloads/2026"),
            file_name: Some("report (1).pdf".to_string()),
            expected_size: 42,
            stopped: Some(StopReason::Failed("connection reset".to_string())),
        }
    }

    #[test]
    fn records_written_by_1_4_3_still_load() {
        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join(SESSION_FILE);
        std::fs::write(
            &path,
            r#"{"version":1,"records":[{"source_url":"https://mega.nz/file/example#key","node_handle":"node-handle","destination_dir":"downloads/2026","expected_size":42}]}"#,
        )
        .expect("write 1.4.3 session");

        let expected = DownloadSessionRecord {
            output_root: None,
            stopped: None,
            file_name: None,
            ..record()
        };
        assert_eq!(load_from(&path).expect("load session"), [expected]);
    }

    #[test]
    fn records_outside_the_download_folder_are_recognized() {
        assert!(record().is_contained());
        for (folder, file_name) in [
            ("../../.config/autostart", None),
            ("/etc", None),
            ("Courses", Some("../job.desktop")),
            ("Courses", Some("nested/file.txt")),
            ("Courses", Some("")),
        ] {
            let record = DownloadSessionRecord {
                destination_dir: PathBuf::from(folder),
                file_name: file_name.map(str::to_string),
                ..record()
            };
            assert!(!record.is_contained(), "{folder} {file_name:?}");
        }
    }

    #[test]
    fn save_and_load_round_trip_only_safe_fields() {
        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join(SESSION_FILE);
        let records = vec![record()];

        save_to(&path, &records).expect("save session");

        assert_eq!(load_from(&path).expect("load session"), records);
        let json = std::fs::read_to_string(path).expect("read session");
        assert!(json.contains("\"version\": 1"));
        assert!(!json.contains("progress"));
        assert!(!json.contains("crypto"));
    }

    #[cfg(unix)]
    #[test]
    fn newly_created_session_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join(SESSION_FILE);

        save_to(&path, &[record()]).expect("save session");

        assert_eq!(
            std::fs::metadata(path)
                .expect("session metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[test]
    fn saving_replaces_an_existing_session_file() {
        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join(SESSION_FILE);
        let leftover = temporary_path(&path);
        std::fs::write(&leftover, "{ \"version\": 1, \"rec").expect("write leftover of a crash");
        let mut replacement = record();
        replacement.node_handle = "replacement-node-handle".to_string();
        replacement.destination_dir = PathBuf::from("downloads/restored");

        save_to(&path, &[record()]).expect("save initial session");
        save_to(&path, &[replacement.clone()]).expect("replace existing session");

        assert_eq!(
            load_from(&path).expect("load replacement session"),
            vec![replacement]
        );
        assert_eq!(
            std::fs::read_dir(temp.path())
                .expect("read session directory")
                .count(),
            1,
            "successful replacement must not leave temporary files"
        );
    }

    #[cfg(unix)]
    #[test]
    fn saving_and_locking_never_write_through_a_symlink() {
        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join(SESSION_FILE);
        let target = temp.path().join("notes.txt");
        std::fs::write(&target, "shopping list").expect("write target");
        for link in [temporary_path(&path), path.with_extension("lock")] {
            std::os::unix::fs::symlink(&target, link).expect("create symlink");
        }

        let _lock = lock(&path).expect("lock session");
        save_to(&path, &[record()]).expect("save session");

        assert_eq!(std::fs::read_to_string(&target).unwrap(), "shopping list");
        assert_eq!(load_from(&path).expect("load session"), [record()]);
    }

    #[test]
    fn missing_session_loads_empty_and_remove_is_idempotent() {
        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join(SESSION_FILE);

        assert!(load_from(&path).expect("load missing session").is_empty());
        remove_from(&path).expect("remove missing session");
    }

    #[test]
    fn a_damaged_session_is_reported_and_can_be_set_aside() {
        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join(SESSION_FILE);
        std::fs::write(&path, b"not json").expect("write corrupt session");

        assert!(matches!(load_from(&path), Err(Error::Json(_))));
        let backup = set_aside(&path).expect("set aside");

        assert_eq!(std::fs::read(backup).expect("read backup"), b"not json");
        assert!(load_from(&path).expect("load missing session").is_empty());
    }

    #[test]
    fn an_unknown_version_is_reported_and_left_in_place() {
        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join(SESSION_FILE);
        let contents = r#"{"version":99,"records":[]}"#;
        std::fs::write(&path, contents).expect("write unknown version");

        assert!(matches!(
            load_from(&path),
            Err(Error::UnsupportedVersion(99))
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
    }
}
