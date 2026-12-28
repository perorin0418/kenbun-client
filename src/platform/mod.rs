//! 業務の規則を持たない、共通のモジュール（保存・ログ・HTTPS）。

pub mod disk;
pub mod japan_time;
pub mod json_store;
pub mod log;
pub mod look;
pub mod web;
#[cfg(windows)]
pub mod windows;
