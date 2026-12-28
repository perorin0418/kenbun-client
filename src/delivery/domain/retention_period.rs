use chrono::{DateTime, Duration, Utc};

/// 送信済みの録画と録音を PC に残す期間。記録の終わりから 168 時間（7 日）。
pub struct RetentionPeriod;

impl RetentionPeriod {
    /// `server_now` は、最後に受け取ったサーバーの日時。PC の時計は、変わることがあるので使わない。
    pub fn is_over(ended_at: DateTime<Utc>, server_now: DateTime<Utc>) -> bool {
        server_now - ended_at >= Duration::hours(168)
    }
}
