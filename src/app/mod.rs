//! アプリの組み立て。業務の規則は置かず、コンテキストどうしをつなぐだけにする。

mod adapters;
pub mod parts;
pub mod runtime;
pub mod setup;
mod stop_requests;
pub mod tray;
pub mod uninstall_steps;
pub mod window;
pub mod workers;
#[cfg(windows)]
pub mod windows;
