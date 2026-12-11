#![windows_subsystem = "windows"]
// MinGW adds an empty manifest of its own and then mentions that ours wins
#![allow(linker_messages)]

fn main() {
    if let Some(code) = bambu_access::engine::step::run_if_requested() {
        std::process::exit(code);
    }
    bambu_access::ui::run();
}
