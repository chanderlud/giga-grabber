//! Which proxies a run uses.

use super::URL;
use crate::ProxyMode;
use crate::cli::{CliArgs, merge_config_with_args};
use clap::Parser;
use tempfile::TempDir;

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
