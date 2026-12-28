#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    kenbun::app::windows::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Kenbun は Windows 11 だけで動きます。");
    std::process::exit(1);
}
