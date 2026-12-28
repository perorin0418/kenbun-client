//! 送信と保管が使う、外の機能のインターフェース。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, NaiveDate, Utc};

use crate::delivery::domain::carried_values::{SearchQuery, SegmentKind, TaskChange};
use super::day_summary::DaySummary;
use super::device_key::DeviceKey;
use super::document_shipment::DocumentShipment;
use super::missing_report::MissingReport;
use super::received_results::ReceivedResults;
use super::recording_shipment::RecordingShipment;
use super::search_result::SearchResult;
use super::server_connection::ServerConnection;
use super::task::{Task, TaskList};
use super::task_change_queue::TaskChangeQueue;

/// 何を送るか。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadSubject {
    Recording {
        kind: SegmentKind,
        started_at: DateTime<Utc>,
        ended_at: DateTime<Utc>,
        monitor_number: Option<u32>,
    },
    Document { source_path: String, modified_at: DateTime<Utc>, observed_at: DateTime<Utc> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadRequest {
    pub upload_id: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub subject: UploadSubject,
    pub file: PathBuf,
}

/// アップロード用の URL と、その期限までの長さ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadTarget {
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// PC の時計がずれていても正しく判断できるように、サーバーの日時から求めた残りの長さで持つ
    pub valid_for_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadTicket {
    AlreadyReceived,
    Required(UploadTarget),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerFailure {
    /// 接続できないか、通信が途中で切れた
    Unreachable,
    BadCertificate,
    /// 送るファイルが無い。サーバーには送っていない
    FileMissing,
    /// 送るファイルの大きさが、受け取ったときと違う。サーバーには送っていない
    FileChanged,
    /// 送るファイルを、いまは読めない
    FileBusy,
    /// 本文が JSON でなければ code は None
    Answered { status: u16, code: Option<String>, message: String, retry_after_seconds: Option<u64> },
}

/// 解析を行うサーバー。公開契約（spec/external/kenbun-server/openapi.yaml）の操作に対応する。
pub trait KenbunServer: Send + Sync {
    fn start_upload(&self, request: &UploadRequest) -> Result<UploadTicket, ServerFailure>;
    /// 内容を送る。鍵は付けない（INV-0312-KEY-SECRET）
    fn put_content(&self, target: &UploadTarget, file: &Path, size_bytes: u64) -> Result<(), ServerFailure>;
    /// 受け取ったと答えたら、その日時（サーバーの日時）を返す
    fn complete_upload(&self, upload_id: &str) -> Result<DateTime<Utc>, ServerFailure>;
    fn report_missing(&self, source_path: &str, observed_at: DateTime<Utc>) -> Result<(), ServerFailure>;
    fn get_status(&self) -> Result<ServerStatus, ServerFailure>;
    fn get_day(&self, date: NaiveDate) -> Result<DaySummary, ServerFailure>;
    fn list_tasks(&self, date: NaiveDate) -> Result<TaskList, ServerFailure>;
    fn put_task(&self, change: &TaskChange) -> Result<Task, ServerFailure>;
    fn search(&self, query: &SearchQuery) -> Result<SearchResult, ServerFailure>;
}

/// サーバーに登録されている、この PC の情報と、サーバーの日時。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerStatus {
    pub device_id: String,
    pub device_name: String,
    pub server_time: DateTime<Utc>,
}

/// 受け取った結果と、反映していない変更の保存先。
pub trait ResultStore: Send + Sync {
    fn results(&self) -> ReceivedResults;
    fn save_results(&self, results: &ReceivedResults) -> Result<(), String>;
    fn queues(&self) -> Vec<TaskChangeQueue>;
    fn save_queue(&self, queue: &TaskChangeQueue) -> Result<(), String>;
}

pub trait Stopwatch: Send + Sync {
    /// PC の時計が変わっても影響を受けない経過時間（ミリ秒）
    fn elapsed_ms(&self) -> i64;
    /// PC の時計
    fn now(&self) -> DateTime<Utc>;
}

/// 登録した接続先の保存先。鍵は `KeyVault` に分けて保存する。
pub trait ConnectionStore: Send + Sync {
    fn connection(&self) -> ServerConnection;
    fn save_connection(&self, connection: &ServerConnection) -> Result<(), String>;
}

/// 鍵を暗号化して保存する場所（Windows のデータ保護）。
pub trait KeyVault: Send + Sync {
    fn load_key(&self) -> Option<DeviceKey>;
    fn save_key(&self, key: &DeviceKey) -> Result<(), String>;
    fn delete_key(&self) -> Result<(), String>;
}

pub trait ServerGateway: Send + Sync {
    fn connect(&self, host: &str, key: &DeviceKey) -> Arc<dyn KenbunServer>;
}

/// 記録と資料の収集の、停止と再開。src/app/ がつなぐ。
pub trait SourceControl: Send + Sync {
    fn stop(&self);
    /// どちらも停止し、渡し終えていないものが無い
    fn is_stopped(&self) -> bool;
    /// 記録中か、記録が渡し終えていないファイルを持っている
    fn is_holding(&self) -> bool;
    fn resume(&self);
    /// 資料を集めた履歴を削除する。再開したら、すべて集め直す
    fn clear_collection_history(&self);
}

/// 送るものの保存先。アプリが途中で終了しても失わない。
pub trait ShipmentStore: Send + Sync {
    fn recordings(&self) -> Vec<RecordingShipment>;
    fn save_recording(&self, shipment: &RecordingShipment) -> Result<(), String>;
    fn delete_recording(&self, segment_id: &str) -> Result<(), String>;
    fn documents(&self) -> Vec<DocumentShipment>;
    fn save_document(&self, shipment: &DocumentShipment) -> Result<(), String>;
    fn delete_document(&self, shipment: &DocumentShipment) -> Result<(), String>;
    fn missing_reports(&self) -> Vec<MissingReport>;
    fn save_missing_report(&self, report: &MissingReport) -> Result<(), String>;
    fn delete_missing_report(&self, report: &MissingReport) -> Result<(), String>;
    /// 最後に受け取ったサーバーの日時
    fn server_time(&self) -> Option<DateTime<Utc>>;
    fn save_server_time(&self, at: DateTime<Utc>) -> Result<(), String>;
}

/// 録画・録音・資料のコピーのファイル。
pub trait ShipmentFiles: Send + Sync {
    /// 大きさと、内容全体の SHA-256（16 進の小文字）
    fn measure(&self, path: &Path) -> Result<(u64, String), String>;
    fn delete(&self, path: &Path) -> Result<(), String>;
    /// 録画と録音の保存先のドライブの空き
    fn free_bytes(&self) -> u64;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryNotice {
    RecordingRejected { kind: SegmentKind, started_at: DateTime<Utc>, reason: String },
    DocumentRejected { source_path: String, reason: String },
    MissingReportRejected { source_path: String, reason: String },
    TaskChangeRejected { title: String, reason: String },
    LowSpace,
    KeyRejected,
    RegistrationNeeded,
}

pub trait DeliveryNotifier: Send + Sync {
    fn notify(&self, notice: DeliveryNotice);
    fn log(&self, message: &str);
}
