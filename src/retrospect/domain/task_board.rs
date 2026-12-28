use std::collections::BTreeMap;

use chrono::NaiveDate;

use crate::retrospect::domain::carried_values::{Task, TaskList, TaskState};
use super::task_change::TaskChange;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardItem {
    pub task: Task,
    /// 前の日から残っている
    pub carried_over: bool,
}

/// やるべき作業の一覧。受け取った作業に、まだ反映していない変更を重ねて作る（INV-0404-OVERLAY）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TaskBoard {
    tasks: BTreeMap<String, Task>,
}

impl TaskBoard {
    /// `pending` は、作業ごとに変更の番号の順に並んでいるもの。
    pub fn new<'a>(
        received: impl IntoIterator<Item = &'a Task>,
        pending: impl IntoIterator<Item = &'a TaskChange>,
    ) -> Self {
        let mut tasks: BTreeMap<String, Task> =
            received.into_iter().map(|t| (t.task_id.clone(), t.clone())).collect();
        for change in pending {
            let task = change.overlay(tasks.get(&change.task_id));
            tasks.insert(change.task_id.clone(), task);
        }
        Self { tasks }
    }

    pub fn task(&self, task_id: &str) -> Option<&Task> {
        self.tasks.get(task_id)
    }

    /// 不要にした作業は、表示に切り替えたときだけ出す（INV-0405-HIDE-DISMISSED）。
    pub fn show(&self, date: NaiveDate, with_dismissed: bool) -> Vec<BoardItem> {
        let mut tasks: Vec<Task> = self
            .tasks
            .values()
            .filter(|t| t.is_listed_on(date) && (with_dismissed || t.state != TaskState::Dismissed))
            .cloned()
            .collect();
        TaskList::sort(&mut tasks);
        tasks
            .into_iter()
            .map(|task| BoardItem { carried_over: task.planned_date < date, task })
            .collect()
    }
}
