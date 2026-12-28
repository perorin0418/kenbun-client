//! 公開契約（spec/external/kenbun-server/openapi.yaml）の JSON の形と、アプリの中の値との変換。

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

use crate::delivery::domain::carried_values::{SearchQuery, SegmentKind, TaskChange};
use crate::delivery::domain::day_summary::{Activity, AnalysisState, DaySummary};
use crate::delivery::domain::ports::{ServerStatus, UploadRequest, UploadSubject, UploadTarget, UploadTicket};
use crate::delivery::domain::search_result::{SearchHit, SearchResult};
use crate::delivery::domain::task::{Task, TaskList, TaskOrigin, TaskState};

#[derive(Debug, Deserialize)]
pub struct StatusResponse {
    pub device_id: String,
    pub device_name: String,
    pub server_time: String,
}

#[derive(Debug, Serialize)]
pub struct UploadStartRequest {
    pub upload_id: String,
    pub kind: String,
    pub content_type: String,
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monitor: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UploadTicketResponse {
    pub state: String,
    pub upload_url: Option<String>,
    pub upload_headers: Option<BTreeMap<String, String>>,
    pub expires_at: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UploadReceiptResponse {
    pub upload_id: String,
    pub state: String,
    pub received_at: String,
}

#[derive(Debug, Serialize)]
pub struct MissingDocumentRequest {
    pub source_path: String,
    pub observed_at: String,
}

#[derive(Debug, Deserialize)]
pub struct DaySummaryResponse {
    pub date: String,
    pub analysis_state: String,
    pub analyzed_until: Option<String>,
    pub activities: Vec<ActivityBody>,
}

#[derive(Debug, Deserialize)]
pub struct ActivityBody {
    pub activity_id: String,
    pub started_at: String,
    pub ended_at: String,
    pub title: String,
    pub description: String,
}

#[derive(Debug, Deserialize)]
pub struct TaskListResponse {
    pub analyzed_until: Option<String>,
    pub tasks: Vec<TaskBody>,
}

#[derive(Debug, Deserialize)]
pub struct TaskBody {
    pub task_id: String,
    pub change_number: u64,
    pub title: String,
    pub note: String,
    pub planned_date: String,
    pub state: String,
    pub origin: String,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct TaskChangeRequest {
    pub change_number: u64,
    pub title: String,
    pub note: String,
    pub planned_date: String,
    pub state: String,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct SearchRequest {
    pub text: String,
    pub limit: u32,
}

#[derive(Debug, Deserialize)]
pub struct SearchResponse {
    pub hits: Vec<SearchHitBody>,
}

#[derive(Debug, Deserialize)]
pub struct SearchHitBody {
    pub kind: String,
    pub title: String,
    pub excerpt: String,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub source_path: Option<String>,
    pub at_source: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct ErrorResponse {
    pub code: String,
    pub message: String,
    pub retry_after_seconds: Option<u64>,
}

/// 応答の内容が、公開契約の形と違う。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadResponse(pub String);

fn bad(what: &str) -> BadResponse {
    BadResponse(format!("応答の {what} が、公開契約と違います"))
}

/// ミリ秒まで書く。時差は Z（UTC）
pub fn date_time_text(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn date_time(text: &str, what: &str) -> Result<DateTime<Utc>, BadResponse> {
    DateTime::parse_from_rfc3339(text).map(|at| at.with_timezone(&Utc)).map_err(|_| bad(what))
}

fn optional_date_time(text: Option<&String>, what: &str) -> Result<Option<DateTime<Utc>>, BadResponse> {
    text.map(|t| date_time(t, what)).transpose()
}

fn date(text: &str, what: &str) -> Result<NaiveDate, BadResponse> {
    text.parse().map_err(|_| bad(what))
}

impl UploadStartRequest {
    pub fn new(request: &UploadRequest) -> Self {
        let mut body = Self {
            upload_id: request.upload_id.clone(),
            kind: String::new(),
            content_type: String::new(),
            size_bytes: request.size_bytes,
            sha256: request.sha256.clone(),
            started_at: None,
            ended_at: None,
            monitor: None,
            source_path: None,
            modified_at: None,
            observed_at: None,
        };
        match &request.subject {
            UploadSubject::Recording { kind, started_at, ended_at, monitor_number } => {
                body.kind = kind.as_str().into();
                body.content_type =
                    if *kind == SegmentKind::ScreenVideo { "video/mp4" } else { "audio/mp4" }.into();
                body.started_at = Some(date_time_text(*started_at));
                body.ended_at = Some(date_time_text(*ended_at));
                body.monitor = *monitor_number;
            }
            UploadSubject::Document { source_path, modified_at, observed_at } => {
                body.kind = "document".into();
                body.content_type = document_type(source_path).into();
                body.source_path = Some(source_path.clone());
                body.modified_at = Some(date_time_text(*modified_at));
                body.observed_at = Some(date_time_text(*observed_at));
            }
        }
        body
    }
}

/// 拡張子から決める資料の種類。
fn document_type(path: &str) -> &'static str {
    let extension = path.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
    match extension.as_str() {
        "txt" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "pdf" => "application/pdf",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "xlsm" => "application/vnd.ms-excel.sheet.macroEnabled.12",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
}

impl StatusResponse {
    pub fn into_status(self) -> Result<ServerStatus, BadResponse> {
        let server_time = date_time(&self.server_time, "server_time")?;
        Ok(ServerStatus { device_id: self.device_id, device_name: self.device_name, server_time })
    }
}

impl UploadTicketResponse {
    /// `now` は、応答を受け取ったときの日時。応答にサーバーの日時があれば、それを使う
    pub fn into_ticket(self, now: DateTime<Utc>) -> Result<UploadTicket, BadResponse> {
        if self.state == "received" {
            return Ok(UploadTicket::AlreadyReceived);
        }
        if self.state != "upload_required" {
            return Err(bad("state"));
        }
        let expires_at = date_time(&self.expires_at.ok_or_else(|| bad("expires_at"))?, "expires_at")?;
        Ok(UploadTicket::Required(UploadTarget {
            url: self.upload_url.ok_or_else(|| bad("upload_url"))?,
            headers: self.upload_headers.ok_or_else(|| bad("upload_headers"))?.into_iter().collect(),
            valid_for_ms: (expires_at - now).num_milliseconds(),
        }))
    }
}

impl UploadReceiptResponse {
    pub fn into_received_at(self, upload_id: &str) -> Result<DateTime<Utc>, BadResponse> {
        if self.state != "received" || self.upload_id != upload_id {
            return Err(bad("state か upload_id"));
        }
        date_time(&self.received_at, "received_at")
    }
}

impl DaySummaryResponse {
    pub fn into_summary(self) -> Result<DaySummary, BadResponse> {
        let analysis_state = match self.analysis_state.as_str() {
            "no_recordings" => AnalysisState::NoRecordings,
            "in_progress" => AnalysisState::InProgress,
            "up_to_date" => AnalysisState::UpToDate,
            _ => return Err(bad("analysis_state")),
        };
        Ok(DaySummary {
            date: date(&self.date, "date")?,
            analysis_state,
            analyzed_until: optional_date_time(self.analyzed_until.as_ref(), "analyzed_until")?,
            activities: self.activities.into_iter().map(ActivityBody::into_activity).collect::<Result<_, _>>()?,
        })
    }
}

impl ActivityBody {
    fn into_activity(self) -> Result<Activity, BadResponse> {
        Ok(Activity {
            started_at: date_time(&self.started_at, "started_at")?,
            ended_at: date_time(&self.ended_at, "ended_at")?,
            activity_id: self.activity_id,
            title: self.title,
            description: self.description,
        })
    }
}

impl TaskListResponse {
    pub fn into_list(self) -> Result<TaskList, BadResponse> {
        Ok(TaskList {
            analyzed_until: optional_date_time(self.analyzed_until.as_ref(), "analyzed_until")?,
            tasks: self.tasks.into_iter().map(TaskBody::into_task).collect::<Result<_, _>>()?,
        })
    }
}

impl TaskBody {
    pub fn into_task(self) -> Result<Task, BadResponse> {
        Ok(Task {
            planned_date: date(&self.planned_date, "planned_date")?,
            state: match self.state.as_str() {
                "open" => TaskState::Open,
                "done" => TaskState::Done,
                "dismissed" => TaskState::Dismissed,
                _ => return Err(bad("state")),
            },
            origin: match self.origin.as_str() {
                "analysis" => TaskOrigin::Analysis,
                "user" => TaskOrigin::User,
                _ => return Err(bad("origin")),
            },
            created_at: date_time(&self.created_at, "created_at")?,
            task_id: self.task_id,
            change_number: self.change_number,
            title: self.title,
            note: self.note,
        })
    }
}

impl TaskChangeRequest {
    pub fn new(change: &TaskChange) -> Self {
        let state = match change.state {
            TaskState::Open => "open",
            TaskState::Done => "done",
            TaskState::Dismissed => "dismissed",
        };
        Self {
            change_number: change.change_number,
            title: change.title.clone(),
            note: change.note.clone(),
            planned_date: change.planned_date.to_string(),
            state: state.into(),
            created_at: date_time_text(change.created_at),
        }
    }
}

impl SearchRequest {
    pub fn new(query: &SearchQuery) -> Self {
        Self { text: query.text().into(), limit: query.limit() }
    }
}

impl SearchResponse {
    /// 知らない種類の結果は除く（POL-0306-UNKNOWN-KIND）。
    pub fn into_result(self) -> Result<SearchResult, BadResponse> {
        let hits: Vec<_> = self.hits.into_iter().map(SearchHitBody::into_hit).collect::<Result<_, _>>()?;
        Ok(SearchResult { hits: hits.into_iter().flatten().collect() })
    }
}

impl SearchHitBody {
    fn into_hit(self) -> Result<Option<SearchHit>, BadResponse> {
        let (title, excerpt) = (self.title, self.excerpt);
        Ok(match self.kind.as_str() {
            "activity" => {
                let started_at = optional_date_time(self.started_at.as_ref(), "started_at")?;
                let ended_at = optional_date_time(self.ended_at.as_ref(), "ended_at")?;
                Some(SearchHit::Activity {
                    title,
                    excerpt,
                    started_at: started_at.ok_or_else(|| bad("started_at"))?,
                    ended_at: ended_at.ok_or_else(|| bad("ended_at"))?,
                })
            }
            "document" => Some(SearchHit::Document {
                title,
                excerpt,
                source_path: self.source_path.ok_or_else(|| bad("source_path"))?,
                at_source: self.at_source.ok_or_else(|| bad("at_source"))?,
            }),
            _ => None,
        })
    }
}
