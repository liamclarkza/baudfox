// Windows gives a console window to any program that does not say it has none. Debug builds keep it, for the log.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    match baudfox_app::Launch::parse(std::env::args().skip(1)) {
        Ok(launch) => baudfox_app::run(launch),
        Err(text) => println!("{text}"),
    }
}
