/// 記録するもの。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum CaptureSource {
    /// モニターの、接続し直しても変わらない識別子
    Screen(String),
    Speaker,
    Microphone,
}

/// 取得に失敗しているもの。間隔を空けてやり直す。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureFailure {
    name: String,
    /// どの機器で失敗したか。機器を調べられなかったときは None
    device: Option<String>,
    next_retry: i64,
    attempts: u32,
    /// やり直して開けた時点。しばらく続くまでは、回復したとはみなさない
    resumed_at: Option<i64>,
}

impl CaptureFailure {
    const RETRY_INTERVAL_MS: i64 = 10_000;
    const NOTIFY_AFTER_ATTEMPTS: u32 = 3;

    pub fn new(name: String, device: Option<String>, now: i64) -> Self {
        Self { name, device, next_retry: now + Self::RETRY_INTERVAL_MS, attempts: 0, resumed_at: None }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn device(&self) -> Option<&str> {
        self.device.as_deref()
    }

    pub fn is_retry_due(&self, now: i64) -> bool {
        self.resumed_at.is_none() && self.next_retry <= now
    }

    pub fn resumed(&mut self, now: i64) {
        self.resumed_at = Some(now);
    }

    /// 開けただけで、まだ回復したか分からない
    pub fn is_resumed(&self) -> bool {
        self.resumed_at.is_some()
    }

    /// 開き直してから、やり直す間隔だけ続いた
    pub fn is_over(&self, now: i64) -> bool {
        self.resumed_at.is_some_and(|at| now - at >= Self::RETRY_INTERVAL_MS)
    }

    /// やり直しても失敗した。通知する回数に達したときだけ真を返す
    pub fn failed_again(&mut self, now: i64) -> bool {
        self.attempts += 1;
        self.resumed_at = None;
        self.next_retry = now + Self::RETRY_INTERVAL_MS;
        self.attempts == Self::NOTIFY_AFTER_ATTEMPTS
    }
}
