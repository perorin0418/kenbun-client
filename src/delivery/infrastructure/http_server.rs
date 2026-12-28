use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use serde::de::DeserializeOwned;
use ureq::http::Response;
use ureq::{Agent, Body, SendBody};

use super::wire::{
    BadResponse, DaySummaryResponse, ErrorResponse, MissingDocumentRequest, SearchRequest, SearchResponse,
    StatusResponse, TaskBody, TaskChangeRequest, TaskListResponse, UploadReceiptResponse, UploadStartRequest,
    UploadTicketResponse, date_time_text,
};
use crate::delivery::domain::carried_values::{SearchQuery, TaskChange};
use crate::delivery::domain::day_summary::DaySummary;
use crate::delivery::domain::device_key::DeviceKey;
use crate::delivery::domain::ports::{
    KenbunServer, ServerFailure, ServerGateway, ServerStatus, UploadRequest, UploadTarget, UploadTicket,
};
use crate::delivery::domain::search_result::SearchResult;
use crate::delivery::domain::task::{Task, TaskList};
use crate::platform::log;
use crate::platform::web::{self, Trust};

/// 公開契約どおりに、HTTPS でサーバーを呼び出す。
pub struct HttpGateway {
    agent: Agent,
}

impl HttpGateway {
    pub fn new(trust: &Trust) -> Self {
        Self { agent: web::agent(trust, 0) }
    }
}

impl ServerGateway for HttpGateway {
    fn connect(&self, host: &str, key: &DeviceKey) -> Arc<dyn KenbunServer> {
        Arc::new(HttpServer { agent: self.agent.clone(), base: format!("https://{host}/v1"), key: key.clone() })
    }
}

/// 読み取りに失敗したことを覚えておくファイル。
struct Watched {
    file: File,
    has_failed: bool,
}

impl Read for Watched {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let result = self.file.read(buffer);
        self.has_failed |= result.is_err();
        result
    }
}

struct HttpServer {
    agent: Agent,
    base: String,
    key: DeviceKey,
}

impl HttpServer {
    fn authorization(&self) -> String {
        format!("Bearer {}", self.key.expose())
    }

    fn get(&self, path: &str) -> Result<Response<Body>, ServerFailure> {
        let request = self.agent.get(format!("{}{path}", self.base));
        answered(request.header("Authorization", self.authorization()).call())
    }

    fn post(&self, path: &str, body: &impl Serialize) -> Result<Response<Body>, ServerFailure> {
        let request = self.agent.post(format!("{}{path}", self.base));
        answered(request.header("Authorization", self.authorization()).send_json(body))
    }
}

impl KenbunServer for HttpServer {
    fn start_upload(&self, request: &UploadRequest) -> Result<UploadTicket, ServerFailure> {
        let mut response = self.post("/uploads", &UploadStartRequest::new(request))?;
        let now = server_time(&response).unwrap_or_else(Utc::now);
        let body: UploadTicketResponse = json(&mut response)?;
        body.into_ticket(now).map_err(not_as_agreed)
    }

    fn put_content(&self, target: &UploadTarget, file: &Path, size_bytes: u64) -> Result<(), ServerFailure> {
        let opened = File::open(file).and_then(|f| f.metadata().map(|m| (f, m.len())));
        let (content, size_now) = opened.map_err(|e| {
            log::write(&format!("送るファイルを開けませんでした。{e}"));
            if e.kind() == ErrorKind::NotFound { ServerFailure::FileMissing } else { ServerFailure::FileBusy }
        })?;
        if size_now != size_bytes {
            log::write(&format!("送るファイルの大きさが変わっています（{size_bytes} → {size_now} バイト）"));
            return Err(ServerFailure::FileChanged);
        }
        let mut content = Watched { file: content, has_failed: false };
        let mut request = self.agent.put(&target.url);
        for (name, value) in &target.headers {
            request = request.header(name, value);
        }
        // サーバーが指定していれば、二重に付けない
        if !target.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("Content-Length")) {
            request = request.header("Content-Length", size_bytes.to_string());
        }
        let result = answered(request.send(SendBody::from_reader(&mut content))).map(|_| ());
        // 通信の失敗と区別する
        if result.is_err() && content.has_failed { Err(ServerFailure::FileBusy) } else { result }
    }

    fn complete_upload(&self, upload_id: &str) -> Result<DateTime<Utc>, ServerFailure> {
        let request = self.agent.post(format!("{}/uploads/{upload_id}/complete", self.base));
        let mut response = answered(request.header("Authorization", self.authorization()).send_empty())?;
        let body: UploadReceiptResponse = json(&mut response)?;
        body.into_received_at(upload_id).map_err(not_as_agreed)
    }

    fn report_missing(&self, source_path: &str, observed_at: DateTime<Utc>) -> Result<(), ServerFailure> {
        let body =
            MissingDocumentRequest { source_path: source_path.into(), observed_at: date_time_text(observed_at) };
        self.post("/documents/missing", &body).map(|_| ())
    }

    fn get_status(&self) -> Result<ServerStatus, ServerFailure> {
        let body: StatusResponse = json(&mut self.get("/status")?)?;
        body.into_status().map_err(not_as_agreed)
    }

    fn get_day(&self, date: NaiveDate) -> Result<DaySummary, ServerFailure> {
        let body: DaySummaryResponse = json(&mut self.get(&format!("/days/{date}"))?)?;
        body.into_summary().map_err(not_as_agreed)
    }

    fn list_tasks(&self, date: NaiveDate) -> Result<TaskList, ServerFailure> {
        let body: TaskListResponse = json(&mut self.get(&format!("/tasks?date={date}"))?)?;
        body.into_list().map_err(not_as_agreed)
    }

    fn put_task(&self, change: &TaskChange) -> Result<Task, ServerFailure> {
        let request = self.agent.put(format!("{}/tasks/{}", self.base, change.task_id));
        let request = request.header("Authorization", self.authorization());
        let body: TaskBody = json(&mut answered(request.send_json(TaskChangeRequest::new(change)))?)?;
        body.into_task().map_err(not_as_agreed)
    }

    fn search(&self, query: &SearchQuery) -> Result<SearchResult, ServerFailure> {
        let body: SearchResponse = json(&mut self.post("/search", &SearchRequest::new(query))?)?;
        body.into_result().map_err(not_as_agreed)
    }
}

/// 2xx の応答だけを成功とする。
fn answered(result: Result<Response<Body>, ureq::Error>) -> Result<Response<Body>, ServerFailure> {
    let mut response = result.map_err(|e| {
        if web::is_bad_certificate(&e) { ServerFailure::BadCertificate } else { ServerFailure::Unreachable }
    })?;
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status().as_u16();
    // 転送には従わない。混み合っているときと同じように、待ってからやり直す
    let status = if (300..400).contains(&status) { 503 } else { status };
    let body: Option<ErrorResponse> = response.body_mut().read_json().ok();
    Err(match body {
        Some(e) => ServerFailure::Answered {
            status,
            code: Some(e.code),
            message: e.message,
            retry_after_seconds: e.retry_after_seconds,
        },
        None => ServerFailure::Answered { status, code: None, message: String::new(), retry_after_seconds: None },
    })
}

fn json<T: DeserializeOwned>(response: &mut Response<Body>) -> Result<T, ServerFailure> {
    response.body_mut().read_json().map_err(|e| not_as_agreed(BadResponse(e.to_string())))
}

/// 公開契約と違う応答は、サーバーの障害と同じように、待ってからやり直す。
fn not_as_agreed(e: BadResponse) -> ServerFailure {
    log::write(&format!("サーバーの応答を読めませんでした。{}", e.0));
    ServerFailure::Answered { status: 502, code: None, message: e.0, retry_after_seconds: None }
}

/// 応答の Date ヘッダー。PC の時計がずれていても、URL の期限を正しく数えるために使う
fn server_time(response: &Response<Body>) -> Option<DateTime<Utc>> {
    let text = response.headers().get("date")?.to_str().ok()?;
    DateTime::parse_from_rfc2822(text).ok().map(|at| at.with_timezone(&Utc))
}
