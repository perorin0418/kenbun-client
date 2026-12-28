use crate::retrospect::domain::carried_values::{Task, TaskOrigin, TaskState};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};


/// 利用者が行った変更。変更した後の内容のすべてを持つ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskChange {
    pub task_id: String,
    /// 送信と保管が付ける。付ける前は 0
    pub change_number: u64,
    pub title: String,
    pub note: String,
    pub planned_date: NaiveDate,
    pub state: TaskState,
    pub created_at: DateTime<Utc>,
}

impl TaskChange {
    /// 変更を重ねた作業。サーバーにまだ無い作業は、利用者が追加したもの。
    pub fn overlay(&self, base: Option<&Task>) -> Task {
        Task {
            task_id: self.task_id.clone(),
            change_number: self.change_number,
            title: self.title.clone(),
            note: self.note.clone(),
            planned_date: self.planned_date,
            state: self.state,
            origin: base.map_or(TaskOrigin::User, |t| t.origin),
            created_at: self.created_at,
        }
    }
}
