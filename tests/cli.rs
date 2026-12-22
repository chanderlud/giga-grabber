//! Runs the built program the way a script would.

use std::process::{Command, Output};

fn giga_grabber(arguments: &[&str]) -> Output {
    // The program writes its log to the working directory.
    let folder = tempfile::tempdir().expect("working directory");
    Command::new(env!("CARGO_BIN_EXE_giga_grabber"))
        .args(arguments)
        .current_dir(folder.path())
        .output()
        .expect("run giga_grabber")
}

#[test]
fn an_invalid_link_explains_itself_and_fails() {
    for (link, reason) in [
        ("https://mega.nz/file/QaUz1JqS", "missing #key in MEGA URL"),
        ("https://example.com/file/a#b", "unsupported MEGA URL"),
    ] {
        let output = giga_grabber(&[link]);
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains(reason), "{stderr}");
    }
}

#[test]
fn conflicting_proxy_options_fail_before_any_download() {
    let output = giga_grabber(&[
        "--proxy-mode",
        "none",
        "--proxies",
        "http://127.0.0.1:9",
        "https://mega.nz/file/QaUz1JqS#key",
    ]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("--proxy-mode none"), "{stderr}");
}
