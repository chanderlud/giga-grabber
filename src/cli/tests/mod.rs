use crate::config::Config;
use crate::worker::tests::fake_driver::{DriverAction, FakeDriver};
use std::collections::VecDeque;
use std::time::Duration;

mod links;
mod proxies;
mod results;

const URL: &str = "https://mega.nz/file/QaUz1JqS#key";

fn driver(actions: Vec<DriverAction>) -> FakeDriver {
    FakeDriver::new(VecDeque::from(actions))
}

/// One worker, so files take the driver's actions in order.
fn sequential() -> Config {
    Config {
        max_workers: 1,
        max_retries: 1,
        min_retry_delay: Duration::ZERO,
        max_retry_delay: Duration::ZERO,
        ..Config::default()
    }
}
