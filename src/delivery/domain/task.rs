use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskOrigin {
    /// 解析が作った候補
    Analysis,
    User,
}

/// やるべき作業 1 件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub task_id: String,
    pub change_number: u64,
    pub title: String,
    pub note: String,
    pub planned_date: NaiveDate,
    pub state: TaskState,
    pub origin: TaskOrigin,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Open,
    Done,
    Dismissed,
}

impl Task {
    /// 公開契約の listTasks と同じ条件：その日の作業と、それより前の未完了の作業。
    pub fn is_listed_on(&self, date: NaiveDate) -> bool {
        self.planned_date == date || (self.planned_date < date && self.state == TaskState::Open)
    }
}

/// ある日のやるべき作業の一覧。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TaskList {
    pub analyzed_until: Option<DateTime<Utc>>,
    pub tasks: Vec<Task>,
}

impl TaskList {
    /// 行う日の早い順、作った日時の早い順、作業の ID の順。
    pub fn sort(tasks: &mut [Task]) {
        tasks.sort_by(|a, b| {
            (a.planned_date, a.created_at, &a.task_id).cmp(&(b.planned_date, b.created_at, &b.task_id))
        });
    }
}
