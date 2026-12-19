#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    #[cfg(windows)]
    if let Some(code) = bambu_access::engine::step::run_if_requested() {
        std::process::exit(code);
    }
    #[cfg(windows)]
    if let Some(code) = bambu_access::engine::cloud_agent::run_if_requested() {
        std::process::exit(code);
    }
    bambu_access::ui::run();
}
