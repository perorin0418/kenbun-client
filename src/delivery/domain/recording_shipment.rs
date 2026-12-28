use crate::delivery::domain::carried_values::{RecordedSegment, SegmentKind};
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};


/// 内容の不一致か、アップロード用の URL の 4xx が、この回数続いたら、受け付けられなかったものとする
const CONTENT_FAILURE_LIMIT: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShipmentState {
    Waiting,
    Sending,
    Sent,
    Rejected,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShipmentError {
    InvalidTransition { from: ShipmentState, operation: &'static str },
    /// 再生しているので、閉じるまで削除できない
    Lent,
}

/// 1 件の録画か録音の、送信と保管。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingShipment {
    segment_id: String,
    kind: SegmentKind,
    monitor_number: Option<u32>,
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    path: PathBuf,
    size_bytes: u64,
    /// 受け取ったときに 1 回だけ計算した値（INV-0318-HASH-ONCE）
    sha256: String,
    upload_id: String,
    state: ShipmentState,
    content_failures: u32,
    rejected_reason: Option<String>,
    /// 再生のために貸している数。起動したときは、すべて返されたものとする
    #[serde(skip)]
    lent: u32,
}

impl RecordingShipment {
    pub fn accept(segment: &RecordedSegment, size_bytes: u64, sha256: String, upload_id: String) -> Self {
        Self {
            segment_id: segment.segment_id.clone(),
            kind: segment.kind,
            monitor_number: segment.monitor_number,
            started_at: segment.started_at,
            ended_at: segment.ended_at,
            path: segment.path.clone(),
            size_bytes,
            sha256,
            upload_id,
            state: ShipmentState::Waiting,
            content_failures: 0,
            rejected_reason: None,
            lent: 0,
        }
    }

    pub fn segment_id(&self) -> &str {
        &self.segment_id
    }

    pub fn kind(&self) -> SegmentKind {
        self.kind
    }

    pub fn monitor_number(&self) -> Option<u32> {
        self.monitor_number
    }

    pub fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

    pub fn ended_at(&self) -> DateTime<Utc> {
        self.ended_at
    }

    pub fn path(&self) -> &PathBuf {
        &self.path
    }

    pub fn size_bytes(&self) -> u64 {
        self.size_bytes
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    pub fn upload_id(&self) -> &str {
        &self.upload_id
    }

    pub fn state(&self) -> ShipmentState {
        self.state
    }

    pub fn rejected_reason(&self) -> Option<&str> {
        self.rejected_reason.as_deref()
    }

    pub fn is_unsent(&self) -> bool {
        matches!(self.state, ShipmentState::Waiting | ShipmentState::Sending)
    }

    pub fn begin(&mut self) -> Result<(), ShipmentError> {
        self.transit(&[ShipmentState::Waiting], ShipmentState::Sending, "begin")
    }

    /// 送信を途中でやめて、後でやり直す。
    pub fn interrupt(&mut self) -> Result<(), ShipmentError> {
        self.transit(&[ShipmentState::Sending], ShipmentState::Waiting, "interrupt")
    }

    /// サーバーが受け取ったと答えたときだけ呼ぶ（INV-0301-CONFIRMED）。
    pub fn confirm(&mut self) -> Result<(), ShipmentError> {
        self.transit(&[ShipmentState::Sending], ShipmentState::Sent, "confirm")
    }

    pub fn reject(&mut self, reason: &str) -> Result<(), ShipmentError> {
        self.transit(&[ShipmentState::Sending], ShipmentState::Rejected, "reject")?;
        self.rejected_reason = Some(reason.to_string());
        Ok(())
    }

    /// 内容が一致しなかったか、アップロード用の URL が 4xx を返した。3 回続いたら受け付けられなかったものとする。
    pub fn content_failed(&mut self, reason: &str) -> Result<(), ShipmentError> {
        self.content_failures += 1;
        if self.content_failures >= CONTENT_FAILURE_LIMIT { self.reject(reason) } else { self.interrupt() }
    }

    /// サーバーが、同じ upload_id で違う内容を受け取っていると答えた（INV-0305-SAME-ID）。
    pub fn conflicted(&mut self, new_upload_id: String) -> Result<(), ShipmentError> {
        self.interrupt()?;
        self.upload_id = new_upload_id;
        Ok(())
    }

    /// 受け付けられなかったものを、本人が「もう一度送る」にした。
    pub fn resend(&mut self) -> Result<(), ShipmentError> {
        self.transit(&[ShipmentState::Rejected], ShipmentState::Waiting, "resend")?;
        self.content_failures = 0;
        self.rejected_reason = None;
        Ok(())
    }

    /// 受け付けられなかったものを、本人が「削除する」にした。
    pub fn discard(&mut self) -> Result<(), ShipmentError> {
        self.delete_from(&[ShipmentState::Rejected], "discard")
    }

    /// 残す期間が過ぎたか、空き容量が足りないので削除する。
    pub fn expire(&mut self) -> Result<(), ShipmentError> {
        self.delete_from(&[ShipmentState::Sent], "expire")
    }

    pub fn is_lent(&self) -> bool {
        self.lent > 0
    }

    pub fn lend(&mut self) {
        self.lent += 1;
    }

    pub fn give_back(&mut self) {
        self.lent = self.lent.saturating_sub(1);
    }

    fn delete_from(&mut self, from: &[ShipmentState], operation: &'static str) -> Result<(), ShipmentError> {
        if self.is_lent() {
            return Err(ShipmentError::Lent);
        }
        self.transit(from, ShipmentState::Deleted, operation)
    }

    fn transit(
        &mut self,
        from: &[ShipmentState],
        to: ShipmentState,
        operation: &'static str,
    ) -> Result<(), ShipmentError> {
        if !from.contains(&self.state) {
            return Err(ShipmentError::InvalidTransition { from: self.state, operation });
        }
        self.state = to;
        Ok(())
    }
}
