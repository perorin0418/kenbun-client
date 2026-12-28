use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Utc};

use crate::delivery::domain::document_shipment::DocumentShipment;
use crate::delivery::domain::missing_report::MissingReport;
use crate::delivery::domain::ports::{ConnectionStore, ResultStore, ShipmentStore};
use crate::delivery::domain::received_results::ReceivedResults;
use crate::delivery::domain::recording_shipment::RecordingShipment;
use crate::delivery::domain::server_connection::ServerConnection;
use crate::delivery::domain::task_change_queue::TaskChangeQueue;
use crate::platform::json_store::JsonStore;

const RECORDINGS: &str = "recordings";
const DOCUMENTS: &str = "documents";
const MISSING: &str = "missing_reports";
const QUEUES: &str = "task_changes";
const VALUES: &str = "values";

/// 送信と保管の状態の保存先。
#[derive(Clone)]
pub struct DeliveryStore(Arc<JsonStore>);

impl DeliveryStore {
    pub fn open(path: &Path) -> Result<Self, String> {
        JsonStore::open(path).map(|store| Self(Arc::new(store)))
    }
}

impl ShipmentStore for DeliveryStore {
    fn recordings(&self) -> Vec<RecordingShipment> {
        let mut found: Vec<RecordingShipment> = self.0.all(RECORDINGS);
        found.sort_by_key(|r| r.started_at());
        found
    }
    fn save_recording(&self, shipment: &RecordingShipment) -> Result<(), String> {
        self.0.put(RECORDINGS, shipment.segment_id(), shipment)
    }
    fn delete_recording(&self, segment_id: &str) -> Result<(), String> {
        self.0.delete(RECORDINGS, segment_id)
    }
    fn documents(&self) -> Vec<DocumentShipment> {
        let mut found: Vec<DocumentShipment> = self.0.all(DOCUMENTS);
        found.sort_by_key(|d| d.observed_at());
        found
    }
    fn save_document(&self, shipment: &DocumentShipment) -> Result<(), String> {
        self.0.put(DOCUMENTS, &source_key(shipment.source_path(), shipment.observed_at()), shipment)
    }
    fn delete_document(&self, shipment: &DocumentShipment) -> Result<(), String> {
        self.0.delete(DOCUMENTS, &source_key(shipment.source_path(), shipment.observed_at()))
    }
    fn missing_reports(&self) -> Vec<MissingReport> {
        let mut found: Vec<MissingReport> = self.0.all(MISSING);
        found.sort_by_key(|r| r.observed_at());
        found
    }
    fn save_missing_report(&self, report: &MissingReport) -> Result<(), String> {
        self.0.put(MISSING, &source_key(report.source_path(), report.observed_at()), report)
    }
    fn delete_missing_report(&self, report: &MissingReport) -> Result<(), String> {
        self.0.delete(MISSING, &source_key(report.source_path(), report.observed_at()))
    }
    fn server_time(&self) -> Option<DateTime<Utc>> {
        self.0.get(VALUES, "server_time")
    }
    fn save_server_time(&self, at: DateTime<Utc>) -> Result<(), String> {
        self.0.put(VALUES, "server_time", &at)
    }
}

impl ResultStore for DeliveryStore {
    fn results(&self) -> ReceivedResults {
        self.0.get(VALUES, "results").unwrap_or_default()
    }
    fn save_results(&self, results: &ReceivedResults) -> Result<(), String> {
        self.0.put(VALUES, "results", results)
    }
    fn queues(&self) -> Vec<TaskChangeQueue> {
        self.0.all(QUEUES)
    }
    fn save_queue(&self, queue: &TaskChangeQueue) -> Result<(), String> {
        self.0.put(QUEUES, queue.task_id(), queue)
    }
}

impl ConnectionStore for DeliveryStore {
    fn connection(&self) -> ServerConnection {
        self.0.get(VALUES, "connection").unwrap_or_default()
    }
    fn save_connection(&self, connection: &ServerConnection) -> Result<(), String> {
        self.0.put(VALUES, "connection", connection)
    }
}

/// Windows のパスに使えない文字で区切る
fn source_key(path: &str, observed_at: DateTime<Utc>) -> String {
    format!("{path}|{}", observed_at.timestamp_millis())
}
