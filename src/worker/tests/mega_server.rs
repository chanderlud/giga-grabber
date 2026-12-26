//! A local stand-in for MEGA's servers and a realistic file to download from it.

use crate::MegaFile;
use crate::client::MegaClient;
use crate::client::tests::file_node_with_contents;
use crate::worker::Download;
use aes::Aes128;
use cipher::{KeyIvInit, StreamCipher};
use ctr::Ctr128BE;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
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
        MegaClient::new(reqwest::Client::new(), self.origin.clone())
    }

    pub(crate) fn file_requests(&self) -> usize {
        self.file_requests.load(Ordering::SeqCst)
    }

    async fn answer(
        &self,
        stream: TcpStream,
        responses: &[Vec<u8>],
        supports_ranges: bool,
    ) -> io::Result<()> {
        let mut stream = BufReader::new(stream);
        let Some(request) = Request::read(&mut stream).await? else {
            return Ok(());
        };

        if request.is_command() {
            let reply = format!(
                r#"[{{"g":"{}file","s":{},"at":"QQ"}}]"#,
                self.origin,
                responses[0].len()
            );
            return respond(&mut stream, "200 OK", reply.as_bytes()).await;
        }

        let index = self.file_requests.fetch_add(1, Ordering::SeqCst);
        let contents = &responses[index.min(responses.len() - 1)];
        match request.range() {
            Some((start, last)) if supports_ranges => {
                let end = last.map_or(contents.len(), |last| last + 1);
                respond(&mut stream, "206 Partial Content", &contents[start..end]).await
            }
            _ => respond(&mut stream, "200 OK", contents).await,
        }
    }
}

/// An HTTP request from the MEGA client.
pub(super) struct Request {
    pub(super) head: String,
    pub(super) body: Vec<u8>,
}

impl Request {
    pub(super) async fn read(stream: &mut BufReader<TcpStream>) -> io::Result<Option<Self>> {
        let mut request = Self {
            head: String::new(),
            body: Vec::new(),
        };
        while !request.head.ends_with("\r\n\r\n") {
            if stream.read_line(&mut request.head).await? == 0 {
                return Ok(None);
            }
        }
        request.body = vec![0; request.number_after("content-length:").unwrap_or(0)];
        stream.read_exact(&mut request.body).await?;
        Ok(Some(request))
    }

    /// Whether this is an API command and not a file download.
    pub(super) fn is_command(&self) -> bool {
        self.head.starts_with("POST /cs")
    }

    /// The first and, when it is given, the last byte of the requested range.
    fn range(&self) -> Option<(usize, Option<usize>)> {
        let range = self.value_after("range: bytes=")?;
        let (start, last) = range.split_once('-')?;
        Some((start.parse().ok()?, last.parse().ok()))
    }

    fn number_after(&self, header: &str) -> Option<usize> {
        self.value_after(header)?.parse().ok()
    }

    fn value_after(&self, header: &str) -> Option<String> {
        let head = self.head.to_ascii_lowercase();
        let value = head.lines().find_map(|line| line.strip_prefix(header))?;
        Some(value.trim().to_string())
    }
}

pub(super) async fn respond(
    stream: &mut BufReader<TcpStream>,
    status: &str,
    body: &[u8],
) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await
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
    let node = file_node_with_contents("Rb3kQ1xT", "concert.wav", contents);
    Download::new(
        &MegaFile::new(node, folder.to_path_buf()),
        Path::new("downloads"),
    )
}

pub(crate) fn encrypt_ctr_zero_key(payload: &[u8]) -> Vec<u8> {
    let mut encrypted = payload.to_vec();
    let key = [0_u8; 16];
    let iv = [0_u8; 16];
    let mut ctr = Ctr128BE::<Aes128>::new((&key).into(), (&iv).into());
    ctr.apply_keystream(&mut encrypted);
    encrypted
}
