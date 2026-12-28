//! テスト用の、公開契約どおりに答えるサーバーと、PC の保存先。

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Duration, NaiveDate, Utc};

use super::shipping_service::{Job, LinkState, ShippingPorts, ShippingService};
use super::result_service::{ResultPorts, ResultService};
use crate::delivery::domain::day_summary::{AnalysisState, DaySummary};
use crate::delivery::domain::device_key::DeviceKey;
use crate::delivery::domain::document_shipment::DocumentShipment;
use crate::delivery::domain::missing_report::MissingReport;
use crate::delivery::domain::ports::*;
use crate::delivery::domain::received_results::ReceivedResults;
use crate::delivery::domain::recording_shipment::RecordingShipment;
use crate::delivery::domain::search_result::SearchResult;
use crate::delivery::domain::server_connection::ServerConnection;
use crate::delivery::domain::storage_level::StorageLevel;
use crate::delivery::domain::task::{Task, TaskList};
use crate::delivery::domain::task_change_queue::TaskChangeQueue;
use crate::recording::domain::recorded_segment::{RecordedSegment, SegmentKind};
use crate::retrospect::domain::search_query::SearchQuery;
use crate::retrospect::domain::task_change::TaskChange;

pub const GB: u64 = StorageLevel::GB;

/// サーバーが受け取った 1 件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Received {
    pub request: UploadRequest,
    pub content: String,
}

#[derive(Default)]
pub struct World {
    pub elapsed: i64,
    pub now: DateTime<Utc>,
    pub server_now: DateTime<Utc>,
    // サーバー
    pub offline: bool,
    /// 次の呼び出しから順に返す失敗。操作の名前ごとに持つ
    pub failures: BTreeMap<&'static str, VecDeque<ServerFailure>>,
    /// 尽きずに返し続ける失敗
    pub always: BTreeMap<&'static str, ServerFailure>,
    pub url: String,
    pub url_valid_ms: i64,
    /// 内容を送るのに掛かる時間
    pub put_takes_ms: i64,
    pub started: BTreeMap<String, UploadRequest>,
    pub uploaded: BTreeMap<String, String>,
    pub received: Vec<Received>,
    pub missing: Vec<(String, DateTime<Utc>)>,
    pub device: (String, String),
    /// 鍵と、その PC の ID・名前
    pub keys: BTreeMap<String, (String, String)>,
    /// 受け取った録画・録音・資料が、どの PC のものか
    pub received_by: Vec<(String, String)>,
    pub vault: Option<DeviceKey>,
    pub connection: ServerConnection,
    /// 接続先を保存できる残りの回数。None なら、いつでも保存できる
    pub connection_saves_left: Option<u32>,
    pub sources_stopped: bool,
    /// 記録中で、書きかけのファイルがある
    pub sources_holding: bool,
    /// 停止を頼んでから、記録が最後の分を渡し終えるまで停止したと答えない
    pub stop_is_slow: bool,
    pub source_log: Vec<&'static str>,
    pub days: BTreeMap<NaiveDate, DaySummary>,
    pub tasks: BTreeMap<String, Task>,
    /// 反映した変更
    pub applied: Vec<TaskChange>,
    /// 次の変更は反映するが、応答は届かない
    pub lose_reply: bool,
    pub search_result: SearchResult,
    pub searched: Vec<String>,
    pub calls: Vec<(&'static str, String, i64)>,
    // PC
    pub contents: BTreeMap<PathBuf, (u64, String)>,
    pub other_used: u64,
    pub undeletable: Vec<PathBuf>,
    pub disk: u64,
    pub recordings: BTreeMap<String, RecordingShipment>,
    pub documents: BTreeMap<(String, DateTime<Utc>), DocumentShipment>,
    pub reports: BTreeMap<(String, DateTime<Utc>), MissingReport>,
    pub server_time: Option<DateTime<Utc>>,
    pub results: ReceivedResults,
    pub queues: BTreeMap<String, TaskChangeQueue>,
    /// 受け取った結果を保存できない
    pub results_unsavable: bool,
    /// 作業の変更を保存できない
    pub changes_unsavable: bool,
    pub notices: Vec<DeliveryNotice>,
    pub logs: Vec<String>,
}

#[derive(Clone)]
pub struct Fake(Arc<Mutex<World>>);

pub fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text).unwrap().to_utc()
}

pub fn answered(status: u16, code: &str) -> ServerFailure {
    ServerFailure::Answered { status, code: Some(code.into()), message: "だめ".into(), retry_after_seconds: None }
}

impl Fake {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let now = at("2026-01-05T10:00:00+09:00");
        Self(Arc::new(Mutex::new(World {
            now,
            server_now: now,
            url: "https://storage.example/upload".into(),
            url_valid_ms: 3_600_000,
            disk: 1_000 * GB,
            ..World::default()
        })))
    }

    #[track_caller]
    pub fn world(&self) -> MutexGuard<'_, World> {
        // 1 つの文の中で 2 回取ると止まるので、待ち続けずに場所を示して失敗させる
        for _ in 0..500 {
            if let Ok(guard) = self.0.try_lock() {
                return guard;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("ロックを取れません。1 つの文の中で 2 回使っていませんか");
    }

    pub fn ports(&self) -> ShippingPorts {
        let me = Arc::new(self.clone());
        ShippingPorts { store: me.clone(), files: me.clone(), stopwatch: me.clone(), notifier: me }
    }

    pub fn open(&self) -> ShippingService {
        ShippingService::open(self.ports(), LinkState::Online)
    }

    pub fn open_results(&self) -> ResultService {
        let me = Arc::new(self.clone());
        ResultService::open(ResultPorts { store: me.clone(), stopwatch: me.clone(), notifier: me })
    }

    pub fn pass(&self, ms: i64) {
        let mut w = self.world();
        w.elapsed += ms;
        w.now += Duration::milliseconds(ms);
        w.server_now += Duration::milliseconds(ms);
    }

    /// 開始の日時と長さから、記録の区切りを作る
    pub fn segment(&self, id: &str, kind: SegmentKind, start: &str, minutes: i64, size: u64) -> RecordedSegment {
        let path = PathBuf::from(format!("{id}.mp4"));
        self.world().contents.insert(path.clone(), (size, format!("{id} の内容")));
        RecordedSegment {
            segment_id: id.into(),
            kind,
            monitor_number: (kind == SegmentKind::ScreenVideo).then_some(1),
            started_at: at(start),
            ended_at: at(start) + Duration::minutes(minutes),
            path,
        }
    }

    pub fn video(&self, id: &str, start: &str) -> RecordedSegment {
        self.segment(id, SegmentKind::ScreenVideo, start, 10, 1_000)
    }

    pub fn run(&self, service: &mut ShippingService, jobs: Vec<Job>) {
        for job in jobs {
            let outcome = job.run(self, self);
            service.finish(service.generation(), &job.key, outcome);
        }
    }

    /// 今すぐ送れるものが無くなるまで送る
    pub fn pump(&self, service: &mut ShippingService) {
        for _ in 0..1_000 {
            let jobs = service.next_jobs();
            if jobs.is_empty() {
                return;
            }
            self.run(service, jobs);
        }
        panic!("送信が終わりません");
    }

    /// `ms` の間、1 秒ごとに送る
    pub fn pump_for(&self, service: &mut ShippingService, ms: i64) {
        for _ in 0..ms / 1_000 {
            self.pump(service);
            self.pass(1_000);
        }
        self.pump(service);
    }

    pub fn starts(&self) -> Vec<(String, i64)> {
        self.world().calls.iter().filter(|c| c.0 == "start").map(|c| (c.1.clone(), c.2)).collect()
    }

    fn call(&self, operation: &'static str, what: &str) -> Result<MutexGuard<'_, World>, ServerFailure> {
        let mut w = self.world();
        let elapsed = w.elapsed;
        w.calls.push((operation, what.into(), elapsed));
        if w.offline {
            return Err(ServerFailure::Unreachable);
        }
        if let Some(failure) = w.failures.get_mut(operation).and_then(VecDeque::pop_front) {
            return Err(failure);
        }
        if let Some(failure) = w.always.get(operation) {
            return Err(failure.clone());
        }
        Ok(w)
    }
}

impl KenbunServer for Fake {
    fn start_upload(&self, request: &UploadRequest) -> Result<UploadTicket, ServerFailure> {
        let mut w = self.call("start", &request.upload_id)?;
        if w.received.iter().any(|r| r.request.upload_id == request.upload_id) {
            return Ok(UploadTicket::AlreadyReceived);
        }
        w.started.insert(request.upload_id.clone(), request.clone());
        Ok(UploadTicket::Required(UploadTarget {
            url: format!("{}/{}", w.url, request.upload_id),
            headers: vec![("x-upload".into(), "1".into())],
            valid_for_ms: w.url_valid_ms,
        }))
    }

    fn put_content(&self, target: &UploadTarget, file: &Path, _size: u64) -> Result<(), ServerFailure> {
        let takes = self.world().put_takes_ms;
        self.pass(takes);
        let mut w = self.call("put", &target.url)?;
        let id = target.url.rsplit('/').next().unwrap().to_string();
        let content = w.contents.get(file).ok_or(ServerFailure::FileMissing)?.1.clone();
        w.uploaded.insert(id, content);
        Ok(())
    }

    fn complete_upload(&self, upload_id: &str) -> Result<DateTime<Utc>, ServerFailure> {
        let mut w = self.call("complete", upload_id)?;
        let Some(content) = w.uploaded.get(upload_id).cloned() else {
            return Err(answered(409, "content_missing"));
        };
        let request = w.started[upload_id].clone();
        w.received.push(Received { request, content });
        Ok(w.server_now)
    }

    fn report_missing(&self, source_path: &str, observed_at: DateTime<Utc>) -> Result<(), ServerFailure> {
        self.call("missing", source_path)?.missing.push((source_path.into(), observed_at));
        Ok(())
    }

    fn get_status(&self) -> Result<ServerStatus, ServerFailure> {
        let w = self.call("status", "")?;
        let (device_id, device_name) = w.device.clone();
        Ok(ServerStatus { device_id, device_name, server_time: w.server_now })
    }

    fn get_day(&self, date: NaiveDate) -> Result<DaySummary, ServerFailure> {
        let w = self.call("day", &date.to_string())?;
        Ok(w.days.get(&date).cloned().unwrap_or(DaySummary {
            date,
            analysis_state: AnalysisState::NoRecordings,
            analyzed_until: None,
            activities: Vec::new(),
        }))
    }

    fn list_tasks(&self, date: NaiveDate) -> Result<TaskList, ServerFailure> {
        let w = self.call("tasks", &date.to_string())?;
        let mut tasks: Vec<Task> = w.tasks.values().filter(|t| t.is_listed_on(date)).cloned().collect();
        TaskList::sort(&mut tasks);
        Ok(TaskList { analyzed_until: None, tasks })
    }

    fn put_task(&self, change: &TaskChange) -> Result<Task, ServerFailure> {
        let mut w = self.call("put_task", &change.title)?;
        let held = w.tasks.get(&change.task_id).cloned();
        if held.as_ref().is_none_or(|t| change.change_number > t.change_number) {
            w.applied.push(change.clone());
            w.tasks.insert(change.task_id.clone(), change.overlay(held.as_ref()));
        }
        if std::mem::take(&mut w.lose_reply) {
            return Err(ServerFailure::Unreachable);
        }
        Ok(w.tasks[&change.task_id].clone())
    }

    fn search(&self, query: &SearchQuery) -> Result<SearchResult, ServerFailure> {
        let mut w = self.call("search", "")?;
        w.searched.push(query.text().into());
        Ok(w.search_result.clone())
    }
}

impl ResultStore for Fake {
    fn results(&self) -> ReceivedResults {
        self.world().results.clone()
    }
    fn save_results(&self, results: &ReceivedResults) -> Result<(), String> {
        let mut w = self.world();
        if w.results_unsavable {
            return Err("保存できません".into());
        }
        w.results = results.clone();
        Ok(())
    }
    fn queues(&self) -> Vec<TaskChangeQueue> {
        self.world().queues.values().cloned().collect()
    }
    fn save_queue(&self, queue: &TaskChangeQueue) -> Result<(), String> {
        let mut w = self.world();
        if w.changes_unsavable {
            return Err("保存できません".into());
        }
        w.queues.insert(queue.task_id().into(), queue.clone());
        Ok(())
    }
}

impl Stopwatch for Fake {
    fn elapsed_ms(&self) -> i64 {
        self.world().elapsed
    }
    fn now(&self) -> DateTime<Utc> {
        self.world().now
    }
}

impl ShipmentStore for Fake {
    fn recordings(&self) -> Vec<RecordingShipment> {
        // 保存と読み込みで失われる項目を、本物と同じにする
        let w = self.world();
        w.recordings.values().map(|r| serde_json::from_str(&serde_json::to_string(r).unwrap()).unwrap()).collect()
    }
    fn save_recording(&self, shipment: &RecordingShipment) -> Result<(), String> {
        self.world().recordings.insert(shipment.segment_id().into(), shipment.clone());
        Ok(())
    }
    fn delete_recording(&self, segment_id: &str) -> Result<(), String> {
        self.world().recordings.remove(segment_id);
        Ok(())
    }
    fn documents(&self) -> Vec<DocumentShipment> {
        self.world().documents.values().cloned().collect()
    }
    fn save_document(&self, d: &DocumentShipment) -> Result<(), String> {
        self.world().documents.insert((d.source_path().into(), d.observed_at()), d.clone());
        Ok(())
    }
    fn delete_document(&self, d: &DocumentShipment) -> Result<(), String> {
        self.world().documents.remove(&(d.source_path().to_string(), d.observed_at()));
        Ok(())
    }
    fn missing_reports(&self) -> Vec<MissingReport> {
        self.world().reports.values().cloned().collect()
    }
    fn save_missing_report(&self, r: &MissingReport) -> Result<(), String> {
        self.world().reports.insert((r.source_path().into(), r.observed_at()), r.clone());
        Ok(())
    }
    fn delete_missing_report(&self, r: &MissingReport) -> Result<(), String> {
        self.world().reports.remove(&(r.source_path().to_string(), r.observed_at()));
        Ok(())
    }
    fn server_time(&self) -> Option<DateTime<Utc>> {
        self.world().server_time
    }
    fn save_server_time(&self, at: DateTime<Utc>) -> Result<(), String> {
        self.world().server_time = Some(at);
        Ok(())
    }
}

impl ShipmentFiles for Fake {
    fn measure(&self, path: &Path) -> Result<(u64, String), String> {
        let (size, content) = self.world().contents.get(path).cloned().ok_or("ファイルがありません")?;
        Ok((size, format!("sha256({content})")))
    }
    fn delete(&self, path: &Path) -> Result<(), String> {
        let mut w = self.world();
        if w.undeletable.iter().any(|p| p == path) {
            return Err("ほかのアプリが使っています".into());
        }
        w.contents.remove(path);
        Ok(())
    }
    fn free_bytes(&self) -> u64 {
        let w = self.world();
        w.disk - w.other_used - w.contents.values().map(|(size, _)| size).sum::<u64>()
    }
}

impl DeliveryNotifier for Fake {
    fn notify(&self, notice: DeliveryNotice) {
        self.world().notices.push(notice);
    }
    fn log(&self, message: &str) {
        self.world().logs.push(message.into());
    }
}

/// 鍵を付けて呼び出すサーバー。
struct Keyed(Fake, String);

impl Keyed {
    fn device(&self) -> Result<(String, String), ServerFailure> {
        let w = self.0.world();
        if w.offline {
            return Err(ServerFailure::Unreachable);
        }
        w.keys.get(&self.1).cloned().ok_or_else(|| answered(401, "invalid_key"))
    }
}

impl KenbunServer for Keyed {
    fn start_upload(&self, request: &UploadRequest) -> Result<UploadTicket, ServerFailure> {
        self.device()?;
        self.0.start_upload(request)
    }
    fn put_content(&self, target: &UploadTarget, file: &Path, size: u64) -> Result<(), ServerFailure> {
        self.0.put_content(target, file, size)
    }
    fn complete_upload(&self, upload_id: &str) -> Result<DateTime<Utc>, ServerFailure> {
        let (_, name) = self.device()?;
        let at = self.0.complete_upload(upload_id)?;
        self.0.world().received_by.push((name, upload_id.into()));
        Ok(at)
    }
    fn report_missing(&self, path: &str, at: DateTime<Utc>) -> Result<(), ServerFailure> {
        self.device()?;
        self.0.report_missing(path, at)
    }
    fn get_status(&self) -> Result<ServerStatus, ServerFailure> {
        let (device_id, device_name) = self.device()?;
        Ok(ServerStatus { device_id, device_name, server_time: self.0.world().server_now })
    }
    fn get_day(&self, date: NaiveDate) -> Result<DaySummary, ServerFailure> {
        self.device()?;
        self.0.get_day(date)
    }
    fn list_tasks(&self, date: NaiveDate) -> Result<TaskList, ServerFailure> {
        self.device()?;
        self.0.list_tasks(date)
    }
    fn put_task(&self, change: &TaskChange) -> Result<Task, ServerFailure> {
        self.device()?;
        self.0.put_task(change)
    }
    fn search(&self, query: &SearchQuery) -> Result<SearchResult, ServerFailure> {
        self.device()?;
        self.0.search(query)
    }
}

impl ServerGateway for Fake {
    fn connect(&self, _host: &str, key: &DeviceKey) -> Arc<dyn KenbunServer> {
        Arc::new(Keyed(self.clone(), key.expose().into()))
    }
}

impl KeyVault for Fake {
    fn load_key(&self) -> Option<DeviceKey> {
        self.world().vault.clone()
    }
    fn save_key(&self, key: &DeviceKey) -> Result<(), String> {
        self.world().vault = Some(key.clone());
        Ok(())
    }
    fn delete_key(&self) -> Result<(), String> {
        self.world().vault = None;
        Ok(())
    }
}

impl ConnectionStore for Fake {
    fn connection(&self) -> ServerConnection {
        self.world().connection.clone()
    }
    fn save_connection(&self, connection: &ServerConnection) -> Result<(), String> {
        let mut w = self.world();
        if let Some(left) = &mut w.connection_saves_left {
            *left = left.checked_sub(1).ok_or("書き込めません")?;
        }
        w.connection = connection.clone();
        Ok(())
    }
}

impl SourceControl for Fake {
    fn stop(&self) {
        let mut w = self.world();
        w.sources_stopped = !w.stop_is_slow;
        w.source_log.push("停止");
    }
    fn is_stopped(&self) -> bool {
        self.world().sources_stopped
    }
    fn is_holding(&self) -> bool {
        self.world().sources_holding
    }
    fn resume(&self) {
        let mut w = self.world();
        w.sources_stopped = false;
        w.source_log.push("再開");
    }
    fn clear_collection_history(&self) {
        self.world().source_log.push("履歴の削除");
    }
}
