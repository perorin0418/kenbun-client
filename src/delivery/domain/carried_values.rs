//! 記録・資料の収集・ふりかえりから受け取る値。形を変えずに、そのまま使う。

pub type RecordedSegment = crate::recording::domain::recorded_segment::RecordedSegment;
pub type SegmentKind = crate::recording::domain::recorded_segment::SegmentKind;
pub type CollectedFile = crate::gathering::domain::collected_file::CollectedFile;
pub type MissingFile = crate::gathering::domain::missing_file::MissingFile;
pub type TaskChange = crate::retrospect::domain::task_change::TaskChange;
pub type SearchQuery = crate::retrospect::domain::search_query::SearchQuery;
