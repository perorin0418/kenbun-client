use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// 取得できない状態がこの長さまでなら、一時的な失敗とみなす
const FAILURE_LIMIT: Duration = Duration::from_secs(10);

/// 取得できなくなり始めた時刻と、最後に取得できなかった時刻
#[derive(Debug, Clone, Copy)]
struct Failing {
    since: Instant,
    last: Instant,
}

/// ID を取得できたことのある、いまの名前。
#[derive(Debug)]
pub struct MonitorIds(BTreeMap<String, Option<Failing>>);

impl MonitorIds {
    pub const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// モニターを区別する ID。一時的に取得できないだけなら None。
    /// 仮想のモニターなど、ID の無いものは、いまの名前で区別する
    pub fn identify(&mut self, id: String, name: &str, now: Instant) -> Option<String> {
        if !id.is_empty() {
            self.0.insert(name.to_string(), None);
            return Some(id);
        }
        let Some(failing) = self.0.get_mut(name) else { return Some(name.to_string()) };
        // 記録を停止していた間は調べていないので、間が空いていたら数え直す
        let since = failing.filter(|f| now - f.last < FAILURE_LIMIT).map_or(now, |f| f.since);
        if now - since < FAILURE_LIMIT {
            *failing = Some(Failing { since, last: now });
            return None;
        }
        self.0.remove(name);
        Some(name.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_failure_is_not_taken_for_another_monitor() {
        let start = Instant::now();
        let mut ids = MonitorIds::new();
        let mut at = |seconds: u64, id: &str| {
            ids.identify(id.into(), "DISPLAY1", start + Duration::from_secs(seconds))
        };
        assert_eq!(at(0, "monitor-a").as_deref(), Some("monitor-a"));
        // 1 時間ロックした後の最初の失敗も、一時的な失敗とみなす
        assert_eq!(at(3_600, ""), None);
        assert_eq!(at(3_605, "monitor-a").as_deref(), Some("monitor-a"));
        assert_eq!((at(3_700, ""), at(3_705, "")), (None, None));
        // 失敗の途中で記録が止まったら、数え直す
        assert_eq!((at(7_200, ""), at(7_209, "")), (None, None));
        assert_eq!(at(7_210, "").as_deref(), Some("DISPLAY1"));
        assert_eq!(at(7_211, "").as_deref(), Some("DISPLAY1"));
    }

    #[test]
    fn monitor_without_an_id_is_known_by_its_name() {
        assert_eq!(MonitorIds::new().identify(String::new(), "DISPLAY9", Instant::now()).as_deref(), Some("DISPLAY9"));
    }
}
