//! 送信と保管から受け取る値。形を変えずに、そのまま使う。

pub type RecordedSegment = crate::delivery::domain::carried_values::RecordedSegment;
pub type SegmentKind = crate::delivery::domain::carried_values::SegmentKind;
pub type Activity = crate::delivery::domain::day_summary::Activity;
pub type AnalysisState = crate::delivery::domain::day_summary::AnalysisState;
pub type DaySummary = crate::delivery::domain::day_summary::DaySummary;
pub type Task = crate::delivery::domain::task::Task;
pub type TaskList = crate::delivery::domain::task::TaskList;
pub type TaskOrigin = crate::delivery::domain::task::TaskOrigin;
pub type TaskState = crate::delivery::domain::task::TaskState;
pub type RejectedChange = crate::delivery::domain::task_change_queue::RejectedChange;
pub type SearchError = crate::delivery::domain::search_result::SearchError;
pub type SearchHit = crate::delivery::domain::search_result::SearchHit;
pub type SearchResult = crate::delivery::domain::search_result::SearchResult;
