use super::make_download;
use std::path::PathBuf;
use std::time::Duration;

const MB: u64 = 1_048_576;

#[test]
fn speed_ignores_bytes_from_earlier_transfers() {
    let download = make_download("lecture.mp4", 900 * MB, PathBuf::from("Course"));
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(download.start(800 * MB));
    std::thread::sleep(Duration::from_millis(50));

    assert_eq!(download.progress(), 800.0 / 900.0);
    assert_eq!(download.speed(), 0.0);
    download.set_downloaded(801 * MB);
    // One megabyte in at least 50 ms.
    let speed = download.speed();
    assert!(speed > 0.0 && speed <= 20.0, "{speed} MB/s");
}
