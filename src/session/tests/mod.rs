use crate::session::TransferSession;
use crate::worker::DownloadDriver;

// Settings can only change during a session in the GUI.
#[cfg(feature = "gui")]
mod config_updates;
mod lifecycle;
#[cfg(feature = "gui")]
mod limits;
mod naming;
mod outcomes;
mod quota;

/// The ID a worker message needs so the session accepts it.
pub(crate) fn session_id<D: DownloadDriver>(session: &TransferSession<D>) -> u64 {
    session.id
}
