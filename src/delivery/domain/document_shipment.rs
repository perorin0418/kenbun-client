use crate::delivery::domain::carried_values::CollectedFile;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};


const CONTENT_FAILURE_LIMIT: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentState {
    Waiting,
    Sending,
    Sent,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidDocumentTransition {
    pub from: DocumentState,
    pub operation: &'static str,
}

/// 1 件の資料の送信。送り終えたらコピーを削除するので、保管はしない（INV-0306-COPY-REMOVED）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentShipment {
    source_path: String,
    modified_at: DateTime<Utc>,
    observed_at: DateTime<Utc>,
    size_bytes: u64,
    copy: PathBuf,
    sha256: String,
    upload_id: String,
    state: DocumentState,
    content_failures: u32,
}

impl DocumentShipment {
    pub fn accept(file: &CollectedFile, copy: PathBuf, sha256: String, upload_id: String) -> Self {
        Self {
            source_path: file.source_path.clone(),
            modified_at: file.modified_at,
            observed_at: file.observed_at,
            size_bytes: file.size_bytes,
            copy,
            sha256,
            upload_id,
            state: DocumentState::Waiting,
            content_failures: 0,
        }
    }

    pub fn source_path(&self) -> &str {
        &self.source_path
    }

    pub fn modified_at(&self) -> DateTime<Utc> {
        self.modified_at
    }

    pub fn observed_at(&self) -> DateTime<Utc> {
        self.observed_at
    }

    pub fn size_bytes(&self) -> u64 {
        self.size_bytes
    }

    pub fn copy(&self) -> &PathBuf {
        &self.copy
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    pub fn upload_id(&self) -> &str {
        &self.upload_id
    }

    pub fn state(&self) -> DocumentState {
        self.state
    }

    /// 同じパス・同じ確認した日時の資料は、2 回受け取っても 1 件とする（INV-0319-DOCUMENT-ONCE）。
    pub fn is_same(&self, file: &CollectedFile) -> bool {
        self.source_path == file.source_path && self.observed_at == file.observed_at
    }

    /// まだ送り始めていない古い内容を、新しい内容に置き換える（INV-0307-REPLACE-OLD）。
    pub fn replace_content(&mut self, newer: Self) -> Result<(), InvalidDocumentTransition> {
        self.require(&[DocumentState::Waiting], "replace_content")?;
        *self = newer;
        Ok(())
    }

    pub fn begin(&mut self) -> Result<(), InvalidDocumentTransition> {
        self.transit(&[DocumentState::Waiting], DocumentState::Sending, "begin")
    }

    pub fn interrupt(&mut self) -> Result<(), InvalidDocumentTransition> {
        self.transit(&[DocumentState::Sending], DocumentState::Waiting, "interrupt")
    }

    pub fn confirm(&mut self) -> Result<(), InvalidDocumentTransition> {
        self.transit(&[DocumentState::Sending], DocumentState::Sent, "confirm")
    }

    pub fn reject(&mut self) -> Result<(), InvalidDocumentTransition> {
        self.transit(&[DocumentState::Sending], DocumentState::Rejected, "reject")
    }

    pub fn content_failed(&mut self) -> Result<(), InvalidDocumentTransition> {
        self.content_failures += 1;
        if self.content_failures >= CONTENT_FAILURE_LIMIT { self.reject() } else { self.interrupt() }
    }

    pub fn conflicted(&mut self, new_upload_id: String) -> Result<(), InvalidDocumentTransition> {
        self.interrupt()?;
        self.upload_id = new_upload_id;
        Ok(())
    }

    fn require(&self, from: &[DocumentState], operation: &'static str) -> Result<(), InvalidDocumentTransition> {
        if from.contains(&self.state) {
            Ok(())
        } else {
            Err(InvalidDocumentTransition { from: self.state, operation })
        }
    }

    fn transit(
        &mut self,
        from: &[DocumentState],
        to: DocumentState,
        operation: &'static str,
    ) -> Result<(), InvalidDocumentTransition> {
        self.require(from, operation)?;
        self.state = to;
        Ok(())
    }
}
