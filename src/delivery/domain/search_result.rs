use chrono::{DateTime, Utc};

/// 見つかったもの。知らない種類のものは、受け取ったときに除く（POL-0306-UNKNOWN-KIND）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchHit {
    Activity { title: String, excerpt: String, started_at: DateTime<Utc>, ended_at: DateTime<Utc> },
    Document { title: String, excerpt: String, source_path: String, at_source: bool },
}

/// 検索の結果。関連の強い順。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchResult {
    pub hits: Vec<SearchHit>,
}

/// 検索できなかった理由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchError {
    /// 鍵が登録されていないか、無効
    NoValidKey,
    Unreachable,
    Failed(String),
}
