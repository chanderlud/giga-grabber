//! A local stand-in for MEGA's servers that offers one shared folder.

use super::mega_server::{Request, encrypt_ctr_zero_key, respond};
use crate::mega_client::MegaClient;
use crate::mega_client::tests::listed_item;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use tokio::io::BufReader;
use tokio::net::{TcpListener, TcpStream};
use url::Url;

/// The ID and key used by `link`. The key decodes to 16 bytes of zeros.
const SHARE_ID: &str = "saMRXBYL";
const SHARE_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAA";

/// An item as (handle, parent handle, name, contents). Folders have no contents.
type Item<'a> = (&'a str, &'a str, &'a str, Option<&'a str>);

pub(crate) struct ShareServer {
    origin: Url,
}

struct Share {
    origin: Url,
    listing: Value,
    files: HashMap<String, Vec<u8>>,
}

/// A link to the share, or to one item when `selected` is "/folder/HANDLE" or "/file/HANDLE".
pub(crate) fn link(selected: &str) -> String {
    format!("https://mega.nz/folder/{SHARE_ID}#{SHARE_KEY}{selected}")
}

impl ShareServer {
    pub(crate) async fn start(items: &[Item<'_>]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind server");
        let origin = format!("http://{}/", listener.local_addr().unwrap());
        let origin = Url::parse(&origin).unwrap();
        let nodes: Vec<Value> = items
            .iter()
            .map(|(handle, parent, name, contents)| {
                listed_item(&[0; 16], handle, parent, name, contents.map(str::as_bytes))
            })
            .collect();
        let share = Arc::new(Share {
            origin: origin.clone(),
            listing: json!([{ "f": nodes, "ok": [] }]),
            files: items
                .iter()
                .filter_map(|(handle, _, _, contents)| {
                    let encrypted = encrypt_ctr_zero_key((*contents)?.as_bytes());
                    Some((handle.to_string(), encrypted))
                })
                .collect(),
        });

        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let share = share.clone();
                tokio::spawn(async move {
                    // A client that cancels closes its connection early.
                    let _ = share.answer(stream).await;
                });
            }
        });
        Self { origin }
    }

    pub(crate) fn client(&self) -> MegaClient {
        MegaClient::new(reqwest::Client::new(), self.origin.clone())
    }
}

impl Share {
    async fn answer(&self, stream: TcpStream) -> io::Result<()> {
        let mut stream = BufReader::new(stream);
        let Some(request) = Request::read(&mut stream).await? else {
            return Ok(());
        };
        if request.is_command() {
            let reply = self.run_command(&request).to_string();
            return respond(&mut stream, "200 OK", reply.as_bytes()).await;
        }
        let path = request.head.split(' ').nth(1).unwrap_or_default();
        match self.files.get(path.trim_start_matches('/')) {
            Some(contents) => respond(&mut stream, "200 OK", contents).await,
            None => respond(&mut stream, "404 Not Found", &[]).await,
        }
    }

    fn run_command(&self, request: &Request) -> Value {
        // MEGA only answers for items of a share when the request names the share.
        let names_share = request.head.contains(&format!("&n={SHARE_ID} "));
        let command: Value = serde_json::from_slice(&request.body).expect("command is JSON");
        let command = &command[0];
        if names_share && command["a"] == "f" {
            return self.listing.clone();
        }
        let handle = command["n"].as_str().unwrap_or_default();
        match self.files.get(handle) {
            Some(contents) if names_share => {
                json!([{ "g": format!("{}{handle}", self.origin), "s": contents.len(), "at": "QQ" }])
            }
            _ => json!([-9]),
        }
    }
}
