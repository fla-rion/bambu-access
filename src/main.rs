#![cfg_attr(windows, windows_subsystem = "windows")]
// MinGW adds an empty manifest of its own and then mentions that ours wins
#![cfg_attr(windows, allow(linker_messages))]

fn main() {
    #[cfg(windows)]
    if let Some(code) = bambu_access::engine::step::run_if_requested() {
        std::process::exit(code);
    }
    bambu_access::ui::run();
}
