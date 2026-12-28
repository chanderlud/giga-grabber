use crate::config::Config;
use crate::worker::DownloadDriver;
use std::sync::Arc;
use tokio::sync::{Mutex, watch};

/// All worker batches in one session draw from the same limits.
pub(crate) struct WorkerPool<D> {
    state: watch::Sender<PoolState<D>>,
    // FIFO admission keeps small files from continually overtaking a large file.
    admission: Mutex<()>,
}

struct PoolState<D> {
    client: D,
    config: Arc<Config>,
    active: usize,
    weight_in_use: usize,
}

impl<D: DownloadDriver> WorkerPool<D> {
    pub(crate) fn new(client: D, config: Arc<Config>) -> Arc<Self> {
        Arc::new(Self {
            state: watch::channel(PoolState {
                client,
                config,
                active: 0,
                weight_in_use: 0,
            })
            .0,
            admission: Mutex::new(()),
        })
    }

    pub(crate) fn config(&self) -> Arc<Config> {
        self.state.borrow().config.clone()
    }

    pub(crate) fn has_own_queue(&self) -> bool {
        self.state.borrow().client.has_own_queue()
    }

    #[cfg(feature = "gui")]
    pub(crate) fn update(&self, client: D, config: Config) {
        self.state.send_modify(|state| {
            state.client = client;
            state.config = Arc::new(config);
        });
    }

    pub(super) async fn acquire(&self, size: u64) -> (D, TransferPermit<'_, D>) {
        let _turn = self.admission.lock().await;
        let mut changes = self.state.subscribe();
        let weight = Config::download_weight(size);

        loop {
            let mut granted = None;
            self.state.send_if_modified(|state| {
                let budget = state.config.weighted_concurrency_budget();
                let is_full = state.active >= state.config.max_workers_bounded()
                    || state.weight_in_use + weight.min(budget) > budget;
                if is_full && !state.client.has_own_queue() {
                    return false;
                }

                state.active += 1;
                // Charge the full weight so a later budget increase also accounts
                // for a large file originally admitted alone under a smaller budget.
                state.weight_in_use += weight;
                granted = Some((state.client.clone(), TransferPermit { pool: self, weight }));
                true
            });
            if let Some(transfer) = granted {
                return transfer;
            }
            changes.changed().await.expect("pool owns the sender");
        }
    }
}

/// Cancellation, retries and normal completion all return the same reservation.
pub(super) struct TransferPermit<'a, D> {
    pool: &'a WorkerPool<D>,
    weight: usize,
}

impl<D> Drop for TransferPermit<'_, D> {
    fn drop(&mut self) {
        self.pool.state.send_modify(|state| {
            state.active -= 1;
            state.weight_in_use -= self.weight;
        });
    }
}
