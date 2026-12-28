use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::delivery::domain::ports::SourceControl;
use crate::recording::application::recording_service::RecordingService;
use crate::recording::domain::recording_state::StopReason;
use crate::upkeep::domain::ports::SourceStop;

#[derive(Debug, Default)]
struct State {
    for_key_switch: bool,
    for_upkeep: bool,
    applied_key_switch: bool,
    applied_upkeep: bool,
    recording_prepared: bool,
    collection_stopped: bool,
    clear_history: bool,
}

/// 記録と資料の収集への、停止と再開の依頼。
///
/// 依頼は印を付けるだけで、記録と収集のスレッドがそれぞれ従う。依頼する側が、
/// 相手の処理が終わるのを、ほかのロックを持ったまま待たないようにするため。
#[derive(Debug, Default)]
pub struct StopRequests(Mutex<State>);

impl StopRequests {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn apply_to_recording(&self, recording: &mut RecordingService) {
        let (key_switch, upkeep, applied_key_switch, applied_upkeep) = {
            let s = self.state();
            (s.for_key_switch, s.for_upkeep, s.applied_key_switch, s.applied_upkeep)
        };
        for (wanted, applied, reason) in [
            (key_switch, applied_key_switch, StopReason::PreparingKeySwitch),
            (upkeep, applied_upkeep, StopReason::PreparingUpkeep),
        ] {
            match (wanted, applied) {
                (true, false) => recording.prepare(reason),
                (false, true) => recording.cancel_preparation(reason),
                _ => {}
            }
        }
        let prepared = recording.is_prepared();
        let mut s = self.state();
        s.applied_key_switch = key_switch;
        s.applied_upkeep = upkeep;
        s.recording_prepared = prepared;
    }

    /// 停止してほしいかと、履歴を削除するか。別々に読むと、間に切り替えが終わって、古い履歴のまま再開する
    pub fn take_collection_requests(&self) -> (bool, bool) {
        let mut s = self.state();
        (s.for_key_switch || s.for_upkeep, std::mem::take(&mut s.clear_history))
    }

    pub fn wants_collection_stopped(&self) -> bool {
        let s = self.state();
        s.for_key_switch || s.for_upkeep
    }

    pub fn collection_is(&self, stopped: bool) {
        self.state().collection_stopped = stopped;
    }

    /// 履歴を削除できなかった。次にもう一度削除する
    pub fn clear_history_again(&self) {
        self.state().clear_history = true;
    }
}

impl SourceControl for StopRequests {
    fn stop(&self) {
        self.state().for_key_switch = true;
    }
    fn is_stopped(&self) -> bool {
        let s = self.state();
        s.for_key_switch && s.applied_key_switch && s.recording_prepared && s.collection_stopped
    }
    fn is_holding(&self) -> bool {
        !self.state().recording_prepared
    }
    fn resume(&self) {
        self.state().for_key_switch = false;
    }
    fn clear_collection_history(&self) {
        self.state().clear_history = true;
    }
}

impl SourceStop for StopRequests {
    fn stop(&self) {
        self.state().for_upkeep = true;
    }
    fn is_handed_over(&self) -> bool {
        let s = self.state();
        s.for_upkeep && s.applied_upkeep && s.recording_prepared && s.collection_stopped
    }
    fn resume(&self) {
        self.state().for_upkeep = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 記録だけでなく、資料の収集も停止するまで、更新を始めない（INV-0503-FILES-CLOSED）
    #[test]
    fn upkeep_waits_for_both_recording_and_collection() {
        let stops = StopRequests::default();
        SourceStop::stop(&stops);
        {
            let mut s = stops.state();
            s.applied_upkeep = true;
            s.recording_prepared = true;
        }
        assert!(stops.wants_collection_stopped() && !stops.is_handed_over());
        stops.collection_is(true);
        assert!(stops.is_handed_over());
        SourceStop::resume(&stops);
        assert!(!stops.is_handed_over() && !stops.wants_collection_stopped());
    }
}
