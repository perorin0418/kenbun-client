use crate::delivery::domain::ports::ServerFailure;

/// アップロードのほかの操作に失敗したとき、アプリがどうするか。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallFailure {
    /// 待ってからやり直す。`reached` は、サーバーが答えたか
    Retry { retry_after_seconds: Option<u64>, reached: bool },
    KeyRejected,
    BadCertificate,
    /// やり直しても受け付けられない
    Rejected { reason: String },
}

pub const FILE_MISSING: &str = "送るファイルが見つかりません";
pub const FILE_CHANGED: &str = "送るファイルの大きさが、記録したときと違います";

/// 待ってからやり直せば、成功することがある状態コード。
pub fn is_temporary(status: u16) -> bool {
    status >= 500 || status == 408 || status == 429
}

impl From<ServerFailure> for CallFailure {
    fn from(failure: ServerFailure) -> Self {
        match failure {
            ServerFailure::Unreachable => Self::Retry { retry_after_seconds: None, reached: false },
            ServerFailure::BadCertificate => Self::BadCertificate,
            ServerFailure::FileMissing => Self::Rejected { reason: FILE_MISSING.into() },
            ServerFailure::FileChanged => Self::Rejected { reason: FILE_CHANGED.into() },
            ServerFailure::FileBusy => Self::Retry { retry_after_seconds: None, reached: true },
            ServerFailure::Answered { status: 401, .. } => Self::KeyRejected,
            ServerFailure::Answered { status, retry_after_seconds, .. } if is_temporary(status) => {
                Self::Retry { retry_after_seconds, reached: true }
            }
            ServerFailure::Answered { status, message, .. } => {
                Self::Rejected { reason: format!("サーバーが受け付けませんでした（{status}）：{message}") }
            }
        }
    }
}
