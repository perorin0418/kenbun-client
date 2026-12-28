use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::recorded_segment::{RecordedSegment, SegmentKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentFileState {
    Writing,
    Closed,
    HandedOver,
    Discarded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidTransition {
    pub from: SegmentFileState,
    pub operation: &'static str,
}

/// 録画か録音の 1 つの区切りを書くファイル。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentFile {
    segment_id: String,
    kind: SegmentKind,
    monitor_number: Option<u32>,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    state: SegmentFileState,
}

impl SegmentFile {
    pub fn open(
        segment_id: String,
        kind: SegmentKind,
        monitor_number: Option<u32>,
        started_at: DateTime<Utc>,
    ) -> Self {
        Self {
            segment_id,
            kind,
            monitor_number,
            started_at,
            ended_at: None,
            state: SegmentFileState::Writing,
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

    pub fn ended_at(&self) -> Option<DateTime<Utc>> {
        self.ended_at
    }

    pub fn state(&self) -> SegmentFileState {
        self.state
    }

    /// 書き終えて閉じる。前回の終了で閉じられなかったファイルを復旧するときも使う。
    pub fn close(&mut self, ended_at: DateTime<Utc>) -> Result<(), InvalidTransition> {
        self.require(SegmentFileState::Writing, "close")?;
        self.ended_at = Some(ended_at);
        self.state = SegmentFileState::Closed;
        Ok(())
    }

    pub fn hand_over(&mut self) -> Result<(), InvalidTransition> {
        self.require(SegmentFileState::Closed, "hand_over")?;
        self.state = SegmentFileState::HandedOver;
        Ok(())
    }

    pub fn discard(&mut self) -> Result<(), InvalidTransition> {
        // 閉じた後でも、渡す前にファイルが無くなったら破棄する
        if self.state != SegmentFileState::Closed {
            self.require(SegmentFileState::Writing, "discard")?;
        }
        self.state = SegmentFileState::Discarded;
        Ok(())
    }

    /// 送信と保管に渡す形。閉じたファイルだけを渡せる（INV-0107-CLOSED-ONLY）。
    pub fn to_recorded(&self, path: PathBuf) -> Option<RecordedSegment> {
        if self.state != SegmentFileState::Closed {
            return None;
        }
        Some(RecordedSegment {
            segment_id: self.segment_id.clone(),
            kind: self.kind,
            monitor_number: self.monitor_number,
            started_at: self.started_at,
            ended_at: self.ended_at?,
            path,
        })
    }

    fn require(&self, expected: SegmentFileState, operation: &'static str) -> Result<(), InvalidTransition> {
        if self.state == expected {
            Ok(())
        } else {
            Err(InvalidTransition { from: self.state, operation })
        }
    }
}
