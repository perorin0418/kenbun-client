use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

/// 行った作業 1 件。解析の結果なので、アプリからは変更しない。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activity {
    pub activity_id: String,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub title: String,
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisState {
    /// サーバーが、その日の記録を受け取っていない
    NoRecordings,
    InProgress,
    UpToDate,
}

/// ある 1 日（日本時間）に行った作業と、解析の進み具合。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaySummary {
    pub date: NaiveDate,
    pub analysis_state: AnalysisState,
    pub analyzed_until: Option<DateTime<Utc>>,
    pub activities: Vec<Activity>,
}
