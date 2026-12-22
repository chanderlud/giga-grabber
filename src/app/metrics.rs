use crate::Download;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering::Relaxed;
use std::time::Instant;

/// Samples kept for the longest selectable graph window (five minutes at 1 Hz).
pub(crate) const HISTORY_CAPACITY: usize = 300;
const BYTES_PER_MB: f32 = 1_048_576.0;

/// A metric that can be graphed on the downloads page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Metric {
    Throughput,
    Requests,
    ActiveDownloads,
}

/// Rates observed over one sampling interval.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Sample {
    /// Megabytes (MiB) per second across every transfer.
    pub(crate) throughput: f32,
    /// HTTP requests per second across every transfer.
    pub(crate) requests: f32,
    /// Transfers that were running (not paused) when sampled.
    pub(crate) active_downloads: f32,
}

impl Sample {
    pub(crate) fn value(&self, metric: Metric) -> f32 {
        match metric {
            Metric::Throughput => self.throughput,
            Metric::Requests => self.requests,
            Metric::ActiveDownloads => self.active_downloads,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Counters {
    bytes: usize,
    requests: usize,
}

impl Counters {
    fn of(download: &Download) -> Self {
        Self {
            bytes: download.downloaded.load(Relaxed),
            requests: download.request_count(),
        }
    }
}

/// Rolling history of transfer rates for the live graphs.
///
/// Each download's counters are diffed against the value seen when it was first
/// tracked, so restored downloads that start with bytes on disk do not appear as
/// a spike, and progress made by a download that finishes between two samples
/// is still counted.
#[derive(Debug, Default)]
pub(crate) struct TransferMetrics {
    history: VecDeque<Sample>,
    last_seen: HashMap<String, Counters>,
    finished: Counters,
    last_sample_at: Option<Instant>,
}

impl TransferMetrics {
    pub(crate) fn track(&mut self, download: &Download, now: Instant) {
        self.last_seen
            .entry(download.node.handle.clone())
            .or_insert_with(|| Counters::of(download));
        self.last_sample_at.get_or_insert(now);
    }

    pub(crate) fn finish(&mut self, download: &Download) {
        let Some(seen) = self.last_seen.remove(&download.node.handle) else {
            return;
        };
        let current = Counters::of(download);
        self.finished.bytes += current.bytes.saturating_sub(seen.bytes);
        self.finished.requests += current.requests.saturating_sub(seen.requests);
    }

    pub(crate) fn sample<'a>(
        &mut self,
        downloads: impl IntoIterator<Item = &'a Download>,
        now: Instant,
    ) {
        let mut delta = std::mem::take(&mut self.finished);
        let mut active_downloads = 0;

        for download in downloads {
            let current = Counters::of(download);
            let seen = self
                .last_seen
                .entry(download.node.handle.clone())
                .or_insert(current);
            delta.bytes += current.bytes.saturating_sub(seen.bytes);
            delta.requests += current.requests.saturating_sub(seen.requests);
            *seen = current;

            if !download.is_paused() {
                active_downloads += 1;
            }
        }

        let Some(previous) = self.last_sample_at.replace(now) else {
            return;
        };
        let elapsed = now.saturating_duration_since(previous).as_secs_f32();
        if elapsed <= f32::EPSILON {
            // Keep the counted progress for the next sample instead of dividing by zero.
            self.finished = delta;
            return;
        }

        self.history.push_back(Sample {
            throughput: delta.bytes as f32 / BYTES_PER_MB / elapsed,
            requests: delta.requests as f32 / elapsed,
            active_downloads: active_downloads as f32,
        });
        while self.history.len() > HISTORY_CAPACITY {
            self.history.pop_front();
        }
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// The most recent samples of a metric, oldest first, limited to window.
    pub(crate) fn series(&self, metric: Metric, window: usize) -> Vec<f32> {
        let skip = self.history.len().saturating_sub(window);
        self.history
            .iter()
            .skip(skip)
            .map(|sample| sample.value(metric))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{HISTORY_CAPACITY, Metric, TransferMetrics};
    use crate::mega_client::tests::file_node;
    use crate::{Download, MegaFile};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    const MB: u64 = 1_048_576;

    fn download(handle: &str, name: &str, size: u64) -> Download {
        Download::new(
            &MegaFile::new(
                file_node(handle, name, size),
                PathBuf::from("Ubuntu ISOs/2026 — überarbeitet"),
            ),
            Path::new("downloads"),
        )
    }

    #[test]
    fn throughput_and_requests_are_rates_over_the_elapsed_interval() {
        let start = Instant::now();
        let iso = download("Xk92pQ", "ubuntu-26.04-desktop-amd64.iso", 6 * 1024 * MB);
        let mut metrics = TransferMetrics::default();
        metrics.track(&iso, start);

        iso.set_downloaded(8 * MB);
        iso.record_request();
        iso.record_request();
        metrics.sample([&iso], start + Duration::from_secs(2));

        assert_eq!(metrics.series(Metric::Throughput, 60), [4.0]);
        assert_eq!(metrics.series(Metric::Requests, 60), [1.0]);
        assert_eq!(metrics.series(Metric::ActiveDownloads, 60), [1.0]);
    }

    #[test]
    fn restored_bytes_on_disk_do_not_show_up_as_throughput() {
        let start = Instant::now();
        let restored = download("rS7tUv", "lecture-07 (1080p).mkv", 900 * MB);
        restored.set_downloaded(512 * MB);
        let mut metrics = TransferMetrics::default();
        metrics.track(&restored, start);

        metrics.sample([&restored], start + Duration::from_secs(1));

        assert_eq!(metrics.series(Metric::Throughput, 60), [0.0]);
    }

    #[test]
    fn progress_from_a_download_that_finished_between_samples_is_counted() {
        let start = Instant::now();
        let small = download("fN1sh3", "readme.txt", MB);
        let large = download("L4rg3x", "dataset.tar.zst", 64 * MB);
        let mut metrics = TransferMetrics::default();
        metrics.track(&small, start);
        metrics.track(&large, start);

        small.set_downloaded(MB);
        large.set_downloaded(2 * MB);
        metrics.finish(&small);
        metrics.sample([&large], start + Duration::from_secs(1));

        assert_eq!(metrics.series(Metric::Throughput, 60), [3.0]);
        assert_eq!(metrics.series(Metric::ActiveDownloads, 60), [1.0]);
    }

    #[test]
    fn paused_downloads_are_not_counted_as_active() {
        let start = Instant::now();
        let paused = download("p4us3d", "paused.bin", MB);
        let running = download("runn1n", "running.bin", MB);
        paused.pause();
        let mut metrics = TransferMetrics::default();
        metrics.track(&paused, start);
        metrics.track(&running, start);

        metrics.sample([&paused, &running], start + Duration::from_secs(1));

        assert_eq!(metrics.series(Metric::ActiveDownloads, 60), [1.0]);
    }

    #[test]
    fn a_rewound_resume_never_produces_negative_throughput() {
        let start = Instant::now();
        let resumed = download("r3wind", "backup.7z", 100 * MB);
        resumed.set_downloaded(10 * MB);
        let mut metrics = TransferMetrics::default();
        metrics.track(&resumed, start);

        // A resume rewinds the counter by up to a megabyte before continuing.
        resumed.set_downloaded(9 * MB);
        metrics.sample([&resumed], start + Duration::from_secs(1));
        resumed.set_downloaded(12 * MB);
        metrics.sample([&resumed], start + Duration::from_secs(2));

        assert_eq!(metrics.series(Metric::Throughput, 60), [0.0, 3.0]);
    }

    #[test]
    fn samples_at_the_same_instant_carry_progress_forward() {
        let start = Instant::now();
        let file = download("s4m3t1", "same-instant.bin", 10 * MB);
        let mut metrics = TransferMetrics::default();
        metrics.track(&file, start);

        file.set_downloaded(2 * MB);
        metrics.sample([&file], start);
        assert_eq!(metrics.history.len(), 0);

        metrics.sample([&file], start + Duration::from_secs(1));
        assert_eq!(metrics.series(Metric::Throughput, 60), [2.0]);
    }

    #[test]
    fn history_is_capped_and_series_returns_the_newest_window() {
        let start = Instant::now();
        let file = download("c4pped", "long-running.bin", 10_000 * MB);
        let mut metrics = TransferMetrics::default();
        metrics.track(&file, start);

        for second in 1..=(HISTORY_CAPACITY as u64 + 20) {
            file.set_downloaded(second * MB);
            metrics.sample([&file], start + Duration::from_secs(second));
        }

        assert_eq!(metrics.history.len(), HISTORY_CAPACITY);
        assert_eq!(metrics.series(Metric::Throughput, 30).len(), 30);
        assert_eq!(
            metrics.series(Metric::Throughput, 1_000).len(),
            HISTORY_CAPACITY
        );
    }

    #[test]
    fn reset_forgets_history_and_baselines() {
        let start = Instant::now();
        let file = download("r3s3t0", "reset.bin", 10 * MB);
        let mut metrics = TransferMetrics::default();
        metrics.track(&file, start);
        file.set_downloaded(MB);
        metrics.sample([&file], start + Duration::from_secs(1));

        metrics.reset();
        metrics.sample([&file], start + Duration::from_secs(2));

        assert_eq!(metrics.history.len(), 0);
    }
}
