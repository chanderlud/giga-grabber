//! Proxy addresses and the lists they are read from, with one entry per line.
//! The CLI reads its lists of links in the same way.

use anyhow::{Context, Result, bail};
use std::io::{self, Read};
use url::Url;

/// A line that holds a value, with its position for error messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    pub(crate) number: usize,
    pub(crate) text: String,
}

/// Reads the lines that hold a value. Blank lines and lines that begin with
/// `#` are skipped. A `#` later in a line belongs to the value, as in MEGA links.
pub(crate) fn read_lines(mut source: impl Read) -> io::Result<Vec<Line>> {
    let mut contents = String::new();
    source.read_to_string(&mut contents)?;
    // Windows editors often start a file with a byte order mark.
    let contents = contents.trim_start_matches('\u{feff}');

    Ok(contents
        .lines()
        .map(str::trim)
        .enumerate()
        .filter(|(_, text)| !text.is_empty() && !text.starts_with('#'))
        .map(|(index, text)| Line {
            number: index + 1,
            text: text.to_string(),
        })
        .collect())
}

/// Reads a proxy such as "socks5://10.0.0.1:1080". An address without a scheme
/// is an HTTP proxy.
pub(crate) fn parse_proxy(text: &str) -> Result<Url> {
    let text = text.trim();
    let address = if text.contains("://") {
        text.to_string()
    } else {
        format!("http://{text}")
    };
    let proxy = Url::parse(&address).with_context(|| format!("Invalid proxy URL: {text}"))?;
    let is_supported = matches!(
        proxy.scheme(),
        "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h"
    );
    if !is_supported || !proxy.has_host() {
        bail!("Invalid proxy URL: {text}");
    }
    Ok(proxy)
}

/// Reads a list of proxies. Returns the usable ones and the lines that are not proxies.
pub(crate) fn read_proxies(source: impl Read) -> io::Result<(Vec<Url>, Vec<Line>)> {
    let mut proxies = Vec::new();
    let mut invalid = Vec::new();
    for line in read_lines(source)? {
        match parse_proxy(&line.text) {
            Ok(proxy) => proxies.push(proxy),
            Err(_) => invalid.push(line),
        }
    }
    Ok((proxies, invalid))
}

#[cfg(test)]
mod tests {
    use super::{parse_proxy, read_lines, read_proxies};

    #[test]
    fn lines_keep_their_position_and_everything_after_a_hash() {
        let contents = "\u{feff}# my links\r\n\r\nhttps://mega.nz/file/a#key\r\n  \r\n\tsecond  \n#third\nlast";
        let lines: Vec<_> = read_lines(contents.as_bytes())
            .expect("read lines")
            .into_iter()
            .map(|line| (line.number, line.text))
            .collect();
        assert_eq!(
            lines,
            [
                (3, "https://mega.nz/file/a#key".to_string()),
                (5, "second".to_string()),
                (7, "last".to_string()),
            ]
        );
    }

    #[test]
    fn files_that_are_not_text_are_an_error() {
        assert!(read_lines(&[0xff, 0xfe, 0x68, 0x00][..]).is_err());
    }

    #[test]
    fn proxies_default_to_http() {
        for (text, expected) in [
            ("1.2.3.4:1000", "http://1.2.3.4:1000/"),
            ("proxy.example.com:8080", "http://proxy.example.com:8080/"),
            (
                "user:secret@10.0.0.1:3128",
                "http://user:secret@10.0.0.1:3128/",
            ),
            ("https://10.0.0.1:3128", "https://10.0.0.1:3128/"),
            (" socks5h://10.0.0.1:1080 ", "socks5h://10.0.0.1:1080"),
        ] {
            assert_eq!(parse_proxy(text).expect(text).as_str(), expected);
        }
    }

    #[test]
    fn unusable_proxies_are_reported_by_line() {
        let list = "1.2.3.4:1000\n# backup\nftp://10.0.0.1\nsocks5://10.0.0.2:1080\n10.0.0.3:99999\nnot a proxy\n";
        let (proxies, invalid) = read_proxies(list.as_bytes()).expect("read proxies");
        assert_eq!(proxies.len(), 2);
        assert_eq!(proxies[1].as_str(), "socks5://10.0.0.2:1080");
        let numbers: Vec<_> = invalid.iter().map(|line| line.number).collect();
        assert_eq!(numbers, [3, 5, 6]);
    }
}
