use chrono::{DateTime, Utc};

use super::server_call::{FILE_CHANGED, FILE_MISSING, is_temporary};
use crate::delivery::domain::ports::{
    KenbunServer, ServerFailure, Stopwatch, UploadRequest, UploadTarget, UploadTicket,
};

/// 1 回の送信の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadOutcome {
    /// サーバーが受け取ったと答えた。すでに受け取っていたときは、日時は分からない
    Received { received_at: Option<DateTime<Utc>> },
    /// 待ってから、始めからやり直す
    Retry { retry_after_seconds: Option<u64>, reached: bool },
    /// 内容が一致しないか、アップロード用の URL が 4xx を返した。続く回数を数える
    ContentFailed { reason: String },
    /// 新しい upload_id で始める
    Conflict,
    /// やり直しても受け付けられない
    Rejected { reason: String },
    KeyRejected,
    BadCertificate,
    /// サーバーには接続できるのに、アップロード先に接続できない。待ってから、始めからやり直す
    StorageFailed { reason: &'static str },
}

/// 公開契約の順（始める → 内容を送る → 完了を伝える）で、1 件を送る。
pub fn upload(server: &dyn KenbunServer, stopwatch: &dyn Stopwatch, request: &UploadRequest) -> UploadOutcome {
    let target = match server.start_upload(request) {
        Ok(UploadTicket::AlreadyReceived) => return UploadOutcome::Received { received_at: None },
        Ok(UploadTicket::Required(target)) => target,
        Err(failure) => return after_start(failure),
    };
    let issued = stopwatch.elapsed_ms();
    if !is_https(&target) {
        // HTTPS でない相手には送らない（INV-0313-HTTPS）
        return UploadOutcome::Retry { retry_after_seconds: None, reached: true };
    }
    if let Err(failure) = server.put_content(&target, &request.file, request.size_bytes) {
        let expired = stopwatch.elapsed_ms() - issued >= target.valid_for_ms;
        return after_put(failure, expired);
    }
    match server.complete_upload(&request.upload_id) {
        Ok(received_at) => UploadOutcome::Received { received_at: Some(received_at) },
        Err(failure) => after_complete(failure),
    }
}

fn is_https(target: &UploadTarget) -> bool {
    target.url.get(..8).is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
}

/// どの操作にも共通の、やり直すかどうかの判断。操作ごとに違うものは None。
fn common(failure: &ServerFailure) -> Option<UploadOutcome> {
    match failure {
        ServerFailure::Unreachable => Some(UploadOutcome::Retry { retry_after_seconds: None, reached: false }),
        ServerFailure::BadCertificate => Some(UploadOutcome::BadCertificate),
        ServerFailure::FileMissing => Some(UploadOutcome::Rejected { reason: FILE_MISSING.into() }),
        ServerFailure::FileChanged => Some(UploadOutcome::ContentFailed { reason: FILE_CHANGED.into() }),
        ServerFailure::FileBusy => Some(UploadOutcome::Retry { retry_after_seconds: None, reached: true }),
        ServerFailure::Answered { status, retry_after_seconds, .. } if is_temporary(*status) => {
            Some(UploadOutcome::Retry { retry_after_seconds: *retry_after_seconds, reached: true })
        }
        ServerFailure::Answered { .. } => None,
    }
}

fn after_start(failure: ServerFailure) -> UploadOutcome {
    if let Some(outcome) = common(&failure) {
        return outcome;
    }
    match failure {
        ServerFailure::Answered { status: 401, .. } => UploadOutcome::KeyRejected,
        ServerFailure::Answered { status: 409, .. } => UploadOutcome::Conflict,
        ServerFailure::Answered { status, message, .. } => rejected(status, &message),
        _ => UploadOutcome::Retry { retry_after_seconds: None, reached: false },
    }
}

fn after_put(failure: ServerFailure, expired: bool) -> UploadOutcome {
    // サーバーは直前に答えている。アップロード先だけに接続できないので、待ち時間を延ばしながらやり直す
    match failure {
        ServerFailure::Unreachable => return UploadOutcome::StorageFailed { reason: "接続できません" },
        ServerFailure::BadCertificate => {
            return UploadOutcome::StorageFailed { reason: "証明書を検証できません" };
        }
        _ => {}
    }
    if let Some(outcome) = common(&failure) {
        return outcome;
    }
    match failure {
        ServerFailure::Answered { status, .. } if (400..500).contains(&status) && !expired => {
            UploadOutcome::ContentFailed {
                reason: format!("アップロード用の URL が受け付けませんでした（{status}）"),
            }
        }
        _ => UploadOutcome::Retry { retry_after_seconds: None, reached: true },
    }
}

fn after_complete(failure: ServerFailure) -> UploadOutcome {
    if let Some(outcome) = common(&failure) {
        return outcome;
    }
    match failure {
        ServerFailure::Answered { status: 401, .. } => UploadOutcome::KeyRejected,
        // 内容が届いていないか、サーバーが覚えていない。始めからやり直す
        ServerFailure::Answered { status: 404, .. } => {
            UploadOutcome::Retry { retry_after_seconds: None, reached: true }
        }
        ServerFailure::Answered { status: 409, code, .. } if code.as_deref() == Some("content_mismatch") => {
            UploadOutcome::ContentFailed { reason: "送った内容が、記録した内容と一致しませんでした".into() }
        }
        ServerFailure::Answered { status: 409, .. } => {
            UploadOutcome::Retry { retry_after_seconds: None, reached: true }
        }
        ServerFailure::Answered { status, message, .. } => rejected(status, &message),
        _ => UploadOutcome::Retry { retry_after_seconds: None, reached: false },
    }
}

fn rejected(status: u16, message: &str) -> UploadOutcome {
    let reason = if status == 413 {
        "大きさが上限（5,000,000,000 バイト）を超えています".to_string()
    } else {
        format!("サーバーが受け付けませんでした（{status}）：{message}")
    };
    UploadOutcome::Rejected { reason }
}
