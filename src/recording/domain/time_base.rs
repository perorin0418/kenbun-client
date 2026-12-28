use chrono::{DateTime, Utc};

const TEN_MINUTES_MS: i64 = 600_000;
/// これ以上ずれたら、PC の時計が変わったとみなす（INV-0108-TRUE-TIME）
const CLOCK_CHANGED_MS: i64 = 2_000;

/// 録画と録音の日時の、共通の基準。基準の日時に、実際の経過時間を加えて求める。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeBase {
    wall_ms: i64,
    elapsed_ms: i64,
}

impl TimeBase {
    /// `elapsed_ms` は、PC の時計が変わっても影響を受けない経過時間。
    pub fn new(wall_ms: i64, elapsed_ms: i64) -> Self {
        Self { wall_ms, elapsed_ms }
    }

    pub fn wall_at(&self, elapsed_ms: i64) -> i64 {
        self.wall_ms + (elapsed_ms - self.elapsed_ms)
    }

    pub fn datetime_at(&self, elapsed_ms: i64) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(self.wall_at(elapsed_ms)).unwrap_or_default()
    }

    pub fn clock_changed(&self, wall_ms: i64, elapsed_ms: i64) -> bool {
        (wall_ms - self.wall_at(elapsed_ms)).abs() >= CLOCK_CHANGED_MS
    }

    /// `elapsed_ms` より後で、日時の分が 0・10・20・30・40・50 になる最初の時点（経過時間）。
    /// 日本時間も UTC も分は同じなので、時差は考えなくてよい。
    pub fn next_cut_after(&self, elapsed_ms: i64) -> i64 {
        let wall = self.wall_at(elapsed_ms);
        let next = (wall.div_euclid(TEN_MINUTES_MS) + 1) * TEN_MINUTES_MS;
        elapsed_ms + (next - wall)
    }
}
