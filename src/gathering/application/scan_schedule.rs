const FULL_SCAN_INTERVAL_MS: i64 = 3_600_000;
/// 変更の通知で調べるときも、短くても空ける長さ。保存が続くアプリのために続けて調べない
const CHANGE_SCAN_INTERVAL_MS: i64 = 10_000;

/// フォルダーを開けるかだけを確認する間隔
const ACCESS_CHECK_INTERVAL_MS: i64 = 60_000;

/// フォルダーを、起動したときと 1 時間ごとに調べ直し、変更の通知があれば早めに調べる。
#[derive(Debug, Default)]
pub struct ScanSchedule {
    scanned_at: Option<i64>,
    access_checked_at: Option<i64>,
}

impl ScanSchedule {
    /// フォルダーを開けるかを確認する時期なら真を返す
    pub fn begin_access_check(&mut self, now: i64) -> bool {
        let is_due = self.access_checked_at.is_none_or(|at| now - at >= ACCESS_CHECK_INTERVAL_MS);
        if is_due {
            self.access_checked_at = Some(now);
        }
        is_due
    }

    /// 調べる時期なら真を返し、調べたものとして数える。`is_wanted` なら、間隔を空けずに調べる。
    /// `take_changed` は、調べられるときだけ呼ぶ
    pub fn begin(&mut self, now: i64, is_wanted: bool, take_changed: impl FnOnce() -> bool) -> bool {
        let is_due = is_wanted || self.scanned_at.is_none_or(|at| {
            let since = now - at;
            since >= FULL_SCAN_INTERVAL_MS || (since >= CHANGE_SCAN_INTERVAL_MS && take_changed())
        });
        if is_due {
            self.scanned_at = Some(now);
        }
        is_due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_access_every_minute() {
        let mut schedule = ScanSchedule::default();
        let due: Vec<bool> = [0, 59_999, 60_000, 60_001].map(|now| schedule.begin_access_check(now)).into();
        assert_eq!(due, [true, false, true, false]);
    }

    #[test]
    fn scans_every_hour_and_soon_after_a_change() {
        let mut schedule = ScanSchedule::default();
        assert!(schedule.begin(0, false, || false));
        assert!(!schedule.begin(9_999, false, || panic!("変更の通知を捨てました")));
        assert!(!schedule.begin(10_000, false, || false));
        assert!(schedule.begin(10_000, false, || true));
        assert!(!schedule.begin(3_609_999, false, || false));
        assert!(schedule.begin(3_610_000, false, || false));
        assert!(schedule.begin(3_610_001, true, || false));
    }
}
