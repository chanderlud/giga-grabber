//! Reads the public MEGA links that people share.

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use url::Url;

/// A public link to a file, a folder, or one item inside a shared folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PublicLink {
    /// Kept as MEGA wrote it. MEGA decides whether an ID exists.
    pub(crate) id: String,
    pub(crate) target: LinkTarget,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkTarget {
    File {
        key: [u8; 32],
    },
    Folder {
        key: [u8; 16],
        /// Handle of the file or folder the link points to inside the share.
        selected: Option<String>,
    },
}

impl PublicLink {
    /// Supported formats, with the older ones last:
    /// - https://mega.nz/file/ID#KEY
    /// - https://mega.nz/folder/ID#KEY
    /// - https://mega.nz/folder/ID#KEY/folder/HANDLE and .../file/HANDLE
    /// - https://mega.nz/#!ID!KEY
    /// - https://mega.nz/#F!ID!KEY
    /// - https://mega.nz/#F!ID!KEY!HANDLE and https://mega.nz/#F!ID!KEY?HANDLE
    pub(crate) fn parse(link: &str) -> Result<Self> {
        let link = link.trim();
        let url = Url::parse(link).with_context(|| format!("unsupported MEGA URL: {link}"))?;
        let host = url.host_str().unwrap_or_default();
        let is_mega = matches!(
            host.strip_prefix("www.").unwrap_or(host),
            "mega.nz" | "mega.co.nz"
        );
        if !is_mega || !matches!(url.scheme(), "http" | "https") {
            bail!("unsupported MEGA URL: {link}");
        }

        let fragment = url.fragment().unwrap_or_default();
        let mut path = url.path().trim_matches('/').split('/');
        match (path.next(), path.next(), path.next()) {
            (Some("file"), Some(id), None) => Self::file(id, fragment),
            (Some("folder"), Some(id), None) => {
                let (key, item) = fragment.split_once('/').unwrap_or((fragment, ""));
                Self::folder(id, key, selected_item(item)?)
            }
            (Some(""), None, None) => Self::parse_old_format(fragment),
            _ => bail!("invalid MEGA public URL format"),
        }
    }

    fn parse_old_format(fragment: &str) -> Result<Self> {
        if let Some(folder) = fragment.strip_prefix("F!") {
            let (id, rest) = folder.split_once('!').unwrap_or((folder, ""));
            let (key, selected) = match rest.split_once(['!', '?']) {
                Some((key, handle)) => (key, non_empty(handle)),
                None => (rest, None),
            };
            return Self::folder(id, key, selected);
        }
        if let Some(file) = fragment.strip_prefix('!') {
            let (id, key) = file.split_once('!').unwrap_or((file, ""));
            return Self::file(id, key);
        }
        if fragment.starts_with("P!") {
            bail!("password-protected MEGA links are not supported");
        }
        bail!("invalid MEGA public URL format");
    }

    fn file(id: &str, key: &str) -> Result<Self> {
        Ok(Self {
            id: non_empty(id).context("missing ID in MEGA URL")?,
            target: LinkTarget::File {
                key: decode_key(key)?,
            },
        })
    }

    fn folder(id: &str, key: &str, selected: Option<String>) -> Result<Self> {
        Ok(Self {
            id: non_empty(id).context("missing ID in MEGA URL")?,
            target: LinkTarget::Folder {
                key: decode_key(key)?,
                selected,
            },
        })
    }

    pub(crate) fn selected(&self) -> Option<&str> {
        match &self.target {
            LinkTarget::Folder { selected, .. } => selected.as_deref(),
            LinkTarget::File { .. } => None,
        }
    }
}

/// Reads "folder/HANDLE" or "file/HANDLE". When a link holds several pairs,
/// the last one is the item it points to.
fn selected_item(path: &str) -> Result<Option<String>> {
    let mut selected = None;
    let mut parts = path.trim_end_matches('/').split('/');
    while let Some(kind) = parts.next().filter(|kind| !kind.is_empty()) {
        selected = parts.next().and_then(non_empty);
        if !matches!(kind, "file" | "folder") || selected.is_none() {
            bail!("invalid path inside MEGA folder link: {path}");
        }
    }
    Ok(selected)
}

fn non_empty(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_string())
}

fn decode_key<const LENGTH: usize>(key: &str) -> Result<[u8; LENGTH]> {
    if key.is_empty() {
        bail!("missing #key in MEGA URL");
    }
    let decoded = URL_SAFE_NO_PAD
        .decode(key)
        .context("invalid base64 key in MEGA URL")?;
    <[u8; LENGTH]>::try_from(decoded.as_slice()).with_context(|| {
        format!(
            "unexpected key size {} in MEGA URL, expected {LENGTH} bytes",
            decoded.len()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{LinkTarget, PublicLink};

    // Public links from the tests of MEGA's own command line client.
    const FILE_KEY: &str = "qk9THHhxbakddRmt_tLR8OhInexzVCpPPG6M6feFfZg";
    const FOLDER_KEY: &str = "bSruKSPPubdCmm5harBJOQ";

    fn selected(link: &str) -> Option<String> {
        let link = PublicLink::parse(link).unwrap_or_else(|error| panic!("{link}: {error:#}"));
        assert_eq!(link.id, "YPV0nCKS");
        let LinkTarget::Folder { key, selected } = link.target else {
            panic!("expected a folder link");
        };
        assert_eq!(key[..4], [0x6d, 0x2a, 0xee, 0x29]);
        selected
    }

    #[test]
    fn file_links_parse_in_every_format() {
        let expected = PublicLink::parse(&format!("https://mega.nz/file/YfNngDKR#{FILE_KEY}"))
            .expect("current format");
        assert_eq!(expected.id, "YfNngDKR");
        assert_eq!(expected.selected(), None);
        for link in [
            format!("https://mega.nz/#!YfNngDKR!{FILE_KEY}"),
            format!("https://mega.co.nz/#!YfNngDKR!{FILE_KEY}"),
            format!("http://www.mega.nz/file/YfNngDKR#{FILE_KEY}"),
            format!("  https://mega.nz/file/YfNngDKR#{FILE_KEY}\r\n"),
        ] {
            assert_eq!(PublicLink::parse(&link).expect(&link), expected);
        }
    }

    #[test]
    fn folder_links_keep_the_item_they_point_to() {
        let current = format!("https://mega.nz/folder/YPV0nCKS#{FOLDER_KEY}");
        let old = format!("https://mega.nz/#F!YPV0nCKS!{FOLDER_KEY}");

        for link in [&current, &format!("{current}/"), &old, &format!("{old}!")] {
            assert_eq!(selected(link), None, "{link}");
        }
        for link in [
            format!("{current}/folder/8XEhXTwT"),
            format!("{current}/file/8XEhXTwT"),
            format!("{current}/folder/QTEWSLoY/folder/8XEhXTwT/"),
            format!("{old}!8XEhXTwT"),
            format!("{old}?8XEhXTwT"),
        ] {
            assert_eq!(selected(&link).as_deref(), Some("8XEhXTwT"), "{link}");
        }
    }

    #[test]
    fn ids_are_left_for_mega_to_judge() {
        let link = format!("https://mega.nz/file/a-b_c-d_#{FILE_KEY}");
        assert_eq!(PublicLink::parse(&link).expect("parse").id, "a-b_c-d_");
    }

    #[test]
    fn malformed_links_say_what_is_wrong() {
        let folder = format!("https://mega.nz/folder/YPV0nCKS#{FOLDER_KEY}");
        for (link, reason) in [
            ("", "unsupported MEGA URL"),
            ("not a link", "unsupported MEGA URL"),
            ("https://example.com/file/a#b", "unsupported MEGA URL"),
            (
                "https://mega.nz.example.com/file/a#b",
                "unsupported MEGA URL",
            ),
            ("ftp://mega.nz/file/a#b", "unsupported MEGA URL"),
            ("https://mega.nz/", "invalid MEGA public URL format"),
            (
                "https://mega.nz/collection/a#b",
                "invalid MEGA public URL format",
            ),
            (
                "https://mega.nz/file/#key",
                "invalid MEGA public URL format",
            ),
            ("https://mega.nz/file/YfNngDKR", "missing #key"),
            ("https://mega.nz/#!YfNngDKR", "missing #key"),
            ("https://mega.nz/#F!!key", "missing ID"),
            ("https://mega.nz/file/YfNngDKR#not*base64", "invalid base64"),
            ("https://mega.nz/#P!AAA", "password-protected"),
            // These keys belong to the other kind of link.
            (
                &format!("https://mega.nz/file/YfNngDKR#{FOLDER_KEY}"),
                "key size 16",
            ),
            (
                &format!("https://mega.nz/folder/YPV0nCKS#{FILE_KEY}"),
                "key size 32",
            ),
            (&format!("{folder}/folder"), "invalid path"),
            (&format!("{folder}/photo/8XEhXTwT"), "invalid path"),
        ] {
            let error = PublicLink::parse(link).expect_err(link).to_string();
            assert!(error.contains(reason), "{link:?} gave {error:?}");
        }
    }
}
