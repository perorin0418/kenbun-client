use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// 何を記録したものか。1 つのファイルには 1 つだけを入れる（INV-0105-ONE-SOURCE）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentKind {
    ScreenVideo,
    SystemAudio,
    MicrophoneAudio,
}

impl SegmentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ScreenVideo => "screen_video",
            Self::SystemAudio => "system_audio",
            Self::MicrophoneAudio => "microphone_audio",
        }
    }
}

/// 書き終えて閉じた、録画か録音の 1 つの区切り。送信と保管に渡す。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedSegment {
    /// 渡し直しても同じ値になる。受け取る側が重複を除くために使う
    pub segment_id: String,
    pub kind: SegmentKind,
    pub monitor_number: Option<u32>,
    /// ミリ秒まで。それより細かい値は切り捨てる
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub path: PathBuf,
}
