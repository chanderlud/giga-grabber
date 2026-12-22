//! Downloads through the real client from a local stand-in for MEGA's servers
//! and checks what happens when the data is damaged.

use super::mega_client::{MegaClient, Node};
use super::tests::{encrypt_ctr_zero_key, next_message};
use super::{Download, TransferOutcome};
use crate::config::Config;
use crate::{MegaFile, SessionEvent, TransferSession};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::channel;
use tokio::time::timeout;
use url::Url;

/// Serves one file. Each download request gets the next response, and the last
/// response repeats.
#[derive(Clone)]
pub(crate) struct MegaServer {
    origin: Url,
    file_requests: Arc<AtomicUsize>,
}

impl MegaServer {
    pub(crate) async fn start(responses: Vec<Vec<u8>>, supports_ranges: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind server");
        let origin = format!("http://{}/", listener.local_addr().unwrap());
        let server = Self {
            origin: Url::parse(&origin).unwrap(),
            file_requests: Arc::default(),
        };
        let responses: Vec<_> = responses
            .iter()
            .map(|contents| encrypt_ctr_zero_key(contents))
            .collect();

        let accepting = server.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                // A client that cancels closes its connection early.
                let _ = accepting.answer(stream, &responses, supports_ranges).await;
            }
        });
        server
    }

    pub(crate) fn client(&self) -> MegaClient {
        MegaClient::with_origin(reqwest::Client::new(), self.origin.clone())
    }

    pub(crate) fn file_requests(&self) -> usize {
        self.file_requests.load(Ordering::SeqCst)
    }

    async fn answer(
        &self,
        stream: TcpStream,
        responses: &[Vec<u8>],
        supports_ranges: bool,
    ) -> std::io::Result<()> {
        let mut stream = BufReader::new(stream);
        let mut request = String::new();
        while !request.ends_with("\r\n\r\n") {
            if stream.read_line(&mut request).await? == 0 {
                return Ok(());
            }
        }
        let request = request.to_ascii_lowercase();
        let header = |name: &str| {
            let line = request.lines().find_map(|line| line.strip_prefix(name))?;
            line.trim().trim_end_matches('-').parse::<usize>().ok()
        };

        let (status, body) = if request.starts_with("post /cs") {
            let mut command = vec![0; header("content-length:").unwrap_or(0)];
            stream.read_exact(&mut command).await?;
            let reply = format!(
                r#"[{{"g":"{}file","s":{},"at":"QQ"}}]"#,
                self.origin,
                responses[0].len()
            );
            ("200 OK", reply.into_bytes())
        } else {
            let index = self.file_requests.fetch_add(1, Ordering::SeqCst);
            let contents = &responses[index.min(responses.len() - 1)];
            match header("range: bytes=") {
                Some(start) if supports_ranges => {
                    ("206 Partial Content", contents[start..].to_vec())
                }
                _ => ("200 OK", contents.clone()),
            }
        };
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(&body).await?;
        stream.flush().await
    }
}

/// Three megabytes, so a resumed download rewinds to a point inside the file.
pub(crate) fn recording() -> Vec<u8> {
    (0..3_145_728_u32)
        .map(|index| (index * 31 + index / 257) as u8)
        .collect()
}

pub(crate) fn damaged(contents: &[u8]) -> Vec<u8> {
    let mut damaged = contents.to_vec();
    damaged[100_000] ^= 0x40;
    damaged
}

pub(crate) fn recording_download(folder: &Path, contents: &[u8]) -> Download {
    let node =
        Node::test_file("Rb3kQ1xT", "concert.wav", contents.len() as u64).with_contents(contents);
    Download::new(&MegaFile::new(node, folder.to_path_buf()))
}

async fn run(server: &MegaServer, download: Download) -> TransferOutcome {
    let (sender, mut receiver) = channel(64);
    let config = Config {
        max_retries: 2,
        min_retry_delay: Duration::ZERO,
        max_retry_delay: Duration::ZERO,
        ..Config::default()
    };
    let mut session = TransferSession::new(server.client(), config);
    session.set_runner_sender(sender);
    session.add_downloads([download]).expect("queue download");
    let outcome = timeout(Duration::from_secs(20), async {
        loop {
            for event in session.handle_runner_message(next_message(&mut receiver).await) {
                if let SessionEvent::TransferTerminal(_, outcome) = event {
                    return outcome;
                }
            }
        }
    })
    .await
    .expect("download did not end");
    session.finish().await;
    outcome
}

fn file_names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn intact_data_is_saved_and_replaces_an_unverified_copy() {
    let temp = TempDir::new().expect("temp dir");
    let contents = recording();
    std::fs::write(temp.path().join("concert.wav.unverified"), b"old copy").unwrap();
    let server = MegaServer::start(vec![contents.clone()], true).await;

    let outcome = run(&server, recording_download(temp.path(), &contents)).await;

    assert_eq!(outcome, TransferOutcome::Completed);
    assert_eq!(file_names(temp.path()), ["concert.wav"]);
    assert_eq!(
        std::fs::read(temp.path().join("concert.wav")).unwrap(),
        contents
    );
}

#[tokio::test]
async fn data_damaged_at_the_source_is_kept_as_unverified() {
    let temp = TempDir::new().expect("temp dir");
    let contents = recording();
    let server = MegaServer::start(vec![damaged(&contents)], true).await;

    let outcome = run(&server, recording_download(temp.path(), &contents)).await;

    let saved: PathBuf = temp.path().join("concert.wav.unverified");
    assert_eq!(outcome, TransferOutcome::Unverified(saved.clone()));
    assert_eq!(file_names(temp.path()), ["concert.wav.unverified"]);
    assert_eq!(std::fs::read(saved).unwrap(), damaged(&contents));
    assert_eq!(server.file_requests(), 1, "a fresh copy is not repeated");
}

#[tokio::test]
async fn a_damaged_partial_file_is_downloaded_again_from_the_start() {
    let contents = recording();
    // One partial stops in the middle and one already has its full length.
    for (partial_length, expected_requests) in [(2_621_440, 2), (contents.len(), 1)] {
        let temp = TempDir::new().expect("temp dir");
        std::fs::write(
            temp.path().join("concert.wav.partial"),
            &damaged(&contents)[..partial_length],
        )
        .unwrap();
        let server = MegaServer::start(vec![contents.clone()], true).await;

        let outcome = run(&server, recording_download(temp.path(), &contents)).await;

        assert_eq!(outcome, TransferOutcome::Completed);
        assert_eq!(file_names(temp.path()), ["concert.wav"]);
        assert_eq!(
            std::fs::read(temp.path().join("concert.wav")).unwrap(),
            contents
        );
        assert_eq!(server.file_requests(), expected_requests);
    }
}

#[tokio::test]
async fn a_file_that_never_matches_is_restarted_only_once() {
    let temp = TempDir::new().expect("temp dir");
    let contents = recording();
    std::fs::write(
        temp.path().join("concert.wav.partial"),
        &damaged(&contents)[..2_621_440],
    )
    .unwrap();
    let server = MegaServer::start(vec![damaged(&contents)], true).await;

    let outcome = run(&server, recording_download(temp.path(), &contents)).await;

    assert!(matches!(outcome, TransferOutcome::Unverified(_)));
    assert_eq!(server.file_requests(), 2);
}

#[tokio::test]
async fn resuming_works_when_the_server_sends_the_whole_file() {
    let temp = TempDir::new().expect("temp dir");
    let contents = recording();
    std::fs::write(
        temp.path().join("concert.wav.partial"),
        &contents[..2_621_440],
    )
    .unwrap();
    let server = MegaServer::start(vec![contents.clone()], false).await;

    let outcome = run(&server, recording_download(temp.path(), &contents)).await;

    assert_eq!(outcome, TransferOutcome::Completed);
    assert_eq!(
        std::fs::read(temp.path().join("concert.wav")).unwrap(),
        contents
    );
    assert_eq!(server.file_requests(), 1);
}
