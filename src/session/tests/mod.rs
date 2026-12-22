// Settings can only change during a session in the GUI.
#[cfg(feature = "gui")]
mod config_updates;
mod lifecycle;
#[cfg(feature = "gui")]
mod limits;
mod naming;
mod outcomes;
