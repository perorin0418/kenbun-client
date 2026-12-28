const CLEAN_UP_INTERVAL_MS: i64 = 60_000;
const STATUS_INTERVAL_MS: i64 = 3_600_000;

/// 空き容量の確認と削除を 1 分ごと、サーバーの状態の確認を 1 時間ごとに行う。
#[derive(Debug, Default)]
pub struct DeliverySchedule {
    cleaned_up_at: Option<i64>,
    asked_status_at: Option<i64>,
}

impl DeliverySchedule {
    /// 行う時期なら真を返し、行ったものとして数える
    pub fn begin_clean_up(&mut self, now: i64) -> bool {
        begin(&mut self.cleaned_up_at, now, CLEAN_UP_INTERVAL_MS)
    }

    pub fn begin_status(&mut self, now: i64) -> bool {
        begin(&mut self.asked_status_at, now, STATUS_INTERVAL_MS)
    }
}

fn begin(last: &mut Option<i64>, now: i64, interval: i64) -> bool {
    let is_due = last.is_none_or(|at| now - at >= interval);
    if is_due {
        *last = Some(now);
    }
    is_due
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_work_has_its_own_interval() {
        let mut schedule = DeliverySchedule::default();
        assert!(schedule.begin_clean_up(5) && schedule.begin_status(5));
        assert!(!schedule.begin_clean_up(60_004));
        assert!(schedule.begin_clean_up(60_005));
        assert!(!schedule.begin_status(3_600_004));
        assert!(schedule.begin_status(3_600_005));
    }
}
