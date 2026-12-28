use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use super::day_summary::DaySummary;
use super::task::{Task, TaskList};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceivedDay {
    pub received_at: DateTime<Utc>,
    pub summary: DaySummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceivedList {
    pub received_at: DateTime<Utc>,
    pub analyzed_until: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct HeldTask {
    task: Task,
    /// 変更の応答で受け取った順番。一覧で受け取ったものは 0
    applied: u64,
}

/// 一覧の取得を始めた時点。その後に反映された変更を、古い一覧で上書きしないために使う。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchStarted(u64);

/// 最後に受け取った結果（INV-0316-LAST-RESULT）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ReceivedResults {
    days: BTreeMap<NaiveDate, ReceivedDay>,
    lists: BTreeMap<NaiveDate, ReceivedList>,
    tasks: BTreeMap<String, HeldTask>,
    applied: u64,
}

impl ReceivedResults {
    pub fn fetch_started(&self) -> FetchStarted {
        FetchStarted(self.applied)
    }

    pub fn store_day(&mut self, summary: DaySummary, received_at: DateTime<Utc>) {
        self.days.insert(summary.date, ReceivedDay { received_at, summary });
    }

    pub fn day(&self, date: NaiveDate) -> Option<&ReceivedDay> {
        self.days.get(&date)
    }

    pub fn store_list(
        &mut self,
        date: NaiveDate,
        list: TaskList,
        started: FetchStarted,
        received_at: DateTime<Utc>,
    ) {
        let listed: Vec<&str> = list.tasks.iter().map(|t| t.task_id.as_str()).collect();
        // この日の一覧から無くなった作業を除く。取得を始めた後に反映されたものは残す
        self.tasks.retain(|id, held| {
            !held.task.is_listed_on(date) || held.applied > started.0 || listed.contains(&id.as_str())
        });
        self.lists.insert(date, ReceivedList { received_at, analyzed_until: list.analyzed_until });
        for task in list.tasks {
            let newer_is_held = self
                .tasks
                .get(&task.task_id)
                .is_some_and(|held| held.applied > started.0 || held.task.change_number > task.change_number);
            if !newer_is_held {
                self.tasks.insert(task.task_id.clone(), HeldTask { task, applied: 0 });
            }
        }
    }

    pub fn list(&self, date: NaiveDate) -> Option<&ReceivedList> {
        self.lists.get(&date)
    }

    /// 変更を送った応答の作業を反映する。
    pub fn store_applied(&mut self, task: Task) {
        self.applied += 1;
        let held = self.tasks.get(&task.task_id);
        if held.is_none_or(|h| h.task.change_number <= task.change_number) {
            self.tasks.insert(task.task_id.clone(), HeldTask { task, applied: self.applied });
        }
    }

    pub fn task(&self, task_id: &str) -> Option<&Task> {
        self.tasks.get(task_id).map(|h| &h.task)
    }

    pub fn tasks(&self) -> impl Iterator<Item = &Task> {
        self.tasks.values().map(|h| &h.task)
    }
}
