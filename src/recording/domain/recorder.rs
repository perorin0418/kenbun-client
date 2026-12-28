use std::collections::{BTreeMap, BTreeSet};

use super::capture_source::{CaptureFailure, CaptureSource};
use super::recording_state::StopReason;
use super::time_base::TimeBase;

/// 理由が変わった結果、記録をどうするか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transition {
    Started,
    Stopped,
    Unchanged,
}

/// 記録するかどうかと、日時の基準を決める。
/// 停止の理由が 1 つも無いときだけ記録する（INV-0101-ALL-REASONS）。
#[derive(Debug)]
pub struct Recorder {
    reasons: BTreeSet<StopReason>,
    /// 記録している間だけ持つ
    base: Option<TimeBase>,
    next_cut: i64,
    /// 記録している間に、取得に失敗しているもの
    failures: BTreeMap<CaptureSource, CaptureFailure>,
}

impl Recorder {
    /// 起動したとき。停止の理由を調べ終えてから、記録を始めるかを決める（POL-0104-STARTUP）。
    pub fn at_startup(reasons: BTreeSet<StopReason>, wall_ms: i64, elapsed_ms: i64) -> Self {
        let mut recorder = Self { reasons, base: None, next_cut: 0, failures: BTreeMap::new() };
        if recorder.reasons.is_empty() {
            recorder.rebase(wall_ms, elapsed_ms);
        }
        recorder
    }

    pub fn is_recording(&self) -> bool {
        self.base.is_some()
    }

    pub fn reasons(&self) -> &BTreeSet<StopReason> {
        &self.reasons
    }

    pub fn base(&self) -> Option<TimeBase> {
        self.base
    }

    pub fn add_reason(&mut self, reason: StopReason) -> Transition {
        self.reasons.insert(reason);
        self.failures.clear();
        if self.base.take().is_some() { Transition::Stopped } else { Transition::Unchanged }
    }

    pub fn remove_reason(&mut self, reason: StopReason, wall_ms: i64, elapsed_ms: i64) -> Transition {
        self.reasons.remove(&reason);
        if self.base.is_none() && self.reasons.is_empty() {
            self.rebase(wall_ms, elapsed_ms);
            Transition::Started
        } else {
            Transition::Unchanged
        }
    }

    // ---- 取得の失敗

    pub fn failures(&self) -> &BTreeMap<CaptureSource, CaptureFailure> {
        &self.failures
    }

    pub fn capture_failed(&mut self, source: CaptureSource, failure: CaptureFailure) {
        if self.is_recording() {
            self.failures.insert(source, failure);
        }
    }

    /// やり直しても失敗した。通知するなら、その名前を返す
    pub fn capture_failed_again(&mut self, source: &CaptureSource, now: i64) -> Option<String> {
        let failure = self.failures.get_mut(source)?;
        failure.failed_again(now).then(|| failure.name().to_string())
    }

    /// やり直して開けた。すぐにまた失敗したら、続けて失敗したと数える
    pub fn capture_resumed(&mut self, source: &CaptureSource, now: i64) {
        if let Some(failure) = self.failures.get_mut(source) {
            failure.resumed(now);
        }
    }

    pub fn forget_recovered(&mut self, now: i64) {
        self.failures.retain(|_, failure| !failure.is_over(now));
    }

    pub fn capture_recovered(&mut self, source: &CaptureSource) {
        self.failures.remove(source);
    }

    /// 日時の基準を、PC の時計に合わせ直す。
    pub fn rebase(&mut self, wall_ms: i64, elapsed_ms: i64) {
        let base = TimeBase::new(wall_ms, elapsed_ms);
        self.next_cut = base.next_cut_after(elapsed_ms);
        self.base = Some(base);
    }

    pub fn clock_changed(&self, wall_ms: i64, elapsed_ms: i64) -> bool {
        self.base.is_some_and(|b| b.clock_changed(wall_ms, elapsed_ms))
    }

    /// 次に区切る時点。今のファイルには、この時点より後の内容を書かない。
    pub fn next_cut(&self) -> i64 {
        self.next_cut
    }

    /// すべての記録を同時に区切る時点が来ていれば、その時点を返す（INV-0109-SAME-CUT）。
    pub fn due_cut(&mut self, elapsed_ms: i64) -> Option<i64> {
        let base = self.base?;
        if elapsed_ms < self.next_cut {
            return None;
        }
        let cut = self.next_cut;
        self.next_cut = base.next_cut_after(cut);
        Some(cut)
    }
}
