use crate::delivery::domain::carried_values::TaskChange;
use serde::{Deserialize, Serialize};


/// サーバーが受け付けなかった変更。利用者が確認するまで残す（INV-0311-REJECTED-SHOWN）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedChange {
    pub change: TaskChange,
    pub reason: String,
}

/// 1 つの作業の、まだ反映していない変更。番号の順に 1 つずつ送る（INV-0310-NUMBER）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskChangeQueue {
    task_id: String,
    last_number: u64,
    pending: Vec<TaskChange>,
    rejected: Vec<RejectedChange>,
}

impl TaskChangeQueue {
    pub fn new(task_id: String) -> Self {
        Self { task_id, last_number: 0, pending: Vec::new(), rejected: Vec::new() }
    }

    pub fn task_id(&self) -> &str {
        &self.task_id
    }

    /// 変更に番号を付けて加える。`received_number` は、サーバーから最後に受け取った番号。
    pub fn append(&mut self, mut change: TaskChange, received_number: u64) {
        self.last_number = self.last_number.max(received_number) + 1;
        change.change_number = self.last_number;
        self.pending.push(change);
    }

    pub fn pending(&self) -> &[TaskChange] {
        &self.pending
    }

    pub fn rejected(&self) -> &[RejectedChange] {
        &self.rejected
    }

    pub fn next(&self) -> Option<&TaskChange> {
        self.pending.first()
    }

    /// サーバーが答えた。反映したものと、それより前のものを除く。
    pub fn apply(&mut self, change_number: u64) {
        self.pending.retain(|c| c.change_number > change_number);
    }

    pub fn reject(&mut self, change_number: u64, reason: String) {
        if let Some(index) = self.pending.iter().position(|c| c.change_number == change_number) {
            let change = self.pending.remove(index);
            self.rejected.push(RejectedChange { change, reason });
        }
    }

    pub fn acknowledge_rejected(&mut self, change_number: u64) {
        self.rejected.retain(|r| r.change.change_number != change_number);
    }
}
