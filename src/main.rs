#[cfg(feature = "gui")]
fn main() -> giga_grabber::GuiResult {
    giga_grabber::start_logging();

    // CLI arguments select the CLI, no arguments the GUI
    if std::env::args_os().len() > 1 {
        std::process::exit(giga_grabber::run_cli())
    }
    giga_grabber::run_gui(giga_grabber::Host::default())
}

#[cfg(not(feature = "gui"))]
fn main() {
    giga_grabber::start_logging();

    // CLI-only build always runs in CLI mode
    std::process::exit(giga_grabber::run_cli())
}
