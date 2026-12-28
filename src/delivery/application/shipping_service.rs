use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use uuid::Uuid;

use crate::delivery::domain::carried_values::{CollectedFile, MissingFile, RecordedSegment, SegmentKind};
use super::server_call::CallFailure;
use super::upload::{UploadOutcome, upload};
use crate::delivery::domain::backoff::wait_seconds;
use crate::delivery::domain::document_shipment::{DocumentShipment, DocumentState};
use crate::delivery::domain::missing_report::MissingReport;
use crate::delivery::domain::ports::{
    DeliveryNotice, DeliveryNotifier, KenbunServer, ServerFailure, ShipmentFiles, ShipmentStore, Stopwatch,
    UploadRequest, UploadSubject,
};
use crate::delivery::domain::recording_shipment::{RecordingShipment, ShipmentError, ShipmentState};
use crate::delivery::domain::retention_period::RetentionPeriod;
use crate::delivery::domain::storage_level::StorageLevel;
use crate::delivery::domain::storage_monitor::{StorageLevelChanged, StorageMonitor};

/// 録画と録音を並行して送る数。実機で測って見直す
const PARALLEL_RECORDINGS: usize = 3;
/// 記録を始めてからこれより長く送れていなければ、遅れとして示す
pub const DELAYED_AFTER_MINUTES: i64 = 15;
const NOTICE_INTERVAL_MS: i64 = 3_600_000;

#[derive(Clone)]
pub struct ShippingPorts {
    pub store: Arc<dyn ShipmentStore>,
    pub files: Arc<dyn ShipmentFiles>,
    pub stopwatch: Arc<dyn Stopwatch>,
    pub notifier: Arc<dyn DeliveryNotifier>,
}

/// サーバーに送れる状態か。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Unregistered,
    Online,
    Offline,
    KeyRejected,
    BadCertificate,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum JobKey {
    Recording(String),
    Document { source_path: String, observed_at: DateTime<Utc> },
    Missing { source_path: String, observed_at: DateTime<Utc> },
}

/// 1 件の送信。ロックを持たずに、別のスレッドで実行できる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub key: JobKey,
    request: Option<UploadRequest>,
}

impl Job {
    pub fn run(&self, server: &dyn KenbunServer, stopwatch: &dyn Stopwatch) -> UploadOutcome {
        match (&self.key, &self.request) {
            (JobKey::Missing { source_path, observed_at }, _) => {
                report_outcome(server.report_missing(source_path, *observed_at))
            }
            (_, Some(request)) => upload(server, stopwatch, request),
            (_, None) => UploadOutcome::Retry { retry_after_seconds: None, reached: false },
        }
    }
}

fn report_outcome(result: Result<(), ServerFailure>) -> UploadOutcome {
    match result.map_err(CallFailure::from) {
        Ok(()) => UploadOutcome::Received { received_at: None },
        Err(CallFailure::Retry { retry_after_seconds, reached }) => {
            UploadOutcome::Retry { retry_after_seconds, reached }
        }
        Err(CallFailure::BadCertificate) => UploadOutcome::BadCertificate,
        Err(CallFailure::KeyRejected) => UploadOutcome::KeyRejected,
        Err(CallFailure::Rejected { reason }) => UploadOutcome::Rejected { reason },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedRecording {
    pub shipment: RecordingShipment,
    pub reason: String,
}

/// 画面に示す、送信の状況。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShippingStatus {
    pub link: LinkState,
    pub waiting_recordings: usize,
    pub waiting_documents: usize,
    /// 送れるはずなのに、開始から 15 分を過ぎても送り終えていない区切りの数
    pub delayed: usize,
    pub rejected: Vec<RejectedRecording>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeftBehind {
    pub videos: usize,
    pub audios: usize,
}

#[derive(Debug, Clone, Copy)]
struct Wait {
    failures: u32,
    until: i64,
    /// サーバーに届かなかった。接続が戻ったら、待たずに送る
    unreachable: bool,
}

/// 送る順・やり直し・保管・削除を管理する。
pub struct ShippingService {
    ports: ShippingPorts,
    link: LinkState,
    /// 鍵を登録するたびに増える。前の鍵での答えを見分ける
    generation: u64,
    /// 接続が戻ってから、まだ `take_reconnected` で伝えていない
    reconnected: bool,
    recordings: Vec<RecordingShipment>,
    documents: Vec<DocumentShipment>,
    missing: Vec<MissingReport>,
    waits: HashMap<JobKey, Wait>,
    running: HashSet<JobKey>,
    monitor: StorageMonitor,
    low_space_notified: Option<i64>,
    server_time: Option<DateTime<Utc>>,
}

impl ShippingService {
    /// 送信の途中で終了していたものは、同じ upload_id で始めからやり直す。
    pub fn open(ports: ShippingPorts, link: LinkState) -> Self {
        let mut recordings = ports.store.recordings();
        for shipment in &mut recordings {
            let _ = shipment.interrupt();
        }
        let mut documents = ports.store.documents();
        for shipment in &mut documents {
            let _ = shipment.interrupt();
        }
        let missing = ports.store.missing_reports();
        let server_time = ports.store.server_time();
        let mut service = Self {
            ports,
            link,
            generation: 0,
            reconnected: false,
            recordings,
            documents,
            missing,
            waits: HashMap::new(),
            running: HashSet::new(),
            monitor: StorageMonitor::default(),
            low_space_notified: None,
            server_time,
        };
        service.drop_replaced_documents();
        service
    }

    /// 新しい内容を保存した直後に終了していたら、古い内容が残っている（INV-0307-REPLACE-OLD）。
    fn drop_replaced_documents(&mut self) {
        let mut newest: HashMap<String, DateTime<Utc>> = HashMap::new();
        for d in &self.documents {
            let at = newest.entry(d.source_path().to_string()).or_insert(d.observed_at());
            *at = d.observed_at().max(*at);
        }
        let (kept, replaced): (Vec<_>, Vec<_>) = std::mem::take(&mut self.documents)
            .into_iter()
            .partition(|d| newest.get(d.source_path()) == Some(&d.observed_at()));
        self.documents = kept;
        for document in &replaced {
            self.forget_document(document);
        }
    }

    // ---- 受け取り

    /// 保存し終えてから Ok を返す。同じ区切りは 1 件とする（INV-0317-ACCEPT-ONCE）。
    pub fn accept_recording(&mut self, segment: &RecordedSegment) -> Result<(), String> {
        if self.has_recording(&segment.segment_id) {
            return Ok(());
        }
        let (size, sha256) = self.ports.files.measure(&segment.path)?;
        let shipment = RecordingShipment::accept(segment, size, sha256, new_id());
        self.ports.store.save_recording(&shipment)?;
        self.recordings.push(shipment);
        Ok(())
    }

    pub fn has_recording(&self, segment_id: &str) -> bool {
        self.recordings.iter().any(|r| r.segment_id() == segment_id)
    }

    /// コピーを作る前に、受け取れるかを答える（POL-0305-COPY-SPACE）。
    pub fn can_accept_document(&self, size_bytes: u64) -> bool {
        let left = self.ports.files.free_bytes().saturating_sub(size_bytes);
        match StorageLevel::from_free_bytes(left) {
            StorageLevel::Enough => true,
            StorageLevel::Low => self.documents.is_empty(),
            StorageLevel::Stop => false,
        }
    }

    pub fn accept_document(&mut self, file: &CollectedFile) -> Result<(), String> {
        if self.documents.iter().any(|d| d.is_same(file)) {
            return Ok(());
        }
        let (_, sha256) = self.ports.files.measure(&file.copy)?;
        let newer = DocumentShipment::accept(file, file.copy.clone(), sha256, new_id());
        self.ports.store.save_document(&newer)?;
        let older = self
            .documents
            .iter_mut()
            .find(|d| d.source_path() == file.source_path && d.state() == DocumentState::Waiting);
        match older {
            Some(waiting) => {
                let old = waiting.clone();
                if waiting.replace_content(newer).is_ok() {
                    self.waits.remove(&document_key(&old));
                    self.forget_document(&old);
                }
            }
            None => self.documents.push(newer),
        }
        Ok(())
    }

    pub fn accept_missing(&mut self, file: &MissingFile) -> Result<(), String> {
        if self.missing.iter().any(|m| m.is_same(file)) {
            return Ok(());
        }
        let report = MissingReport::accept(file);
        self.ports.store.save_missing_report(&report)?;
        self.missing.push(report);
        Ok(())
    }

    // ---- 送信

    pub fn link(&self) -> LinkState {
        self.link
    }

    /// 鍵を登録した。待っていたものを、すぐに送り始める。
    pub fn registered(&mut self) {
        self.generation += 1;
        self.link = LinkState::Online;
        self.waits.clear();
    }

    /// まだ送り終えていない、資料のコピー
    pub fn document_copies(&self) -> Vec<PathBuf> {
        self.documents.iter().map(|d| d.copy().clone()).collect()
    }

    /// 今の鍵の世代。通信を始めるときに控えて、答えと一緒に渡す
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// 接続が戻っていれば、1 回だけ真を返す
    pub fn take_reconnected(&mut self) -> bool {
        std::mem::take(&mut self.reconnected)
    }

    /// 今すぐ始める送信を返す。返したものは `finish` を呼ぶまで送信中とする。
    pub fn next_jobs(&mut self) -> Vec<Job> {
        if matches!(self.link, LinkState::Unregistered | LinkState::KeyRejected) {
            return Vec::new();
        }
        let now = self.ports.stopwatch.elapsed_ms();
        let mut jobs = Vec::new();
        self.start_missing(now, &mut jobs);
        self.start_recordings(now, &mut jobs);
        self.start_document(now, &mut jobs);
        self.running.extend(jobs.iter().map(|j| j.key.clone()));
        jobs
    }

    fn is_ready(&self, key: &JobKey, now: i64) -> bool {
        !self.running.contains(key) && self.waits.get(key).is_none_or(|w| w.until <= now)
    }

    fn start_missing(&self, now: i64, jobs: &mut Vec<Job>) {
        if self.running.iter().any(|k| matches!(k, JobKey::Missing { .. })) {
            return;
        }
        let ready = self.missing.iter().map(missing_key).find(|key| self.is_ready(key, now));
        jobs.extend(ready.map(|key| Job { key, request: None }));
    }

    /// 記録の終わりが古いものから、待ち時間に入っているものを飛ばして送る（POL-0303-PRIORITY）。
    fn start_recordings(&mut self, now: i64, jobs: &mut Vec<Job>) {
        let busy = self.running.iter().filter(|k| matches!(k, JobKey::Recording(_))).count();
        let mut ready: Vec<usize> = (0..self.recordings.len())
            .filter(|i| {
                let r = &self.recordings[*i];
                r.state() == ShipmentState::Waiting && self.is_ready(&recording_key(r), now)
            })
            .collect();
        ready.sort_by_key(|i| (self.recordings[*i].ended_at(), self.recordings[*i].started_at()));
        for i in ready.into_iter().take(PARALLEL_RECORDINGS.saturating_sub(busy)) {
            let shipment = &mut self.recordings[i];
            if shipment.begin().is_err() {
                continue;
            }
            save(&self.ports, self.ports.store.save_recording(shipment));
            jobs.push(Job {
                key: recording_key(shipment),
                request: Some(UploadRequest {
                    upload_id: shipment.upload_id().to_string(),
                    size_bytes: shipment.size_bytes(),
                    sha256: shipment.sha256().to_string(),
                    subject: UploadSubject::Recording {
                        kind: shipment.kind(),
                        started_at: shipment.started_at(),
                        ended_at: shipment.ended_at(),
                        monitor_number: shipment.monitor_number(),
                    },
                    file: shipment.path().clone(),
                }),
            });
        }
    }

    /// 資料は 1 件ずつ、すぐに送れる録画と録音が無いときだけ送り始める。
    fn start_document(&mut self, now: i64, jobs: &mut Vec<Job>) {
        let recording_ready = self
            .recordings
            .iter()
            .any(|r| r.state() == ShipmentState::Waiting && self.is_ready(&recording_key(r), now));
        let busy = self.running.iter().any(|k| matches!(k, JobKey::Document { .. }));
        if recording_ready || busy {
            return;
        }
        let ready = self
            .documents
            .iter()
            .position(|d| d.state() == DocumentState::Waiting && self.is_ready(&document_key(d), now));
        let Some(shipment) = ready.map(|i| &mut self.documents[i]) else { return };
        if shipment.begin().is_err() {
            return;
        }
        save(&self.ports, self.ports.store.save_document(shipment));
        jobs.push(Job {
            key: document_key(shipment),
            request: Some(UploadRequest {
                upload_id: shipment.upload_id().to_string(),
                size_bytes: shipment.size_bytes(),
                sha256: shipment.sha256().to_string(),
                subject: UploadSubject::Document {
                    source_path: shipment.source_path().to_string(),
                    modified_at: shipment.modified_at(),
                    observed_at: shipment.observed_at(),
                },
                file: shipment.copy().clone(),
            }),
        });
    }

    /// `generation` は、送信を始めたときの鍵の世代
    pub fn finish(&mut self, generation: u64, key: &JobKey, outcome: UploadOutcome) {
        self.running.remove(key);
        self.note_link(generation, &outcome);
        self.schedule_retry(key, &outcome);
        match key {
            JobKey::Recording(id) => self.finish_recording(id, outcome),
            JobKey::Document { .. } => self.finish_document(key, outcome),
            JobKey::Missing { .. } => self.finish_missing(key, outcome),
        }
    }

    fn note_link(&mut self, generation: u64, outcome: &UploadOutcome) {
        if let UploadOutcome::Received { received_at: Some(at) } = outcome {
            self.server_time_seen(*at);
        }
        let link = match outcome {
            UploadOutcome::KeyRejected => LinkState::KeyRejected,
            UploadOutcome::BadCertificate => LinkState::BadCertificate,
            UploadOutcome::Retry { reached: false, .. } => LinkState::Offline,
            _ => LinkState::Online,
        };
        self.link_seen(generation, link);
    }

    /// サーバーとのやり取りで分かった、接続の状態。`generation` は、通信を始めたときの鍵の世代。
    pub fn link_seen(&mut self, generation: u64, link: LinkState) {
        // 前の鍵での答えで、登録し直した鍵の状態を変えない。
        // 並行して送っていたものの答えで、鍵が無効な状態を戻さない
        if generation != self.generation || self.link == LinkState::KeyRejected {
            return;
        }
        if link == LinkState::Online && self.link != LinkState::Online {
            self.reconnected = true;
            // 残しておくと、待ち時間の長い古いものが、新しいものより後になる（POL-0303-PRIORITY）
            // 失敗した回数は残す。接続が切れたり戻ったりを繰り返しても、待ち時間は延びる
            let now = self.ports.stopwatch.elapsed_ms();
            for wait in self.waits.values_mut().filter(|w| w.unreachable) {
                wait.until = now;
            }
        }
        self.link = link;
        if link == LinkState::KeyRejected {
            self.ports.notifier.notify(DeliveryNotice::KeyRejected);
        }
    }

    fn schedule_retry(&mut self, key: &JobKey, outcome: &UploadOutcome) {
        let (retry_after, unreachable) = match outcome {
            UploadOutcome::Retry { retry_after_seconds, reached } => (*retry_after_seconds, !reached),
            UploadOutcome::BadCertificate => (None, true),
            UploadOutcome::ContentFailed { .. } => (None, false),
            UploadOutcome::StorageFailed { reason } => {
                // URL は署名を含むので、書かない
                self.ports.notifier.log(&format!("アップロード先に{reason}。後でやり直します"));
                (None, false)
            }
            _ => {
                self.waits.remove(key);
                return;
            }
        };
        let failures = self.waits.get(key).map_or(0, |w| w.failures) + 1;
        let wait_ms = i64::try_from(wait_seconds(failures, retry_after)).unwrap_or(i64::MAX / 2_000) * 1_000;
        let until = self.ports.stopwatch.elapsed_ms() + wait_ms;
        self.waits.insert(key.clone(), Wait { failures, until, unreachable });
    }

    fn finish_recording(&mut self, segment_id: &str, outcome: UploadOutcome) {
        let Some(shipment) = self.recordings.iter_mut().find(|r| r.segment_id() == segment_id) else { return };
        let _ = match &outcome {
            UploadOutcome::Received { .. } => shipment.confirm(),
            UploadOutcome::ContentFailed { reason } => shipment.content_failed(reason),
            UploadOutcome::Conflict => shipment.conflicted(new_id()),
            UploadOutcome::Rejected { reason } => shipment.reject(reason),
            UploadOutcome::Retry { .. }
            | UploadOutcome::StorageFailed { .. }
            | UploadOutcome::KeyRejected
            | UploadOutcome::BadCertificate => {
                shipment.interrupt()
            }
        };
        save(&self.ports, self.ports.store.save_recording(shipment));
        if shipment.state() == ShipmentState::Rejected {
            self.waits.remove(&recording_key(shipment));
            self.ports.notifier.notify(DeliveryNotice::RecordingRejected {
                kind: shipment.kind(),
                started_at: shipment.started_at(),
                reason: shipment.rejected_reason().unwrap_or_default().to_string(),
            });
        }
    }

    fn finish_document(&mut self, key: &JobKey, outcome: UploadOutcome) {
        let Some(index) = self
            .documents
            .iter()
            .position(|d| d.state() == DocumentState::Sending && document_key(d) == *key)
        else {
            return;
        };
        let superseded = self.documents.iter().any(|d| {
            d.source_path() == self.documents[index].source_path()
                && d.observed_at() > self.documents[index].observed_at()
        });
        let shipment = &mut self.documents[index];
        let mut reason = None;
        let _ = match outcome {
            UploadOutcome::Received { .. } => shipment.confirm(),
            UploadOutcome::ContentFailed { reason: r } => {
                reason = Some(r);
                shipment.content_failed()
            }
            UploadOutcome::Conflict => shipment.conflicted(new_id()),
            UploadOutcome::Rejected { reason: r } => {
                reason = Some(r);
                shipment.reject()
            }
            UploadOutcome::Retry { .. }
            | UploadOutcome::StorageFailed { .. }
            | UploadOutcome::KeyRejected
            | UploadOutcome::BadCertificate => {
                shipment.interrupt()
            }
        };
        match shipment.state() {
            // より新しい内容を受け取っているので、古い内容は送り直さない（INV-0307-REPLACE-OLD）
            DocumentState::Waiting if superseded => {}
            DocumentState::Waiting => {
                save(&self.ports, self.ports.store.save_document(shipment));
                return;
            }
            DocumentState::Rejected => self.ports.notifier.notify(DeliveryNotice::DocumentRejected {
                source_path: shipment.source_path().to_string(),
                reason: reason.unwrap_or_default(),
            }),
            _ => {}
        }
        self.waits.remove(key);
        let done = self.documents.remove(index);
        self.forget_document(&done);
    }

    fn forget_document(&self, shipment: &DocumentShipment) {
        save(&self.ports, self.ports.store.delete_document(shipment));
        save(&self.ports, self.ports.files.delete(shipment.copy()));
    }

    fn finish_missing(&mut self, key: &JobKey, outcome: UploadOutcome) {
        let Some(index) = self.missing.iter().position(|m| missing_key(m) == *key) else { return };
        let report = &mut self.missing[index];
        let _ = match outcome {
            UploadOutcome::Received { .. } => report.report(),
            UploadOutcome::Rejected { reason } => {
                self.ports.notifier.notify(DeliveryNotice::MissingReportRejected {
                    source_path: report.source_path().to_string(),
                    reason,
                });
                report.reject()
            }
            _ => return,
        };
        let done = self.missing.remove(index);
        save(&self.ports, self.ports.store.delete_missing_report(&done));
    }

    // ---- 保管と削除

    /// サーバーの応答に含まれていた日時。残す期間は、この日時で数える。
    pub fn server_time_seen(&mut self, at: DateTime<Utc>) {
        // サーバーの時計が進みすぎて直ることもあるので、いちばん新しい日時ではなく、直近の値を使う
        if self.server_time != Some(at) {
            self.server_time = Some(at);
            save(&self.ports, self.ports.store.save_server_time(at));
        }
    }

    /// 1 分ごとに呼ぶ。期間が過ぎたものを削除し、空きが足りなければ古いものから削除する。
    pub fn clean_up(&mut self) -> Option<StorageLevelChanged> {
        let changed = self.monitor.measured(self.ports.files.free_bytes());
        if changed.is_some_and(StorageLevelChanged::dropped) {
            self.notify_low_space();
        }
        let mut deleted = 0;
        if let Some(server_now) = self.server_time {
            let over: Vec<String> = self
                .deletable()
                .filter(|r| RetentionPeriod::is_over(r.ended_at(), server_now))
                .map(|r| r.segment_id().to_string())
                .collect();
            deleted += over.iter().filter(|id| self.expire(id)).count();
        }
        // 削除できないものがあっても、次に古いものへ進む
        let mut oldest_first: Vec<(DateTime<Utc>, String)> =
            self.deletable().map(|r| (r.ended_at(), r.segment_id().to_string())).collect();
        oldest_first.sort();
        for (_, id) in oldest_first {
            if StorageLevel::from_free_bytes(self.ports.files.free_bytes()) == StorageLevel::Enough {
                break;
            }
            deleted += usize::from(self.expire(&id));
        }
        if deleted > 0 {
            self.ports.notifier.log(&format!("送信済みの録画と録音を {deleted} 件削除しました"));
        }
        changed
    }

    /// 保管を整理し、記録に伝える空き容量の段階を返す。段階が変わったときと、記録を停止する段階の間は毎回伝える
    pub fn clean_up_and_report(&mut self) -> Option<StorageLevel> {
        let changed = self.clean_up().is_some();
        let level = self.storage_level();
        (changed || level == StorageLevel::Stop).then_some(level)
    }

    pub fn storage_level(&self) -> StorageLevel {
        self.monitor.level()
    }

    fn deletable(&self) -> impl Iterator<Item = &RecordingShipment> {
        self.recordings.iter().filter(|r| r.state() == ShipmentState::Sent && !r.is_lent())
    }

    fn expire(&mut self, segment_id: &str) -> bool {
        self.remove_recording(segment_id, RecordingShipment::expire).is_ok()
    }

    fn remove_recording(
        &mut self,
        segment_id: &str,
        operation: fn(&mut RecordingShipment) -> Result<(), ShipmentError>,
    ) -> Result<(), DeleteError> {
        let index = self
            .recordings
            .iter()
            .position(|r| r.segment_id() == segment_id)
            .ok_or(DeleteError::NotFound)?;
        let mut shipment = self.recordings[index].clone();
        operation(&mut shipment).map_err(|e| match e {
            ShipmentError::Lent => DeleteError::Playing,
            ShipmentError::InvalidTransition { .. } => DeleteError::NotFound,
        })?;
        // ファイルを消せなかったら、記録を残して次の確認でやり直す
        if let Err(e) = self.ports.files.delete(shipment.path()) {
            self.ports.notifier.log(&format!("録画か録音を削除できませんでした。{e}"));
            return Err(DeleteError::Failed);
        }
        save(&self.ports, self.ports.store.delete_recording(segment_id));
        self.recordings.remove(index);
        Ok(())
    }

    /// 上下を繰り返しても、通知は 1 時間に 1 回までにする
    fn notify_low_space(&mut self) {
        let now = self.ports.stopwatch.elapsed_ms();
        if self.low_space_notified.is_none_or(|last| now - last >= NOTICE_INTERVAL_MS) {
            self.low_space_notified = Some(now);
            self.ports.notifier.notify(DeliveryNotice::LowSpace);
        }
    }

    // ---- 本人の操作と表示

    pub fn resend(&mut self, segment_id: &str) {
        if let Some(shipment) = self.recordings.iter_mut().find(|r| r.segment_id() == segment_id)
            && shipment.resend().is_ok()
        {
            save(&self.ports, self.ports.store.save_recording(shipment));
        }
    }

    /// 送信できない録画か録音を、本人が確認したうえで削除する。
    pub fn discard(&mut self, segment_id: &str) -> Result<(), DeleteError> {
        self.remove_recording(segment_id, RecordingShipment::discard)
    }

    /// アンインストールで削除する。`keep_unsent` なら、送れていない録画と録音だけを残す
    pub fn clear_for_uninstall(&mut self, keep_unsent: bool) -> Result<(), String> {
        let files = &self.ports.files;
        let store = &self.ports.store;
        for document in std::mem::take(&mut self.documents) {
            files.delete(document.copy())?;
            store.delete_document(&document)?;
        }
        for report in std::mem::take(&mut self.missing) {
            store.delete_missing_report(&report)?;
        }
        for shipment in std::mem::take(&mut self.recordings) {
            if keep_unsent && is_left_behind(&shipment) {
                self.recordings.push(shipment);
                continue;
            }
            files.delete(shipment.path())?;
            store.delete_recording(shipment.segment_id())?;
        }
        Ok(())
    }

    /// アンインストールのときに確認する、送れていない録画と録音の件数。送信できないものも含める
    pub fn left_behind(&self) -> LeftBehind {
        let (videos, audios): (Vec<_>, Vec<_>) = self
            .recordings
            .iter()
            .filter(|r| is_left_behind(r))
            .partition(|r| r.kind() == SegmentKind::ScreenVideo);
        LeftBehind { videos: videos.len(), audios: audios.len() }
    }

    /// 送るものの残りの件数。送信できない録画と録音は含めない
    pub fn unsent(&self) -> usize {
        self.recordings.iter().filter(|r| r.is_unsent()).count() + self.documents.len() + self.missing.len()
    }

    pub fn recordings(&self) -> &[RecordingShipment] {
        &self.recordings
    }

    /// 再生のために貸す。返されるまで削除しない（INV-0304-LENT）。
    pub fn lend(&mut self, segment_id: &str) -> Option<RecordingShipment> {
        let shipment = self.recordings.iter_mut().find(|r| r.segment_id() == segment_id)?;
        shipment.lend();
        Some(shipment.clone())
    }

    /// 残っている録画と録音。内容も日時も、記録から受け取ったものと同じ（E2E-0004-PLAYBACK）
    pub fn playable(&self) -> Vec<RecordedSegment> {
        self.recordings
            .iter()
            .filter(|r| r.state() != ShipmentState::Deleted)
            .map(|r| RecordedSegment {
                segment_id: r.segment_id().to_string(),
                kind: r.kind(),
                monitor_number: r.monitor_number(),
                started_at: r.started_at(),
                ended_at: r.ended_at(),
                path: r.path().clone(),
            })
            .collect()
    }

    pub fn give_back(&mut self, segment_id: &str) {
        if let Some(shipment) = self.recordings.iter_mut().find(|r| r.segment_id() == segment_id) {
            shipment.give_back();
        }
    }

    pub fn status(&self) -> ShippingStatus {
        let limit = self.ports.stopwatch.now() - Duration::minutes(DELAYED_AFTER_MINUTES);
        let unsent = || self.recordings.iter().filter(|r| r.is_unsent());
        let delayed = if self.link == LinkState::Online {
            unsent().filter(|r| r.started_at() < limit).count()
        } else {
            0
        };
        ShippingStatus {
            link: self.link,
            waiting_recordings: unsent().count(),
            waiting_documents: self.documents.len(),
            delayed,
            rejected: self
                .recordings
                .iter()
                .filter(|r| r.state() == ShipmentState::Rejected)
                .map(|r| RejectedRecording {
                    shipment: r.clone(),
                    reason: r.rejected_reason().unwrap_or_default().to_string(),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteError {
    /// 再生を閉じるまで削除できない
    Playing,
    NotFound,
    Failed,
}

impl DeleteError {
    pub fn text(self) -> &'static str {
        match self {
            Self::Playing => "再生しているので削除できません。再生を閉じてから、もう一度削除してください。",
            Self::NotFound => "この記録は、すでにありません。",
            Self::Failed => "ファイルを削除できませんでした。少し待ってから、もう一度削除してください。",
        }
    }
}

fn is_left_behind(shipment: &RecordingShipment) -> bool {
    shipment.is_unsent() || shipment.state() == ShipmentState::Rejected
}

fn new_id() -> String {
    Uuid::new_v4().to_string()
}

fn recording_key(shipment: &RecordingShipment) -> JobKey {
    JobKey::Recording(shipment.segment_id().to_string())
}

fn document_key(shipment: &DocumentShipment) -> JobKey {
    JobKey::Document { source_path: shipment.source_path().to_string(), observed_at: shipment.observed_at() }
}

fn missing_key(report: &MissingReport) -> JobKey {
    JobKey::Missing { source_path: report.source_path().to_string(), observed_at: report.observed_at() }
}

fn save(ports: &ShippingPorts, result: Result<(), String>) {
    if let Err(e) = result {
        ports.notifier.log(&format!("送信と保管の状態を保存できませんでした。{e}"));
    }
}
