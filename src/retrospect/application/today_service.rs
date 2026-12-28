use std::sync::Arc;

use chrono::{DateTime, NaiveDate, Utc};
use uuid::Uuid;

use crate::retrospect::domain::carried_values::{RejectedChange, Task};
use crate::retrospect::domain::day_report::DayReport;
use crate::platform::japan_time::{clock_on, date_text, japan_date};
use crate::retrospect::domain::ports::{ResultDesk, WallClock};
use crate::retrospect::domain::task_board::{BoardItem, TaskBoard};
use crate::retrospect::domain::task_change::TaskChange;
use crate::retrospect::domain::task_item::{InvalidTask, TaskItem};

const REFRESH_INTERVAL_MS: i64 = 300_000;
/// 「元に戻す」を示す長さ
const UNDO_MS: i64 = 20_000;

/// 今日やったことの表示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DayView {
    Report {
        report: DayReport,
        /// 最新でないときだけ、受け取った日時を示す
        received: Option<String>,
    },
    /// まだ受け取っていない。取得の途中
    Loading,
    /// 取得できず、受け取ったことも無い
    Unavailable,
}

/// やるべき作業の表示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TasksView {
    pub items: Vec<BoardItem>,
    /// 最新でないことの説明
    pub stale: Option<String>,
    pub rejected: Vec<RejectedChange>,
}

/// 完了か不要にした直後に示す「元に戻す」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undo {
    before: Task,
    pub message: String,
    until: i64,
    /// この作業で、すでに断られていた変更の数
    rejected: usize,
}

/// 今日の 1 画面の状態と操作。
pub struct TodayService {
    desk: Arc<dyn ResultDesk>,
    clock: Arc<dyn WallClock>,
    /// None なら今日。日付が変わったら、新しい今日になる
    day: Option<NaiveDate>,
    tasks_day: Option<NaiveDate>,
    pub show_dismissed: bool,
    undo: Option<Undo>,
    refreshed_at: Option<i64>,
    /// 前に見たときの日付と、接続していたか
    seen: Option<(NaiveDate, bool)>,
}

impl TodayService {
    pub fn new(desk: Arc<dyn ResultDesk>, clock: Arc<dyn WallClock>) -> Self {
        Self { desk, clock, day: None, tasks_day: None, show_dismissed: false, undo: None, refreshed_at: None, seen: None }
    }

    pub fn today(&self) -> NaiveDate {
        japan_date(self.clock.now())
    }

    pub fn day(&self) -> NaiveDate {
        self.day.unwrap_or_else(|| self.today())
    }

    pub fn tasks_day(&self) -> NaiveDate {
        self.tasks_day.unwrap_or_else(|| self.today())
    }

    pub fn select_day(&mut self, date: NaiveDate) {
        self.day = (date != self.today()).then_some(date);
        self.refresh();
    }

    pub fn select_tasks_day(&mut self, date: NaiveDate) {
        self.tasks_day = (date != self.today()).then_some(date);
        self.undo = None;
        self.refresh();
    }

    /// 画面を閉じたとき。次に開いたときは、今日の内容から始める。
    pub fn back_to_today(&mut self, keep_tasks_day: bool) {
        self.day = None;
        if !keep_tasks_day {
            self.tasks_day = None;
        }
        self.undo = None;
    }

    pub fn refresh(&mut self) {
        self.refreshed_at = Some(self.clock.elapsed_ms());
        self.desk.request_refresh(self.day(), self.tasks_day());
    }

    /// 画面を開いている間、短い間隔で呼ぶ。5 分ごとと、日付が変わったとき、接続が戻ったときに取り直す
    pub fn tick(&mut self) {
        let now = self.clock.elapsed_ms();
        if self.undo.as_ref().is_some_and(|u| u.until <= now || self.rejected_count(&u.before.task_id) > u.rejected) {
            self.undo = None;
        }
        let (today, online) = (self.today(), self.desk.is_online());
        // 選んだ日が今日になったら、次に日付が変わったときも、新しい今日を示す
        self.day = self.day.filter(|day| *day != today);
        self.tasks_day = self.tasks_day.filter(|day| *day != today);
        let before = self.seen.replace((today, online));
        let changed = before.is_some_and(|(date, was_online)| date != today || (online && !was_online));
        if changed || self.refreshed_at.is_none_or(|last| now - last >= REFRESH_INTERVAL_MS) {
            self.refresh();
        }
    }

    pub fn day_view(&self) -> DayView {
        let outdated = !self.desk.is_online() || self.desk.is_day_outdated(self.day());
        match self.desk.day(self.day()) {
            Some((received_at, summary)) => DayView::Report {
                report: DayReport::new(&summary),
                received: outdated.then(|| self.received_text(received_at)),
            },
            None if outdated => DayView::Unavailable,
            None => DayView::Loading,
        }
    }

    pub fn tasks_view(&self) -> TasksView {
        let received = self.desk.list_received_at(self.tasks_day());
        let stale = match received {
            Some(_) if self.desk.is_online() && !self.desk.is_list_outdated(self.tasks_day()) => None,
            Some(at) => Some(self.received_text(at)),
            None => Some("この日の一覧を受け取っていないため、最新ではありません".into()),
        };
        TasksView {
            items: self.board().show(self.tasks_day(), self.show_dismissed),
            stale,
            rejected: self.desk.rejected_changes(),
        }
    }

    pub fn undo(&self) -> Option<&Undo> {
        self.undo.as_ref()
    }

    fn rejected_count(&self, task_id: &str) -> usize {
        self.desk.rejected_changes().iter().filter(|r| r.change.task_id == task_id).count()
    }

    // ---- やるべき作業の操作。できなかったときは、利用者に示す文を返す

    /// 行う日を選ばなければ、表示している日にする。
    pub fn add(&mut self, title: &str, note: &str, date: Option<NaiveDate>) -> Result<(), String> {
        let date = date.unwrap_or_else(|| self.tasks_day());
        let id = Uuid::new_v4().to_string();
        self.send(TaskItem::add(id, title, note, date, self.clock.now()))?;
        self.undo = None;
        Ok(())
    }

    pub fn edit(&mut self, task_id: &str, title: &str, note: &str, date: NaiveDate) -> Result<(), String> {
        let task = self.task(task_id)?;
        self.send(TaskItem::of(&task).edit(title, note, date))?;
        self.undo = None;
        Ok(())
    }

    pub fn complete(&mut self, task_id: &str) -> Result<(), String> {
        let task = self.task(task_id)?;
        let change = TaskItem::of(&task).complete(self.today());
        self.close(task, change, "完了にしました")
    }

    pub fn dismiss(&mut self, task_id: &str) -> Result<(), String> {
        let task = self.task(task_id)?;
        let change = TaskItem::of(&task).dismiss(self.today());
        self.close(task, change, "不要にしました")
    }

    pub fn reopen(&mut self, task_id: &str) -> Result<(), String> {
        let task = self.task(task_id)?;
        self.send(TaskItem::of(&task).reopen())?;
        self.undo = None;
        Ok(())
    }

    pub fn undo_last(&mut self) -> Result<(), String> {
        let Some(undo) = &self.undo else { return Ok(()) };
        let task = self.task(&undo.before.task_id)?;
        self.send(TaskItem::of(&task).undo(&undo.before))?;
        // 保存できなかったときは、もう一度選べるように残す
        self.undo = None;
        Ok(())
    }

    pub fn acknowledge_rejected(&mut self, task_id: &str, change_number: u64) {
        self.desk.acknowledge_rejected(task_id, change_number);
    }

    fn close(
        &mut self,
        before: Task,
        change: Result<TaskChange, InvalidTask>,
        done: &str,
    ) -> Result<(), String> {
        let moved_to_today = change
            .as_ref()
            .is_ok_and(|c| c.planned_date != before.planned_date && self.tasks_day() != c.planned_date);
        self.send(change)?;
        let mut message = format!("「{}」を{done}", before.title);
        if moved_to_today {
            message.push_str("。今日の一覧に移りました");
        }
        let until = self.clock.elapsed_ms() + UNDO_MS;
        let rejected = self.rejected_count(&before.task_id);
        self.undo = Some(Undo { before, message, until, rejected });
        Ok(())
    }

    fn send(&self, change: Result<TaskChange, InvalidTask>) -> Result<(), String> {
        let change = change.map_err(|e| invalid_text(e).to_string())?;
        self.desk.change(change).map_err(|e| format!("保存できませんでした。{e}"))
    }

    fn board(&self) -> TaskBoard {
        // 先に変更を読む。逆にすると、間に反映された変更が、どちらにも入らない
        let pending = self.desk.pending_changes();
        TaskBoard::new(&self.desk.tasks(), &pending)
    }

    fn task(&self, task_id: &str) -> Result<Task, String> {
        self.board().task(task_id).cloned().ok_or_else(|| "この作業は、もうありません".to_string())
    }

    fn received_text(&self, at: DateTime<Utc>) -> String {
        let date = japan_date(at);
        let time = clock_on(date, at);
        let reason = if self.desk.is_online() { "最新の内容を受け取れませんでした" } else { "接続できません" };
        if date == self.today() {
            format!("{reason}。{time} に受け取った内容です")
        } else {
            format!("{reason}。{} {time} に受け取った内容です", date_text(date))
        }
    }
}

fn invalid_text(e: InvalidTask) -> &'static str {
    match e {
        InvalidTask::TitleRequired => "題名を入力してください",
        InvalidTask::TitleTooLong => "題名は 200 字までです",
        InvalidTask::NoteTooLong => "補足は 4,000 字までです",
        InvalidTask::NotAllowed(_) => "未完了に戻してから操作してください",
    }
}
