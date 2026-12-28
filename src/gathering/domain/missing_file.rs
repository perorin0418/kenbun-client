use chrono::{DateTime, Utc};

/// 前に渡した資料が、元の場所に無いという確認。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingFile {
    pub source_path: String,
    pub observed_at: DateTime<Utc>,
}
