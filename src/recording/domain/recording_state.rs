use std::collections::BTreeSet;

/// 記録を停止する理由。同時に複数あり得る（INV-0101-ALL-REASONS）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StopReason {
    PausedByUser,
    ScreenLocked,
    Sleeping,
    StorageShortage,
    /// 更新やアンインストールの準備
    PreparingUpkeep,
    /// 鍵の切り替えの準備
    PreparingKeySwitch,
}

impl StopReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::PausedByUser => "一時停止しています",
            Self::ScreenLocked => "画面がロックされています",
            Self::Sleeping => "PC がスリープしています",
            Self::StorageShortage => "空き容量が不足しています",
            Self::PreparingUpkeep => "更新かアンインストールの準備をしています",
            Self::PreparingKeySwitch => "鍵の切り替えの準備をしています",
        }
    }
}

/// アイコンに出す 3 つの表示（INV-0104-VISIBLE）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Indicator {
    Recording,
    PartiallyRecording,
    Stopped,
}

/// 記録中か、停止しているか。停止の理由と、記録できていないものも示す。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RecordingState {
    pub stop_reasons: BTreeSet<StopReason>,
    /// 記録できていないものの名前（例：モニター 2）
    pub failing: Vec<String>,
    /// 記録できているものの数
    pub active: usize,
}

impl RecordingState {
    pub fn indicator(&self) -> Indicator {
        if !self.stop_reasons.is_empty() || self.all_failed() {
            Indicator::Stopped
        } else if self.failing.is_empty() {
            Indicator::Recording
        } else {
            Indicator::PartiallyRecording
        }
    }

    /// 停止の理由が無いのに、何も記録できていない
    pub fn all_failed(&self) -> bool {
        self.stop_reasons.is_empty() && self.active == 0
    }

    /// 利用者に示す理由。停止の理由がすべて入る。
    pub fn explanations(&self) -> Vec<String> {
        let mut out: Vec<String> =
            self.stop_reasons.iter().map(|r| r.label().to_string()).collect();
        if self.all_failed() {
            out.push("画面と音のすべてを記録できていません".to_string());
        }
        if self.stop_reasons.is_empty() {
            out.extend(self.failing.iter().map(|name| format!("{name}を記録できていません")));
        }
        out
    }
}
