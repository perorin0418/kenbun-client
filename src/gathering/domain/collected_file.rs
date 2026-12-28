use std::path::PathBuf;

use chrono::{DateTime, Utc};

/// 集めた資料の内容（確認した時点のコピー）と、元の場所。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectedFile {
    /// Windows が返す大文字と小文字のままの絶対パス
    pub source_path: String,
    pub modified_at: DateTime<Utc>,
    pub observed_at: DateTime<Utc>,
    pub size_bytes: u64,
    /// コピーの場所。受け取った側のものになる
    pub copy: PathBuf,
}

impl CollectedFile {
    pub const MAX_BYTES: u64 = 5_000_000_000;
}
