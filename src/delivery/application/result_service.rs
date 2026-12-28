use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::NaiveDate;

use crate::delivery::domain::carried_values::TaskChange;
use super::server_call::CallFailure;
use super::shipping_service::LinkState;
use crate::delivery::domain::backoff::wait_seconds;
use crate::delivery::domain::day_summary::DaySummary;
use crate::delivery::domain::ports::{
    DeliveryNotice, DeliveryNotifier, KenbunServer, ResultStore, ServerFailure, Stopwatch,
};
use crate::delivery::domain::received_results::{FetchStarted, ReceivedDay, ReceivedList, ReceivedResults};
use crate::delivery::domain::task::{Task, TaskList};
use crate::delivery::domain::task_change_queue::{RejectedChange, TaskChangeQueue};

#[derive(Clone)]
pub struct ResultPorts {
    pub store: Arc<dyn ResultStore>,
    pub stopwatch: Arc<dyn Stopwatch>,
    pub notifier: Arc<dyn DeliveryNotifier>,
}

/// 今日やったことと、やるべき作業の一覧の取得。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fetch {
    pub day: NaiveDate,
    pub tasks: NaiveDate,
    started: FetchStarted,
    epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    fetch: Fetch,
    day: Result<DaySummary, ServerFailure>,
    tasks: Result<TaskList, ServerFailure>,
}

impl Fetch {
    pub fn run(self, server: &dyn KenbunServer) -> Fetched {
        Fetched { fetch: self, day: server.get_day(self.day), tasks: server.list_tasks(self.tasks) }
    }
}

/// 受け取った結果の保存と、やるべき作業の変更の送信。
pub struct ResultService {
    ports: ResultPorts,
    results: ReceivedResults,
    queues: Vec<TaskChangeQueue>,
    sending: HashSet<String>,
    waits: HashMap<String, Wait>,
    /// 直近の取得に失敗した日
    outdated_days: HashSet<NaiveDate>,
    outdated_lists: HashSet<NaiveDate>,
    /// 結果をすべて削除するたびに増える。前の PC の鍵で始めた取得を見分ける
    epoch: u64,
}

#[derive(Debug, Clone, Copy)]
struct Wait {
    failures: u32,
    until: i64,
    unreachable: bool,
}

impl ResultService {
    pub fn open(ports: ResultPorts) -> Self {
        let (results, queues) = (ports.store.results(), ports.store.queues());
        Self {
            ports,
            results,
            queues,
            sending: HashSet::new(),
            waits: HashMap::new(),
            outdated_days: HashSet::new(),
            outdated_lists: HashSet::new(),
            epoch: 0,
        }
    }

    // ---- 受け取った結果

    pub fn begin_fetch(&self, day: NaiveDate, tasks: NaiveDate) -> Fetch {
        Fetch { day, tasks, started: self.results.fetch_started(), epoch: self.epoch }
    }

    /// 取得した結果を保存し、接続の状態を返す。
    pub fn finish_fetch(&mut self, fetched: Fetched) -> LinkState {
        let now = self.ports.stopwatch.now();
        let mut link = LinkState::Online;
        if fetched.fetch.epoch != self.epoch {
            return link;
        }
        match fetched.day {
            Ok(summary) => {
                self.outdated_days.remove(&fetched.fetch.day);
                self.results.store_day(summary, now);
            }
            Err(failure) => {
                self.outdated_days.insert(fetched.fetch.day);
                link = link_after(&failure.into());
            }
        }
        match fetched.tasks {
            Ok(list) => {
                self.outdated_lists.remove(&fetched.fetch.tasks);
                self.results.store_list(fetched.fetch.tasks, list, fetched.fetch.started, now);
            }
            Err(failure) => {
                self.outdated_lists.insert(fetched.fetch.tasks);
                link = link_after(&failure.into());
            }
        }
        self.save_results();
        link
    }

    pub fn day(&self, date: NaiveDate) -> Option<&ReceivedDay> {
        self.results.day(date)
    }

    pub fn list(&self, date: NaiveDate) -> Option<&ReceivedList> {
        self.results.list(date)
    }

    pub fn is_day_outdated(&self, date: NaiveDate) -> bool {
        self.outdated_days.contains(&date)
    }

    pub fn is_list_outdated(&self, date: NaiveDate) -> bool {
        self.outdated_lists.contains(&date)
    }

    pub fn tasks(&self) -> impl Iterator<Item = &Task> {
        self.results.tasks()
    }

    // ---- やるべき作業の変更

    /// まだ反映していない変更。作業ごとに番号の順に並ぶ
    pub fn pending_changes(&self) -> impl Iterator<Item = &TaskChange> {
        self.queues.iter().flat_map(|q| q.pending())
    }

    pub fn rejected_changes(&self) -> impl Iterator<Item = &RejectedChange> {
        self.queues.iter().flat_map(|q| q.rejected())
    }

    /// 保存できたときだけ受け付ける。画面には、その後に反映する（INV-0309-SAVE-FIRST）。
    pub fn change(&mut self, change: TaskChange) -> Result<(), String> {
        let received = self.results.task(&change.task_id).map_or(0, |t| t.change_number);
        let index = self.queues.iter().position(|q| q.task_id() == change.task_id);
        let mut queue =
            index.map_or_else(|| TaskChangeQueue::new(change.task_id.clone()), |i| self.queues[i].clone());
        queue.append(change, received);
        self.ports.store.save_queue(&queue)?;
        match index {
            Some(i) => self.queues[i] = queue,
            None => self.queues.push(queue),
        }
        Ok(())
    }

    /// 今すぐ送る変更。1 つの作業につき 1 つずつ返す
    pub fn next_changes(&mut self) -> Vec<TaskChange> {
        let now = self.ports.stopwatch.elapsed_ms();
        let ready: Vec<TaskChange> = self
            .queues
            .iter()
            .filter(|q| !self.sending.contains(q.task_id()))
            .filter(|q| self.waits.get(q.task_id()).is_none_or(|w| w.until <= now))
            .filter_map(|q| q.next().cloned())
            .collect();
        self.sending.extend(ready.iter().map(|c| c.task_id.clone()));
        ready
    }

    pub fn finish_change(&mut self, change: &TaskChange, result: Result<Task, ServerFailure>) -> LinkState {
        self.sending.remove(&change.task_id);
        let Some(index) = self.queues.iter().position(|q| q.task_id() == change.task_id) else {
            return LinkState::Online;
        };
        let link = match result.map_err(CallFailure::from) {
            Ok(task) => {
                self.waits.remove(&change.task_id);
                self.results.store_applied(task);
                // 反映を保存してから、待っている変更を除く。逆にすると、途中で終了したときに変更が消えて見える
                self.save_results();
                self.queues[index].apply(change.change_number);
                LinkState::Online
            }
            Err(CallFailure::Rejected { reason }) => {
                self.waits.remove(&change.task_id);
                self.queues[index].reject(change.change_number, reason.clone());
                let title = change.title.clone();
                self.ports.notifier.notify(DeliveryNotice::TaskChangeRejected { title, reason });
                LinkState::Online
            }
            Err(failure) => {
                let (retry_after, unreachable) = match &failure {
                    CallFailure::Retry { retry_after_seconds, reached } => (*retry_after_seconds, !reached),
                    _ => (None, true),
                };
                self.wait(&change.task_id, retry_after, unreachable);
                link_after(&failure)
            }
        };
        self.save_queue(index);
        link
    }

    pub fn acknowledge_rejected(&mut self, task_id: &str, change_number: u64) {
        if let Some(index) = self.queues.iter().position(|q| q.task_id() == task_id) {
            self.queues[index].acknowledge_rejected(change_number);
            self.save_queue(index);
        }
    }

    /// まだ反映していない変更の件数
    pub fn unsent(&self) -> usize {
        self.pending_changes().count()
    }

    /// 別の PC の鍵に切り替えるとき、保存した結果をすべて削除する。
    pub fn clear(&mut self) -> Result<(), String> {
        let mut result = self.clear_received();
        for queue in &mut self.queues {
            *queue = TaskChangeQueue::new(queue.task_id().to_string());
            result = result.and(self.ports.store.save_queue(queue));
        }
        result
    }

    /// 受け取った結果だけを削除する。反映していない変更は残す
    pub fn clear_received(&mut self) -> Result<(), String> {
        self.epoch += 1;
        self.results = ReceivedResults::default();
        self.outdated_days.clear();
        self.outdated_lists.clear();
        self.ports.store.save_results(&self.results)
    }

    pub fn clear_for_uninstall(&mut self, keep_changes: bool) -> Result<(), String> {
        if keep_changes { self.clear_received() } else { self.clear() }
    }

    /// 鍵を登録した。待たずに送る
    pub fn send_now(&mut self) {
        self.waits.clear();
    }

    /// 接続が戻った。届かなかったものだけを、待たずに送る
    pub fn reconnected(&mut self) {
        let now = self.ports.stopwatch.elapsed_ms();
        for wait in self.waits.values_mut().filter(|w| w.unreachable) {
            wait.until = now;
        }
    }

    fn wait(&mut self, task_id: &str, retry_after: Option<u64>, unreachable: bool) {
        let failures = self.waits.get(task_id).map_or(0, |w| w.failures) + 1;
        let seconds = i64::try_from(wait_seconds(failures, retry_after)).unwrap_or(i64::from(u32::MAX));
        let until = self.ports.stopwatch.elapsed_ms() + seconds * 1_000;
        self.waits.insert(task_id.into(), Wait { failures, until, unreachable });
    }

    fn save_results(&self) {
        self.logged(self.ports.store.save_results(&self.results));
    }

    fn save_queue(&self, index: usize) {
        self.logged(self.ports.store.save_queue(&self.queues[index]));
    }

    fn logged(&self, result: Result<(), String>) {
        if let Err(e) = result {
            self.ports.notifier.log(&format!("受け取った結果を保存できませんでした。{e}"));
        }
    }
}

pub fn link_after(failure: &CallFailure) -> LinkState {
    match failure {
        CallFailure::Retry { reached: false, .. } => LinkState::Offline,
        CallFailure::KeyRejected => LinkState::KeyRejected,
        CallFailure::BadCertificate => LinkState::BadCertificate,
        CallFailure::Retry { .. } | CallFailure::Rejected { .. } => LinkState::Online,
    }
}
