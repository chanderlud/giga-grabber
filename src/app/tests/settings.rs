//! Applying settings while downloads are active.

use super::{run_until_drained, test_app};
use crate::app::screens::choose_files::QueuedDownload;
use crate::app::screens::import::ImportedFiles;
use crate::app::screens::{ChooseFiles, ChooseFilesMessage};
use crate::app::{App, Message, Route};
use crate::client::tests::{file_node, file_node_with_contents};
use crate::config::Config;
use crate::worker::tests::mega_server::{MegaServer, recording};
use crate::{Download, MegaFile};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::time::timeout;

#[tokio::test]
async fn settings_apply_routes_an_active_download_retry_through_the_new_proxy() -> anyhow::Result<()>
{
    use crate::ProxyMode;
    use crate::app::SettingsMessage;
    use crate::app::screens::settings::Section as SettingsSection;
    use anyhow::{Context, ensure};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{TcpListener, TcpStream};

    async fn accept_connect(listener: &TcpListener) -> anyhow::Result<TcpStream> {
        let (mut stream, _) = listener.accept().await?;
        let mut request_line = String::new();
        BufReader::new(&mut stream)
            .read_line(&mut request_line)
            .await?;
        ensure!(
            request_line.starts_with("CONNECT "),
            "received {request_line:?}"
        );
        Ok(stream)
    }

    let original = TcpListener::bind("127.0.0.1:0").await?;
    let applied = TcpListener::bind("127.0.0.1:0").await?;
    let config = Config {
        proxy_mode: ProxyMode::Single,
        proxies: vec![format!("http://{}", original.local_addr()?).parse()?],
        max_workers: 1,
        max_retries: 2,
        min_retry_delay: Duration::ZERO,
        max_retry_delay: Duration::ZERO,
        check_for_updates: false,
        ..Config::default()
    };
    let temp = tempfile::tempdir()?;
    let (mut app, _receiver) = test_app(config, temp.path());
    app.route = Route::Settings;
    let download = Download::new(
        &MegaFile::new(
            file_node("A1b2C3", "concert.flac", 2_097_152),
            temp.path().to_path_buf(),
        ),
        Path::new("downloads"),
    );
    app.queue_downloads(vec![QueuedDownload {
        download,
        source_url: "https://mega.nz/file/A1b2C3#key".to_string(),
    }])
    .map_err(anyhow::Error::msg)?;

    let deadline = Duration::from_secs(5);
    let observation = timeout(deadline, async {
        let mut first = accept_connect(&original).await?;
        let proxy_url = format!("http://{}", applied.local_addr()?);
        let _ = app.update(Message::Settings(SettingsMessage::ProxyUrlChanged(
            proxy_url,
        )));
        let _ = app.update(Message::Settings(SettingsMessage::SectionSelected(
            SettingsSection::General,
        )));
        let _ = app.update(Message::Settings(SettingsMessage::RebuildMega));
        ensure!(
            app.error_modal.is_none(),
            "Apply failed: {:?}",
            app.error_modal
        );
        ensure!(
            app.settings.section() == SettingsSection::General,
            "Apply moved settings to {:?}",
            app.settings.section()
        );

        // Refuse the tunnel only after Apply, so the existing worker retries the same file.
        first
            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
            .await?;
        tokio::select! {
            result = accept_connect(&applied) => { result?; }
            _ = original.accept() => anyhow::bail!("the retry used the original proxy after Apply"),
        }
        Ok(())
    })
    .await;

    let session = app
        .session
        .as_mut()
        .context("Apply removed the active session")?;
    timeout(deadline, session.finish())
        .await
        .context("worker did not stop")?;
    observation.context("timed out waiting for the transfer's proxy CONNECT")?
}

#[tokio::test]
async fn changing_the_download_folder_only_affects_new_downloads() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let old_folder = temp.path().join("old");
    let new_folder = temp.path().join("new");
    let contents = recording();
    let server = MegaServer::start(vec![contents.clone()], true).await;
    let config = Config {
        download_dir: Some(old_folder.clone()),
        ..Config::default()
    };
    let (mut app, mut receiver) = test_app(config, temp.path());
    app.mega = server.client();
    let queue_from_import = |app: &mut App, handle: &str, name: &str| {
        let node = file_node_with_contents(handle, name, &contents);
        app.choose_files = Some(ChooseFiles::new(vec![ImportedFiles {
            files: vec![MegaFile::new(node, PathBuf::from("Live"))],
            source_url: format!("https://mega.nz/file/{handle}#key"),
        }]));
        let _ = app.update(Message::ChooseFiles(ChooseFilesMessage::AddFiles));
    };

    queue_from_import(&mut app, "first", "first.wav");
    app.settings.config.download_dir = Some(new_folder.clone());
    queue_from_import(&mut app, "second", "second.wav");
    let recorded = |app: &App, handle: &str| app.download_records[handle].output_root.clone();
    assert_eq!(recorded(&app, "first"), Some(old_folder.clone()));
    assert_eq!(recorded(&app, "second"), Some(new_folder.clone()));
    run_until_drained(&mut app, &mut receiver).await;

    for path in [
        old_folder.join("Live/first.wav"),
        new_folder.join("Live/second.wav"),
    ] {
        assert_eq!(std::fs::read(&path).expect("read download"), contents);
    }
    assert!(!old_folder.join("Live/second.wav").exists());
}
