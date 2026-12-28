use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, NaiveDate, Utc};

use super::search_service::{SearchOutcome, search};
use super::today_service::{DayView, TodayService};
use crate::delivery::application::fake_world::{Fake, answered, at};
use crate::delivery::application::result_service::ResultService;
use crate::delivery::application::shipping_service::LinkState;
use crate::delivery::domain::day_summary::{Activity, AnalysisState, DaySummary};
use crate::delivery::domain::ports::{DeliveryNotice, KenbunServer, Stopwatch};
use crate::delivery::domain::search_result::{SearchHit, SearchResult};
use crate::delivery::domain::task::{Task, TaskOrigin, TaskState};
use crate::delivery::domain::task_change_queue::RejectedChange;
use crate::platform::japan_time::date_text;
use crate::delivery::application::search;
use crate::delivery::domain::search_result::SearchError;
use crate::retrospect::domain::ports::{ResultDesk, WallClock};
use crate::retrospect::domain::search_query::SearchQuery;
use crate::retrospect::domain::task_change::TaskChange;

/// 送信と保管を、模擬サーバーにつないだもの。取り直しは `sync` で行う。
struct Desk {
    fake: Fake,
    results: Mutex<ResultService>,
    online: Mutex<bool>,
    wanted: Mutex<Option<(NaiveDate, NaiveDate)>>,
    /// 次に何かを読んだ直後に、変更の送信を割り込ませる
    applies_between: Mutex<bool>,
}

impl Desk {
    fn results(&self) -> MutexGuard<'_, ResultService> {
        self.results.lock().unwrap()
    }

    fn seen(&self, link: LinkState) {
        *self.online.lock().unwrap() = link == LinkState::Online;
    }

    fn interrupt(&self) {
        if std::mem::take(&mut *self.applies_between.lock().unwrap()) {
            self.send_changes();
        }
    }

    fn send_changes(&self) {
        loop {
            let changes = self.results().next_changes();
            if changes.is_empty() {
                return;
            }
            for change in changes {
                let result = self.fake.put_task(&change);
                let link = self.results().finish_change(&change, result);
                self.seen(link);
            }
        }
    }

    fn fetch(&self) {
        let Some((day, tasks)) = self.wanted.lock().unwrap().take() else { return };
        let fetch = self.results().begin_fetch(day, tasks);
        let fetched = fetch.run(&self.fake);
        let link = self.results().finish_fetch(fetched);
        self.seen(link);
    }
}

impl ResultDesk for Desk {
    fn day(&self, date: NaiveDate) -> Option<(DateTime<Utc>, DaySummary)> {
        self.results().day(date).map(|d| (d.received_at, d.summary.clone()))
    }
    fn list_received_at(&self, date: NaiveDate) -> Option<DateTime<Utc>> {
        self.results().list(date).map(|l| l.received_at)
    }
    fn tasks(&self) -> Vec<Task> {
        let tasks = self.results().tasks().cloned().collect();
        self.interrupt();
        tasks
    }
    fn pending_changes(&self) -> Vec<TaskChange> {
        let changes = self.results().pending_changes().cloned().collect();
        self.interrupt();
        changes
    }
    fn rejected_changes(&self) -> Vec<RejectedChange> {
        self.results().rejected_changes().cloned().collect()
    }
    fn change(&self, change: TaskChange) -> Result<(), String> {
        self.results().change(change)
    }
    fn acknowledge_rejected(&self, task_id: &str, change_number: u64) {
        self.results().acknowledge_rejected(task_id, change_number);
    }
    fn is_online(&self) -> bool {
        *self.online.lock().unwrap()
    }
    fn is_day_outdated(&self, date: NaiveDate) -> bool {
        self.results().is_day_outdated(date)
    }
    fn is_list_outdated(&self, date: NaiveDate) -> bool {
        self.results().is_list_outdated(date)
    }
    fn request_refresh(&self, day: NaiveDate, tasks: NaiveDate) {
        *self.wanted.lock().unwrap() = Some((day, tasks));
    }
    fn search(&self, query: &SearchQuery) -> Result<SearchResult, SearchError> {
        search::search(&self.fake, query).1
    }
}

impl WallClock for Fake {
    fn now(&self) -> DateTime<Utc> {
        Stopwatch::now(self)
    }
    fn elapsed_ms(&self) -> i64 {
        Stopwatch::elapsed_ms(self)
    }
}

struct App {
    fake: Fake,
    desk: Arc<Desk>,
    today: TodayService,
}

impl App {
    fn at(now: &str) -> Self {
        let fake = Fake::new();
        fake.world().now = at(now);
        Self::boot(fake)
    }

    fn boot(fake: Fake) -> Self {
        let desk = Arc::new(Desk {
            results: Mutex::new(fake.open_results()),
            fake: fake.clone(),
            online: Mutex::new(true),
            wanted: Mutex::new(None),
            applies_between: Mutex::new(false),
        });
        let today = TodayService::new(desk.clone(), Arc::new(fake.clone()));
        Self { fake, desk, today }
    }

    /// 変更を送り、一覧を取り直す
    fn sync(&mut self) {
        self.desk.send_changes();
        self.today.refresh();
        self.desk.fetch();
    }

    fn offline(&mut self) {
        self.fake.world().offline = true;
        self.sync();
    }

    fn back_online(&mut self) {
        self.fake.world().offline = false;
        self.desk.results().send_now();
        self.sync();
    }

    fn has(&self, id: &str, created: &str, planned: &str, state: TaskState) {
        let task = Task {
            task_id: id.into(),
            change_number: 0,
            title: format!("作業 {id}"),
            note: String::new(),
            planned_date: date(planned),
            state,
            origin: TaskOrigin::Analysis,
            created_at: at(created),
        };
        self.fake.world().tasks.insert(id.into(), task);
    }

    /// 1 月 5 日から残っている作業 x があり、今は 1 月 6 日
    fn with_carried() -> Self {
        let mut app = Self::at("2026-01-06T10:00:00+09:00");
        app.has("x", "2026-01-05T09:00:00+09:00", "2026-01-05", TaskState::Open);
        app.sync();
        app
    }

    fn titles(&self) -> Vec<String> {
        self.today.tasks_view().items.into_iter().map(|i| i.task.title).collect()
    }

    fn tasks(&self) -> Vec<Task> {
        self.today.tasks_view().items.into_iter().map(|i| i.task).collect()
    }

    fn activities(&self, day: &str, state: AnalysisState, until: Option<&str>, times: &[(&str, &str)]) {
        let activities = times
            .iter()
            .enumerate()
            .map(|(i, (from, to))| Activity {
                activity_id: format!("{day}-{i}"),
                started_at: at(from),
                ended_at: at(to),
                title: format!("題名 {i}"),
                description: format!("説明 {i}"),
            })
            .collect();
        let summary =
            DaySummary { date: date(day), analysis_state: state, analyzed_until: until.map(at), activities };
        self.fake.world().days.insert(date(day), summary);
    }

    fn report(&self) -> crate::retrospect::domain::day_report::DayReport {
        match self.today.day_view() {
            DayView::Report { report, .. } => report,
            other => panic!("内容がありません：{other:?}"),
        }
    }
}

fn date(text: &str) -> NaiveDate {
    text.parse().unwrap()
}

const TWO: [(&str, &str); 2] = [
    ("2026-01-05T09:00:00+09:00", "2026-01-05T10:00:00+09:00"),
    ("2026-01-05T10:00:00+09:00", "2026-01-05T11:30:00+09:00"),
];

// ---- FEAT-0005-DAY

#[test]
fn ac_0005_03_dates_are_separate() {
    let mut app = App::at("2026-01-05T18:00:00+09:00");
    app.activities("2026-01-05", AnalysisState::UpToDate, None, &TWO);
    app.has("t", "2026-01-05T09:00:00+09:00", "2026-01-06", TaskState::Open);
    app.sync();
    app.today.select_tasks_day(date("2026-01-06"));
    app.sync();
    println!("実際: 行った作業の日={}、作業の日={}、作業={:?}", app.today.day(), app.today.tasks_day(), app.titles());
    assert_eq!((app.today.day(), app.today.tasks_day()), (date("2026-01-05"), date("2026-01-06")));
    assert_eq!((app.report().activities().len(), app.titles()), (2, vec!["作業 t".to_string()]));
}

#[test]
fn ac_0005_05_today_matches_server() {
    let mut app = App::at("2026-01-05T18:00:00+09:00");
    let three = [TWO[0], TWO[1], ("2026-01-05T13:00:00+09:00", "2026-01-05T13:05:00+09:00")];
    app.activities("2026-01-05", AnalysisState::UpToDate, None, &three);
    app.sync();
    let report = app.report();
    let ranges: Vec<_> = report.activities().iter().map(|a| report.time_range(a)).collect();
    println!("実際: {ranges:?}、{:?}", report.activities());
    assert_eq!(report.activities(), app.fake.world().days[&date("2026-01-05")].activities);
    assert_eq!(ranges, ["9:00 〜 10:00", "10:00 〜 11:30", "13:00 〜 13:05"]);
}

#[test]
fn ac_0005_06_previous_day() {
    let mut app = App::at("2026-01-06T10:00:00+09:00");
    app.activities("2026-01-05", AnalysisState::UpToDate, None, &TWO);
    app.sync();
    app.today.select_day(date("2026-01-05"));
    app.sync();
    println!("実際: {} の作業={} 件", app.today.day(), app.report().activities().len());
    assert_eq!(app.report().activities().len(), 2);
}

#[test]
fn ac_0005_07_midnight_split() {
    let mut app = App::at("2026-01-06T10:00:00+09:00");
    app.activities("2026-01-05", AnalysisState::UpToDate, None, &[("2026-01-05T23:30:00+09:00", "2026-01-06T00:00:00+09:00")]);
    app.activities("2026-01-06", AnalysisState::UpToDate, None, &[("2026-01-06T00:00:00+09:00", "2026-01-06T00:30:00+09:00")]);
    let mut got = Vec::new();
    for day in ["2026-01-05", "2026-01-06"] {
        app.today.select_day(date(day));
        app.sync();
        let report = app.report();
        got.push(report.time_range(&report.activities()[0]));
    }
    println!("実際: {got:?}");
    assert_eq!(got, ["23:30 〜 24:00", "0:00 〜 0:30"]);
}

#[test]
fn ac_0005_08_japan_time_everywhere() {
    // 日時は UTC で渡す。PC のタイムゾーンは、どこでも読まない
    let mut app = App::at("2026-01-05T15:30:00Z");
    app.activities("2026-01-06", AnalysisState::UpToDate, None, &[("2026-01-05T15:00:00Z", "2026-01-05T15:20:00Z")]);
    app.sync();
    let report = app.report();
    let range = report.time_range(&report.activities()[0]);
    println!("実際: 今日={}、時刻={range}", date_text(app.today.day()));
    assert_eq!((date_text(app.today.day()).as_str(), range.as_str()), ("1 月 6 日（火）", "0:00 〜 0:20"));
}

/// 進み具合の文（AC-0005-09-PARTIAL・AC-0005-10-NONE-YET・AC-0005-11-NO-RECORD・AC-0005-12-EMPTY）
fn progress(state: AnalysisState, until: Option<&str>) -> String {
    let mut app = App::at("2026-01-05T18:00:00+09:00");
    app.activities("2026-01-05", state, until, &[]);
    app.sync();
    let text = app.report().progress_text();
    println!("実際: 表示={text}");
    text
}

#[test]
fn ac_0005_09_partial() {
    let text = progress(AnalysisState::InProgress, Some("2026-01-05T14:20:00+09:00"));
    assert!(text.contains("14:20 までの記録を解析しました"));
}

#[test]
fn ac_0005_10_nothing_yet() {
    assert_eq!(progress(AnalysisState::InProgress, None), "記録を解析しています");
}

#[test]
fn ac_0005_11_no_recordings() {
    assert_eq!(progress(AnalysisState::NoRecordings, None), "サーバーが受け取った記録は、まだありません");
}

#[test]
fn ac_0005_12_empty_day() {
    assert_eq!(progress(AnalysisState::UpToDate, None), "行った作業はありませんでした");
}

#[test]
fn ac_0005_13_cached_after_restart() {
    let mut app = App::at("2026-01-05T10:00:00+09:00");
    app.activities("2026-01-05", AnalysisState::UpToDate, None, &TWO[..1]);
    app.sync();
    app.fake.pass(3_600_000);
    let mut app = App::boot(app.fake);
    app.offline();
    let DayView::Report { report, received } = app.today.day_view() else { panic!("内容がありません") };
    println!("実際: 件数={}、説明={received:?}", report.activities().len());
    assert_eq!(report.activities().len(), 1);
    assert_eq!(received.unwrap(), "接続できません。10:00 に受け取った内容です");
}

#[test]
fn ac_0005_14_never_received() {
    let mut app = App::at("2026-01-05T10:00:00+09:00");
    app.offline();
    println!("実際: {:?}", app.today.day_view());
    assert_eq!(app.today.day_view(), DayView::Unavailable);
}

#[test]
fn ac_0005_15_refreshes_every_five_minutes() {
    let mut app = App::at("2026-01-05T18:00:00+09:00");
    app.activities("2026-01-05", AnalysisState::UpToDate, None, &TWO[..1]);
    app.sync();
    app.activities("2026-01-05", AnalysisState::UpToDate, None, &TWO);
    let mut counts = Vec::new();
    for ms in [299_999, 1] {
        app.fake.pass(ms);
        app.today.tick();
        app.desk.fetch();
        counts.push(app.report().activities().len());
    }
    println!("実際: 5 分になる直前と、5 分の件数={counts:?}");
    assert_eq!(counts, [1, 2]);
}

// ---- FEAT-0006-TASK

#[test]
fn ac_0006_01_carried_over() {
    let mut app = App::with_carried();
    app.has("y", "2026-01-01T09:00:00+09:00", "2026-01-06", TaskState::Open);
    app.sync();
    let got: Vec<_> =
        app.today.tasks_view().items.into_iter().map(|i| (i.task.task_id, i.carried_over)).collect();
    println!("実際: {got:?}");
    assert_eq!(got, [("x".to_string(), true), ("y".to_string(), false)]);
}

#[test]
fn ac_0006_02_tomorrow() {
    let mut app = App::at("2026-01-06T10:00:00+09:00");
    app.has("z", "2026-01-05T09:00:00+09:00", "2026-01-07", TaskState::Open);
    app.sync();
    let today = app.titles();
    app.today.select_tasks_day(date("2026-01-07"));
    app.sync();
    println!("実際: 今日={today:?}、明日={:?}", app.titles());
    assert_eq!((today.len(), app.titles()), (0, vec!["作業 z".to_string()]));
}

#[test]
fn ac_0006_03_sort() {
    let mut app = App::at("2026-01-06T12:00:00+09:00");
    for (id, created) in [("b", "10:00"), ("c", "09:00"), ("a", "09:00")] {
        app.has(id, &format!("2026-01-06T{created}:00+09:00"), "2026-01-06", TaskState::Open);
    }
    app.sync();
    println!("実際: {:?}", app.titles());
    assert_eq!(app.titles(), ["作業 a", "作業 c", "作業 b"]);
}

#[test]
fn ac_0006_04_rollover_offline() {
    let mut app = App::at("2026-01-06T23:59:00+09:00");
    app.has("t", "2026-01-06T09:00:00+09:00", "2026-01-06", TaskState::Open);
    app.sync();
    app.offline();
    app.fake.pass(60_000);
    let items = app.today.tasks_view().items;
    println!("実際: 日付={}、一覧={items:?}", app.today.tasks_day());
    assert_eq!(app.today.tasks_day(), date("2026-01-07"));
    assert_eq!((items.len(), items[0].carried_over), (1, true));
}

#[test]
fn ac_0006_05_add() {
    let mut app = App::at("2026-01-06T10:00:00+09:00");
    app.sync();
    app.today.add("見積もり", "", None).unwrap();
    let before = app.titles();
    app.sync();
    app.sync();
    let applied = app.fake.world().applied.clone();
    println!("実際: 応答の前の一覧={before:?}、反映={applied:?}");
    assert_eq!(before, ["見積もり"]);
    assert_eq!((applied.len(), applied[0].change_number), (1, 1));
    assert_eq!(applied[0].planned_date, date("2026-01-06"));
}

/// 題名と補足を入れて追加し、結果と、一覧の題名を返す
fn try_add(title: &str, note: &str) -> (Result<(), String>, Vec<String>) {
    let mut app = App::at("2026-01-06T10:00:00+09:00");
    let result = app.today.add(title, note, None);
    println!("実際: 結果={result:?}、一覧の件数={}", app.titles().len());
    (result, app.titles())
}

#[test]
fn ac_0006_06_trim() {
    assert_eq!(try_add("  見積もり　", ""), (Ok(()), vec!["見積もり".to_string()]));
}

#[test]
fn ac_0006_07_blank() {
    assert_eq!(try_add("　　", ""), (Err("題名を入力してください".into()), vec![]));
}

#[test]
fn ac_0006_08_title_limit() {
    assert_eq!(try_add(&"あ".repeat(200), "").0, Ok(()));
    assert_eq!(try_add(&"あ".repeat(201), ""), (Err("題名は 200 字までです".into()), vec![]));
}

#[test]
fn ac_0006_09_note_limit() {
    assert_eq!(try_add("題名", &"あ".repeat(4_000)).0, Ok(()));
    assert_eq!(try_add("題名", &"あ".repeat(4_001)), (Err("補足は 4,000 字までです".into()), vec![]));
}

#[test]
fn ac_0006_10_emoji() {
    assert_eq!(try_add(&format!("{}😀", "あ".repeat(199)), "").0, Ok(()));
}

#[test]
fn ac_0006_11_order() {
    let mut app = App::with_carried();
    app.offline();
    for title in ["A", "B"] {
        app.today.edit("x", title, "", date("2026-01-05")).unwrap();
    }
    app.back_online();
    let applied: Vec<_> = app.fake.world().applied.iter().map(|c| (c.title.clone(), c.change_number)).collect();
    println!("実際: 反映した順={applied:?}、一覧={:?}", app.titles());
    assert_eq!(applied, [("A".to_string(), 1), ("B".to_string(), 2)]);
    assert_eq!(app.titles(), ["B"]);
}

#[test]
fn ac_0006_12_lost_reply() {
    let mut app = App::with_carried();
    app.today.edit("x", "A", "", date("2026-01-05")).unwrap();
    app.fake.world().lose_reply = true;
    app.desk.send_changes();
    app.fake.pass(10_000);
    app.sync();
    let sent = app.fake.world().calls.iter().filter(|c| c.0 == "put_task").count();
    println!("実際: 送った回数={sent}、反映した回数={}", app.fake.world().applied.len());
    assert_eq!((sent, app.fake.world().applied.len()), (2, 1));
    assert!(app.desk.pending_changes().is_empty());
}

#[test]
fn ac_0006_13_move_to_tomorrow() {
    let mut app = App::at("2026-01-06T10:00:00+09:00");
    app.today.add("見積もり", "", None).unwrap();
    app.sync();
    let id = app.tasks()[0].task_id.clone();
    app.today.edit(&id, "見積もり", "", date("2026-01-07")).unwrap();
    let today = app.titles();
    app.today.select_tasks_day(date("2026-01-07"));
    println!("実際: 今日={today:?}、明日={:?}", app.titles());
    assert_eq!((today, app.titles()), (vec![], vec!["見積もり".to_string()]));
}

#[test]
fn ac_0006_14_keeps_order() {
    let mut app = App::at("2026-01-06T12:00:00+09:00");
    app.has("a", "2026-01-06T09:00:00+09:00", "2026-01-06", TaskState::Open);
    app.has("b", "2026-01-06T10:00:00+09:00", "2026-01-06", TaskState::Open);
    app.sync();
    app.today.edit("a", "新しい題名", "", date("2026-01-06")).unwrap();
    app.sync();
    println!("実際: {:?}", app.titles());
    assert_eq!(app.titles(), ["新しい題名", "作業 b"]);
}

#[test]
fn ac_0006_15_done_is_kept() {
    let mut app = App::with_carried();
    app.today.complete("x").unwrap();
    app.sync();
    let tasks = app.tasks();
    println!("実際: {tasks:?}");
    assert_eq!((tasks[0].state, tasks[0].planned_date), (TaskState::Done, date("2026-01-06")));
}

#[test]
fn ac_0006_16_dismissed_is_hidden() {
    let mut app = App::with_carried();
    app.today.dismiss("x").unwrap();
    app.sync();
    let hidden = app.titles();
    app.today.show_dismissed = true;
    let shown = app.tasks();
    println!("実際: 切り替える前={hidden:?}、切り替えた後={shown:?}");
    assert!(hidden.is_empty());
    assert_eq!((shown.len(), shown[0].state), (1, TaskState::Dismissed));
}

#[test]
fn ac_0006_17_future_done() {
    let mut app = App::at("2026-01-06T10:00:00+09:00");
    app.has("z", "2026-01-05T09:00:00+09:00", "2026-01-07", TaskState::Open);
    app.today.select_tasks_day(date("2026-01-07"));
    app.sync();
    app.today.complete("z").unwrap();
    app.sync();
    let tasks = app.tasks();
    println!("実際: {tasks:?}");
    assert_eq!((tasks[0].state, tasks[0].planned_date), (TaskState::Done, date("2026-01-07")));
}

#[test]
fn ac_0006_18_carried_done_on_tomorrow_list() {
    let mut app = App::with_carried();
    app.today.select_tasks_day(date("2026-01-07"));
    app.sync();
    app.today.complete("x").unwrap();
    let (left, message) = (app.titles(), app.today.undo().unwrap().message.clone());
    app.today.select_tasks_day(date("2026-01-06"));
    let today = app.tasks();
    println!("実際: 明日={left:?}、説明={message}、今日={today:?}");
    assert!(left.is_empty());
    assert!(message.contains("今日の一覧に移りました"));
    assert_eq!(today[0].planned_date, date("2026-01-06"));
}

#[test]
fn ac_0006_19_past_done_dismissed() {
    let mut app = App::at("2026-01-06T10:00:00+09:00");
    app.has("p", "2026-01-05T09:00:00+09:00", "2026-01-05", TaskState::Done);
    app.today.select_tasks_day(date("2026-01-05"));
    app.sync();
    app.today.dismiss("p").unwrap();
    app.sync();
    let planned = app.fake.world().tasks["p"].planned_date;
    println!("実際: 行う日={planned}");
    assert_eq!(planned, date("2026-01-05"));
}

#[test]
fn ac_0006_20_undo_restores_date() {
    let mut app = App::with_carried();
    app.today.complete("x").unwrap();
    app.sync();
    app.today.undo_last().unwrap();
    app.sync();
    let task = app.fake.world().tasks["x"].clone();
    println!("実際: 状態={:?}、行う日={}", task.state, task.planned_date);
    assert_eq!((task.state, task.planned_date), (TaskState::Open, date("2026-01-05")));
}

#[test]
fn ac_0006_21_undo_dismiss_of_done() {
    let mut app = App::with_carried();
    app.today.complete("x").unwrap();
    app.today.dismiss("x").unwrap();
    app.today.undo_last().unwrap();
    println!("実際: {:?}", app.tasks());
    assert_eq!(app.tasks()[0].state, TaskState::Open);
}

#[test]
fn ac_0006_22_reopen_done() {
    let mut app = App::with_carried();
    app.today.complete("x").unwrap();
    app.sync();
    app.today.reopen("x").unwrap();
    let shown = app.tasks()[0].state;
    app.sync();
    let server = app.fake.world().tasks["x"].state;
    println!("実際: 画面={shown:?}、サーバー={server:?}");
    assert_eq!((shown, server), (TaskState::Open, TaskState::Open));
}

#[test]
fn ac_0006_23_reopen_dismissed() {
    let mut app = App::with_carried();
    app.today.dismiss("x").unwrap();
    app.sync();
    app.today.show_dismissed = true;
    app.today.reopen("x").unwrap();
    app.today.show_dismissed = false;
    println!("実際: {:?}", app.tasks());
    assert_eq!(app.tasks()[0].state, TaskState::Open);
}

#[test]
fn ac_0006_24_applied_is_kept() {
    let mut app = App::with_carried();
    app.today.edit("x", "B", "", date("2026-01-05")).unwrap();
    app.desk.send_changes();
    app.offline();
    println!("実際: {:?}", app.titles());
    assert_eq!(app.titles(), ["B"]);
}

#[test]
fn ac_0006_25_stale_list() {
    let mut app = App::at("2026-01-06T10:00:00+09:00");
    app.today.add("見積もり", "", None).unwrap();
    let day = date("2026-01-06");
    let fetched = app.desk.results().begin_fetch(day, day).run(&app.fake);
    app.desk.send_changes();
    app.desk.results().finish_fetch(fetched);
    println!("実際: {:?}", app.titles());
    assert_eq!(app.titles(), ["見積もり"]);
}

fn rejected() -> App {
    let mut app = App::with_carried();
    app.fake.world().failures.entry("put_task").or_default().push_back(answered(400, "invalid_request"));
    app.today.edit("x", "だめな題名", "", date("2026-01-05")).unwrap();
    app
}

#[test]
fn ac_0006_26_refused_is_shown() {
    let mut app = rejected();
    app.sync();
    let rejected = app.today.tasks_view().rejected;
    let notices = app.fake.world().notices.clone();
    println!("実際: 通知={notices:?}、内容={rejected:?}、一覧={:?}", app.titles());
    assert!(matches!(notices[..], [DeliveryNotice::TaskChangeRejected { .. }]));
    assert_eq!((rejected.len(), rejected[0].change.title.as_str()), (1, "だめな題名"));
    assert_eq!(app.titles(), ["作業 x"]);
}

#[test]
fn ac_0006_27_next_change_is_sent() {
    let mut app = rejected();
    app.today.edit("x", "よい題名", "", date("2026-01-05")).unwrap();
    app.sync();
    let applied: Vec<_> = app.fake.world().applied.iter().map(|c| c.title.clone()).collect();
    println!("実際: 反映={applied:?}");
    assert_eq!(applied, ["よい題名"]);
}

/// AC-0006-26 と AC-0006-27：断られたのが追加そのもののときも、続く変更で追加される
#[test]
fn refused_addition_is_added_by_next_change() {
    let mut app = App::at("2026-01-06T10:00:00+09:00");
    app.fake.world().failures.entry("put_task").or_default().push_back(answered(400, "invalid_request"));
    app.today.add("だめな題名", "", None).unwrap();
    let id = app.desk.results().pending_changes().next().unwrap().task_id.clone();
    app.today.edit(&id, "よい題名", "", date("2026-01-06")).unwrap();
    app.sync();
    let rejected = app.today.tasks_view().rejected;
    println!("実際: 断られた内容={rejected:?}、一覧={:?}", app.titles());
    assert_eq!((rejected.len(), rejected[0].change.title.as_str()), (1, "だめな題名"));
    assert_eq!(app.titles(), ["よい題名"]);
    assert_eq!(app.fake.world().tasks[&id].title, "よい題名");
}

#[test]
fn ac_0006_28_acknowledge() {
    let mut app = rejected();
    app.sync();
    let number = app.today.tasks_view().rejected[0].change.change_number;
    app.today.acknowledge_rejected("x", number);
    let app = App::boot(app.fake);
    println!("実際: 残っている内容={:?}", app.today.tasks_view().rejected);
    assert!(app.today.tasks_view().rejected.is_empty());
}

#[test]
fn ac_0006_29_survives_kill() {
    let mut app = App::with_carried();
    app.offline();
    app.today.complete("x").unwrap();
    let mut app = App::boot(app.fake);
    let shown = app.tasks()[0].state;
    app.back_online();
    app.sync();
    println!("実際: 起動した後={shown:?}、反映した回数={}", app.fake.world().applied.len());
    assert_eq!((shown, app.fake.world().applied.len()), (TaskState::Done, 1));
}

#[test]
fn ac_0006_30_new_candidate_appears() {
    let mut app = App::with_carried();
    app.has("new", "2026-01-06T09:00:00+09:00", "2026-01-06", TaskState::Open);
    app.fake.pass(300_000);
    app.today.tick();
    app.desk.fetch();
    println!("実際: {:?}", app.titles());
    assert_eq!(app.titles(), ["作業 x", "作業 new"]);
}

#[test]
fn ac_0006_31_cached_list() {
    let app = App::with_carried();
    app.fake.pass(3_600_000);
    let mut app = App::boot(app.fake);
    app.offline();
    let view = app.today.tasks_view();
    let changed = app.today.complete("x");
    println!("実際: 件数={}、説明={:?}、変更={changed:?}", view.items.len(), view.stale);
    assert_eq!(view.items.len(), 1);
    assert_eq!(view.stale.unwrap(), "接続できません。10:00 に受け取った内容です");
    assert_eq!((changed, app.tasks()[0].state), (Ok(()), TaskState::Done));
}

#[test]
fn ac_0006_32_never_received_list() {
    let mut app = App::with_carried();
    app.today.add("明日の作業", "", Some(date("2026-01-07"))).unwrap();
    app.sync();
    app.offline();
    app.today.select_tasks_day(date("2026-01-07"));
    let stale = app.today.tasks_view().stale;
    println!("実際: 一覧={:?}、説明={stale:?}", app.titles());
    assert_eq!(app.titles(), ["作業 x", "明日の作業"]);
    assert!(stale.unwrap().contains("最新ではありません"));
}

// ---- FEAT-0007-SEARCH

fn activity_hit() -> SearchHit {
    SearchHit::Activity {
        title: "見積もりの作成".into(),
        excerpt: "A 社の見積もり".into(),
        started_at: at("2026-01-05T09:00:00+09:00"),
        ended_at: at("2026-01-05T10:00:00+09:00"),
    }
}

fn document_hit() -> SearchHit {
    SearchHit::Document {
        title: "見積書".into(),
        excerpt: "合計".into(),
        source_path: r"C:\work\見積書.xlsx".into(),
        at_source: true,
    }
}

#[test]
fn ac_0007_01_results_in_order() {
    let app = App::at("2026-01-06T10:00:00+09:00");
    app.fake.world().search_result = SearchResult { hits: vec![activity_hit(), document_hit()] };
    let outcome = search(&*app.desk, "見積もり");
    println!("実際: {outcome:?}");
    assert_eq!(outcome, SearchOutcome::Found(vec![activity_hit(), document_hit()]));
}

#[test]
fn ac_0007_02_trimmed_text() {
    let app = App::at("2026-01-06T10:00:00+09:00");
    search(&*app.desk, " A社　見積もり ");
    println!("実際: 送った文={:?}", app.fake.world().searched);
    assert_eq!(app.fake.world().searched, ["A社　見積もり"]);
}

#[test]
fn ac_0007_03_zero() {
    let app = App::at("2026-01-06T10:00:00+09:00");
    let outcome = search(&*app.desk, "見積もり");
    println!("実際: {outcome:?}");
    assert_eq!(outcome, SearchOutcome::Message("見つかりませんでした".into()));
}

/// サーバーに問い合わせない入力（AC-0007-05-BLANK・AC-0007-06-LONG）
fn not_sent(input: &str, message: &str) {
    let app = App::at("2026-01-06T10:00:00+09:00");
    let outcome = search(&*app.desk, input);
    println!("実際: {outcome:?}、問い合わせ={}", app.fake.world().searched.len());
    assert_eq!(outcome, SearchOutcome::Message(message.into()));
    assert!(app.fake.world().searched.is_empty());
}

#[test]
fn ac_0007_05_blank() {
    not_sent(" 　", "検索する文を入力してください");
}

#[test]
fn ac_0007_06_long() {
    not_sent(&"あ".repeat(501), "検索する文は 500 字までです");
}

#[test]
fn ac_0007_09_offline() {
    let app = App::at("2026-01-06T10:00:00+09:00");
    app.fake.world().offline = true;
    let outcome = search(&*app.desk, "見積もり");
    println!("実際: {outcome:?}");
    assert_eq!(outcome, SearchOutcome::Message("サーバーに接続できないため、検索できません".into()));
}

// ---- 取り直しと「元に戻す」

/// 接続が戻ったら、5 分を待たずに取り直す（AC-0005-15）
#[test]
fn refreshes_as_soon_as_it_is_online_again() {
    let mut app = App::at("2026-01-05T18:00:00+09:00");
    app.activities("2026-01-05", AnalysisState::UpToDate, None, &TWO[..1]);
    app.sync();
    app.offline();
    app.today.tick();
    app.activities("2026-01-05", AnalysisState::UpToDate, None, &TWO);
    app.fake.world().offline = false;
    app.desk.seen(LinkState::Online); // 録画の送信が通った
    let DayView::Report { received, .. } = app.today.day_view() else { panic!() };
    assert_eq!(received.unwrap(), "最新の内容を受け取れませんでした。18:00 に受け取った内容です");
    app.today.tick();
    app.desk.fetch();
    let DayView::Report { received, report } = app.today.day_view() else { panic!() };
    println!("実際: 件数={}、説明={received:?}", report.activities().len());
    assert_eq!((report.activities().len(), received), (2, None));
}

/// 日付が変わったら、新しい今日の分をすぐに取り直す（AC-0006-04）
#[test]
fn refreshes_when_the_date_changes() {
    let mut app = App::at("2026-01-06T23:59:00+09:00");
    app.sync();
    app.today.tick();
    app.fake.pass(60_000);
    app.today.tick();
    app.desk.fetch();
    let received = app.desk.list_received_at(date("2026-01-07"));
    println!("実際: 新しい日の一覧を受け取った日時={received:?}");
    assert!(received.is_some());
}

#[test]
fn undo_is_offered_only_for_a_while() {
    let mut app = App::with_carried();
    app.today.complete("x").unwrap();
    app.fake.pass(19_000);
    app.today.tick();
    assert!(app.today.undo().is_some());
    app.fake.pass(1_000);
    app.today.tick();
    assert!(app.today.undo().is_none());
    // 断られた変更は、元に戻せない
    app.today.reopen("x").unwrap();
    app.sync();
    app.fake.world().failures.entry("put_task").or_default().push_back(answered(400, "invalid_request"));
    app.today.complete("x").unwrap();
    app.sync();
    app.today.tick();
    assert_eq!((app.today.undo().is_some(), app.today.tasks_view().rejected.len()), (false, 1));
}

/// 一覧を作る途中で変更が反映されても、変更の前の内容に戻って見えない（INV-0404-OVERLAY）
#[test]
fn change_applied_while_reading_is_not_lost() {
    let mut app = App::with_carried();
    app.today.edit("x", "新しい題名", "", date("2026-01-05")).unwrap();
    *app.desk.applies_between.lock().unwrap() = true;
    let during = app.titles();
    let applied = app.fake.world().applied.len();
    let after = app.titles();
    println!("実際: 途中={during:?}、反映={applied}、後={after:?}");
    assert_eq!((during, applied, after), (vec!["新しい題名".into()], 1, vec!["新しい題名".to_string()]));
}

/// 選んだ日が今日になったら、その次の日には、新しい今日を示す
#[test]
fn selected_day_becomes_today() {
    let mut app = App::at("2026-01-05T10:00:00+09:00");
    app.today.select_tasks_day(date("2026-01-06"));
    for now in ["2026-01-06T00:00:01+09:00", "2026-01-07T00:00:01+09:00"] {
        app.fake.world().now = at(now);
        app.today.tick();
    }
    println!("実際: 作業の日付={}", app.today.tasks_day());
    assert_eq!(app.today.tasks_day(), date("2026-01-07"));
}

#[test]
fn undo_can_be_retried_when_it_was_not_saved() {
    let mut app = App::with_carried();
    app.today.complete("x").unwrap();
    app.fake.world().changes_unsavable = true;
    assert!(app.today.undo_last().is_err());
    assert!(app.today.undo().is_some());
    app.fake.world().changes_unsavable = false;
    app.today.undo_last().unwrap();
    assert_eq!((app.tasks()[0].state, app.today.undo().is_some()), (TaskState::Open, false));
}
