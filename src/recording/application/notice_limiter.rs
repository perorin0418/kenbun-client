use std::collections::HashMap;

const ONE_HOUR_MS: i64 = 3_600_000;

/// 同じ種類の通知を、1 時間に 1 回までにする。境目を何度も行き来したときに、通知が続くのを防ぐ。
#[derive(Debug, Default)]
pub struct NoticeLimiter {
    last: HashMap<&'static str, i64>,
}

impl NoticeLimiter {
    pub fn allow(&mut self, kind: &'static str, elapsed_ms: i64) -> bool {
        match self.last.get(kind) {
            Some(last) if elapsed_ms - last < ONE_HOUR_MS => false,
            _ => {
                self.last.insert(kind, elapsed_ms);
                true
            }
        }
    }
}
