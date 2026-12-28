//! 動作のログ。鍵・検索の文・資料の内容は書かない。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use chrono::Local;

const MAX_BYTES: u64 = 1_000_000;

static FILE: OnceLock<Mutex<PathBuf>> = OnceLock::new();

/// ログの保存先を決める。決めるまでは、標準エラーに書く
pub fn open(path: &Path) {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = FILE.set(Mutex::new(path.to_path_buf()));
}

pub fn write(message: &str) {
    let line = format!("{} {message}", Local::now().format("%Y-%m-%d %H:%M:%S%.3f"));
    let Some(Ok(path)) = FILE.get().map(|f| f.lock()) else {
        eprintln!("{line}");
        return;
    };
    // 大きくなったら、1 つ前の分だけを残す
    if fs::metadata(&*path).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = fs::rename(&*path, path.with_extension("old.log"));
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&*path) {
        let _ = writeln!(file, "{line}");
    }
}
