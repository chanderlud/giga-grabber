//! Turns names chosen by whoever shared a link into names that are safe on disk.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};

/// Longest path component on every supported file system. Linux counts bytes,
/// while Windows and macOS count UTF-16 units.
const MAX_COMPONENT_LENGTH: usize = 255;
/// Room kept for a number such as " (12)" plus the longest working extension,
/// ".unverified".
const RESERVED_LENGTH: usize = 24;
const MAX_NAME_LENGTH: usize = MAX_COMPONENT_LENGTH - RESERVED_LENGTH;
/// Longer "extensions" are treated as part of the name when shortening.
const MAX_EXTENSION_LENGTH: usize = 32;
/// Endings of the files the app creates, replaces and deletes on its own.
const WORKING_EXTENSIONS: [&str; 2] = [".partial", ".unverified"];

const RESERVED_WINDOWS_NAMES: [&str; 30] = [
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM1", "COM2", "COM3", "COM4", "COM5",
    "COM6", "COM7", "COM8", "COM9", "COM¹", "COM²", "COM³", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5",
    "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Platform {
    Linux,
    MacOs,
    Windows,
}

const CURRENT_PLATFORM: Platform = if cfg!(windows) {
    Platform::Windows
} else if cfg!(target_os = "macos") {
    Platform::MacOs
} else {
    Platform::Linux
};

/// Converts one MEGA file or folder name into exactly one path component.
pub(crate) fn local_name(name: &str) -> String {
    local_name_for(name, CURRENT_PLATFORM)
}

/// Whether joining this path to a folder always stays inside that folder.
pub(crate) fn is_contained(path: &Path) -> bool {
    path.components()
        .all(|component| matches!(component, Component::Normal(_)))
}

/// Converts the names inside one folder and numbers the repeated ones. MEGA
/// allows any number of items with the same name in a folder. The first keeps
/// its name and later ones become "notes (1).txt", "notes (2).txt" and so on.
pub(crate) fn unique_local_names(names: &[&str]) -> Vec<String> {
    let local_names: Vec<String> = names.iter().map(|name| local_name(name)).collect();
    // A number is skipped when some other item already has that exact name.
    let original: HashSet<String> = local_names
        .iter()
        .map(|name| comparison_key(name))
        .collect();
    let mut used = HashSet::new();
    let mut last_number: HashMap<String, usize> = HashMap::new();

    local_names
        .into_iter()
        .map(|name| {
            let key = comparison_key(&name);
            if used.insert(key.clone()) {
                return name;
            }
            let number = last_number.entry(key).or_default();
            loop {
                *number += 1;
                let candidate = numbered(&name, *number);
                let candidate_key = comparison_key(&candidate);
                if !original.contains(&candidate_key) && used.insert(candidate_key) {
                    return candidate;
                }
            }
        })
        .collect()
}

/// Adds a number in front of the extension, as in "notes (1).txt".
pub(crate) fn numbered(name: &str, number: usize) -> String {
    let (stem, extension) = split_extension(name);
    format!("{stem} ({number}){extension}")
}

/// Two names or paths with the same key refer to the same item on disk.
pub(crate) fn comparison_key(path: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) {
        path.to_lowercase()
    } else {
        path.to_string()
    }
}

fn local_name_for(name: &str, platform: Platform) -> String {
    let replaced: String = name
        .chars()
        .map(|character| {
            if is_allowed(character, platform) {
                character
            } else {
                '_'
            }
        })
        .collect();
    let mut local = shorten(&replaced, platform);

    if platform == Platform::Windows {
        // Windows silently drops trailing dots and spaces, which would make
        // the saved name differ from the name checked here.
        local.truncate(local.trim_end_matches(['.', ' ']).len());
        if is_reserved_on_windows(&local) {
            local.insert(0, '_');
        }
    }

    if matches!(local.as_str(), "" | "." | "..") {
        return "_".to_string();
    }
    // Keeps a shared "a.wav.partial" apart from the working file of "a.wav".
    let (_, extension) = split_extension(&local);
    if WORKING_EXTENSIONS
        .iter()
        .any(|working| extension.eq_ignore_ascii_case(working))
    {
        local.push('_');
    }
    local
}

fn is_allowed(character: char, platform: Platform) -> bool {
    // Direction overrides can make "photo\u{202e}gpj.exe" look like "photoexe.jpg".
    let is_direction_override =
        matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    if character == '/' || character.is_control() || is_direction_override {
        return false;
    }
    platform != Platform::Windows
        || !matches!(character, '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*')
}

fn is_reserved_on_windows(name: &str) -> bool {
    // "NUL.txt" and "nul .txt" refer to the device as well.
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    RESERVED_WINDOWS_NAMES
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved))
}

/// Cuts a long name at a character boundary and keeps its extension.
fn shorten(name: &str, platform: Platform) -> String {
    if length(name, platform) <= MAX_NAME_LENGTH {
        return name.to_string();
    }

    let (stem, extension) = split_extension(name);
    let extension = if length(extension, platform) <= MAX_EXTENSION_LENGTH {
        extension
    } else {
        ""
    };
    let stem = if extension.is_empty() { name } else { stem };

    let mut remaining = MAX_NAME_LENGTH - length(extension, platform);
    let mut shortened = String::new();
    for character in stem.chars() {
        let character_length = match platform {
            Platform::Linux => character.len_utf8(),
            Platform::MacOs | Platform::Windows => character.len_utf16(),
        };
        if character_length > remaining {
            break;
        }
        remaining -= character_length;
        shortened.push(character);
    }
    shortened.push_str(extension);
    shortened
}

fn length(name: &str, platform: Platform) -> usize {
    match platform {
        Platform::Linux => name.len(),
        Platform::MacOs | Platform::Windows => name.encode_utf16().count(),
    }
}

/// Splits "notes.txt" into "notes" and ".txt". Names like ".profile" have no extension.
fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_NAME_LENGTH, Platform, comparison_key, is_contained, length, local_name_for, numbered,
        unique_local_names,
    };
    use std::path::Path;

    const ALL_PLATFORMS: [Platform; 3] = [Platform::Linux, Platform::MacOs, Platform::Windows];

    #[test]
    fn ordinary_names_are_unchanged() {
        for platform in ALL_PLATFORMS {
            for name in [
                "Lecture 01 – Introducción.mp4",
                "日本語の資料.pdf",
                "\u{200f}שלום.txt",
                ".profile",
                "archive.tar.gz",
                "..hidden",
            ] {
                assert_eq!(local_name_for(name, platform), name);
            }
        }
    }

    #[test]
    fn every_name_becomes_one_contained_component() {
        let hostile = [
            "",
            ".",
            "..",
            "/etc/cron.d/job",
            "../../.ssh/authorized_keys",
            "a/b",
            "nul\0byte",
            "/",
        ];
        for platform in ALL_PLATFORMS {
            for name in hostile {
                let local = local_name_for(name, platform);
                let path = Path::new(&local);
                assert!(is_contained(path), "{name:?} became {local:?}");
                assert_eq!(path.components().count(), 1, "{name:?} became {local:?}");
            }
        }
    }

    #[test]
    fn windows_rules_cover_drives_streams_devices_and_trailing_dots() {
        let cases = [
            (r"C:\Windows\evil.dll", "C__Windows_evil.dll"),
            ("report.txt:hidden", "report.txt_hidden"),
            ("Season 1: \"Pilot\"?", "Season 1_ _Pilot__"),
            ("tab\there", "tab_here"),
            ("CON", "_CON"),
            ("nul.txt", "_nul.txt"),
            ("com1 .log", "_com1 .log"),
            ("console.log", "console.log"),
            ("folder. . ", "folder"),
            ("... ", "_"),
        ];
        for (name, expected) in cases {
            assert_eq!(local_name_for(name, Platform::Windows), expected);
        }
    }

    #[test]
    fn unix_keeps_characters_that_only_windows_forbids() {
        let name = r"Q&A: part\1? .";
        assert_eq!(local_name_for(name, Platform::Linux), name);
    }

    #[test]
    fn invisible_characters_cannot_disguise_a_name() {
        for platform in ALL_PLATFORMS {
            assert_eq!(
                local_name_for("photo\u{202e}gpj.exe", platform),
                "photo_gpj.exe"
            );
            assert_eq!(
                local_name_for("two\nlines\u{1b}[2J.txt", platform),
                "two_lines_[2J.txt"
            );
        }
    }

    #[test]
    fn wide_characters_are_counted_the_way_the_file_system_does() {
        // 200 UTF-16 units, but 592 bytes.
        let name = format!("{}.mkv", "録".repeat(196));
        assert_eq!(local_name_for(&name, Platform::MacOs), name);
        assert_eq!(local_name_for(&name, Platform::Windows), name);
        assert!(local_name_for(&name, Platform::Linux).len() <= MAX_NAME_LENGTH);
    }

    #[test]
    fn working_extensions_are_reserved_for_the_app() {
        for platform in ALL_PLATFORMS {
            assert_eq!(
                local_name_for("take.wav.partial", platform),
                "take.wav.partial_"
            );
            assert_eq!(
                local_name_for("take.wav.UNVERIFIED", platform),
                "take.wav.UNVERIFIED_"
            );
            assert_eq!(local_name_for("partial", platform), "partial");
        }
    }

    #[test]
    fn long_names_are_cut_between_characters_and_keep_their_extension() {
        for platform in ALL_PLATFORMS {
            for letter in ["a", "é", "🎬"] {
                let name = format!("{}.mkv", letter.repeat(300));
                let local = local_name_for(&name, platform);
                assert!(local.ends_with(&format!("{letter}.mkv")), "{local:?}");
                assert!(length(&local, platform) <= MAX_NAME_LENGTH);
                assert!(length(&local, platform) > MAX_NAME_LENGTH - 4);
            }
        }
    }

    #[test]
    fn containment_rejects_absolute_and_parent_paths() {
        assert!(is_contained(Path::new("")));
        assert!(is_contained(Path::new("Courses/Rust")));
        assert!(!is_contained(Path::new("/tmp")));
        assert!(!is_contained(Path::new("Courses/../../..")));
    }

    #[test]
    fn duplicates_are_numbered_around_names_that_already_exist() {
        let names = ["notes.txt", "notes.txt", "notes (1).txt", "notes.txt"];
        assert_eq!(
            unique_local_names(&names),
            [
                "notes.txt",
                "notes (2).txt",
                "notes (1).txt",
                "notes (3).txt"
            ]
        );
    }

    #[test]
    fn names_that_become_equal_on_disk_are_numbered() {
        assert_eq!(
            unique_local_names(&["a/b", "a_b", ""]),
            ["a_b", "a_b (1)", "_"]
        );
    }

    #[test]
    fn numbers_go_before_the_extension() {
        assert_eq!(numbered("backup.tar.gz", 2), "backup.tar (2).gz");
        assert_eq!(numbered(".profile", 1), ".profile (1)");
        assert_eq!(numbered("README", 12), "README (12)");
    }

    #[test]
    fn case_matters_only_where_the_file_system_says_so() {
        let same = comparison_key("Report.PDF") == comparison_key("report.pdf");
        assert_eq!(same, cfg!(any(windows, target_os = "macos")));
    }
}
