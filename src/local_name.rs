//! Turns names chosen by whoever shared a link into names that are safe on disk.

use std::path::{Component, Path};

/// Longest path component on every supported file system. Unix counts bytes
/// and Windows counts UTF-16 units.
const MAX_COMPONENT_LENGTH: usize = 255;
/// Room kept for a number such as " (12)" plus the longest working extension,
/// ".unverified".
const RESERVED_LENGTH: usize = 24;
const MAX_NAME_LENGTH: usize = MAX_COMPONENT_LENGTH - RESERVED_LENGTH;
/// Longer "extensions" are treated as part of the name when shortening.
const MAX_EXTENSION_LENGTH: usize = 32;

const RESERVED_WINDOWS_NAMES: [&str; 30] = [
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM1", "COM2", "COM3", "COM4", "COM5",
    "COM6", "COM7", "COM8", "COM9", "COM¹", "COM²", "COM³", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5",
    "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Platform {
    Unix,
    Windows,
}

const CURRENT_PLATFORM: Platform = if cfg!(windows) {
    Platform::Windows
} else {
    Platform::Unix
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
    local
}

fn is_allowed(character: char, platform: Platform) -> bool {
    match platform {
        Platform::Unix => !matches!(character, '/' | '\0'),
        Platform::Windows => {
            !character.is_control()
                && !matches!(
                    character,
                    '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*'
                )
        }
    }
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
            Platform::Unix => character.len_utf8(),
            Platform::Windows => character.len_utf16(),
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
        Platform::Unix => name.len(),
        Platform::Windows => name.encode_utf16().count(),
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
    use super::{MAX_NAME_LENGTH, Platform, is_contained, length, local_name_for};
    use std::path::Path;

    #[test]
    fn ordinary_names_are_unchanged() {
        for platform in [Platform::Unix, Platform::Windows] {
            for name in [
                "Lecture 01 – Introducción.mp4",
                "日本語の資料.pdf",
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
        for platform in [Platform::Unix, Platform::Windows] {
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
        assert_eq!(local_name_for(name, Platform::Unix), name);
    }

    #[test]
    fn long_names_are_cut_between_characters_and_keep_their_extension() {
        for platform in [Platform::Unix, Platform::Windows] {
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
}
