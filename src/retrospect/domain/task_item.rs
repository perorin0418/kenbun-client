use chrono::{DateTime, NaiveDate, Utc};

use crate::retrospect::domain::carried_values::{Task, TaskState};
use super::task_change::TaskChange;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidTask {
    TitleRequired,
    /// 題名は 200 字まで
    TitleTooLong,
    /// 補足は 4,000 字まで
    NoteTooLong,
    /// 今の状態ではできない操作
    NotAllowed(TaskState),
}

/// やるべき作業への、利用者の操作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskItem {
    current: TaskChange,
}

impl TaskItem {
    pub const TITLE_MAX: usize = 200;
    pub const NOTE_MAX: usize = 4_000;

    pub fn of(task: &Task) -> Self {
        Self {
            current: TaskChange {
                task_id: task.task_id.clone(),
                change_number: task.change_number,
                title: task.title.clone(),
                note: task.note.clone(),
                planned_date: task.planned_date,
                state: task.state,
                created_at: task.created_at,
            },
        }
    }

    pub fn add(
        task_id: String,
        title: &str,
        note: &str,
        planned_date: NaiveDate,
        now: DateTime<Utc>,
    ) -> Result<TaskChange, InvalidTask> {
        let (title, note) = checked(title, note)?;
        Ok(TaskChange {
            task_id,
            change_number: 0,
            title,
            note,
            planned_date,
            state: TaskState::Open,
            created_at: now,
        })
    }

    pub fn edit(&self, title: &str, note: &str, planned_date: NaiveDate) -> Result<TaskChange, InvalidTask> {
        self.require(&[TaskState::Open])?;
        let (title, note) = checked(title, note)?;
        Ok(TaskChange { title, note, planned_date, ..self.current.clone() })
    }

    pub fn complete(&self, today: NaiveDate) -> Result<TaskChange, InvalidTask> {
        self.require(&[TaskState::Open])?;
        Ok(self.closed(TaskState::Done, today))
    }

    pub fn dismiss(&self, today: NaiveDate) -> Result<TaskChange, InvalidTask> {
        self.require(&[TaskState::Open, TaskState::Done])?;
        Ok(self.closed(TaskState::Dismissed, today))
    }

    pub fn reopen(&self) -> Result<TaskChange, InvalidTask> {
        self.require(&[TaskState::Done, TaskState::Dismissed])?;
        Ok(TaskChange { state: TaskState::Open, ..self.current.clone() })
    }

    /// 完了か不要にした直後の「元に戻す」。未完了に戻し、行う日も操作の前に戻す。
    pub fn undo(&self, before: &Task) -> Result<TaskChange, InvalidTask> {
        Ok(TaskChange { planned_date: before.planned_date, ..self.reopen()? })
    }

    /// 前の日から残っていた作業は、操作した日の作業にする（INV-0402-CLOSE-TODAY）。
    fn closed(&self, state: TaskState, today: NaiveDate) -> TaskChange {
        let carried = self.current.state == TaskState::Open && self.current.planned_date < today;
        let planned_date = if carried { today } else { self.current.planned_date };
        TaskChange { state, planned_date, ..self.current.clone() }
    }

    fn require(&self, states: &[TaskState]) -> Result<(), InvalidTask> {
        if states.contains(&self.current.state) {
            Ok(())
        } else {
            Err(InvalidTask::NotAllowed(self.current.state))
        }
    }
}

fn checked(title: &str, note: &str) -> Result<(String, String), InvalidTask> {
    let title = title.trim();
    if title.is_empty() {
        Err(InvalidTask::TitleRequired)
    } else if title.chars().count() > TaskItem::TITLE_MAX {
        Err(InvalidTask::TitleTooLong)
    } else if note.chars().count() > TaskItem::NOTE_MAX {
        Err(InvalidTask::NoteTooLong)
    } else {
        Ok((title.to_string(), note.to_string()))
    }
}
