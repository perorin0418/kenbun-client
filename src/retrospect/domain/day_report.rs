use chrono::{DateTime, NaiveDate, Utc};

use crate::retrospect::domain::carried_values::{Activity, AnalysisState, DaySummary};
use crate::platform::japan_time::clock_on;

/// 解析がどこまで済んだか（INV-0406-PROGRESS）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// サーバーが受け取った記録がまだ無い。作業が無かったのとは違う
    NoRecordings,
    NothingAnalyzedYet,
    AnalyzedUntil(DateTime<Utc>),
    Complete,
}

/// ある日にやったこと。解析の結果をそのまま示し、変更しない（INV-0407-READ-ONLY）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayReport {
    date: NaiveDate,
    progress: Progress,
    activities: Vec<Activity>,
}

impl DayReport {
    pub fn new(summary: &DaySummary) -> Self {
        let progress = match (summary.analysis_state, summary.analyzed_until) {
            (AnalysisState::NoRecordings, _) => Progress::NoRecordings,
            (AnalysisState::UpToDate, _) => Progress::Complete,
            (AnalysisState::InProgress, Some(until)) => Progress::AnalyzedUntil(until),
            (AnalysisState::InProgress, None) => Progress::NothingAnalyzedYet,
        };
        Self { date: summary.date, progress, activities: summary.activities.clone() }
    }

    pub fn activities(&self) -> &[Activity] {
        &self.activities
    }

    pub fn progress(&self) -> Progress {
        self.progress
    }

    pub fn time_range(&self, activity: &Activity) -> String {
        format!("{} 〜 {}", clock_on(self.date, activity.started_at), clock_on(self.date, activity.ended_at))
    }

    pub fn progress_text(&self) -> String {
        match self.progress {
            Progress::NoRecordings => "サーバーが受け取った記録は、まだありません".into(),
            Progress::NothingAnalyzedYet => "記録を解析しています".into(),
            Progress::AnalyzedUntil(until) => {
                format!("{} までの記録を解析しました。続きを解析しています", clock_on(self.date, until))
            }
            Progress::Complete if self.activities.is_empty() => "行った作業はありませんでした".into(),
            Progress::Complete => "受け取った記録の解析は、すべて済んでいます".into(),
        }
    }
}
