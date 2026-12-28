use chrono::{DateTime, Duration, Utc};

use super::carried_values::{RecordedSegment, SegmentKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    Ready,
    Playing,
    Paused,
    Closed,
}

/// 再生の位置と速さ。位置は、記録したときの日時で持つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playback {
    state: PlaybackState,
    opened_at: DateTime<Utc>,
    /// この経過時間のときに、この日時を再生していた
    anchor: (i64, DateTime<Utc>),
    speed: i32,
}

impl Playback {
    pub const SPEEDS: [i32; 4] = [1, 2, 4, 8];

    pub fn new(at: DateTime<Utc>) -> Self {
        Self { state: PlaybackState::Ready, opened_at: at, anchor: (0, at), speed: 1 }
    }

    pub fn state(&self) -> PlaybackState {
        self.state
    }

    pub fn speed(&self) -> i32 {
        self.speed
    }

    pub fn position(&self, elapsed_ms: i64) -> DateTime<Utc> {
        let (since, at) = self.anchor;
        if self.state == PlaybackState::Playing {
            at + Duration::milliseconds((elapsed_ms - since) * i64::from(self.speed))
        } else {
            at
        }
    }

    pub fn play(&mut self, elapsed_ms: i64) {
        if matches!(self.state, PlaybackState::Ready | PlaybackState::Paused) {
            self.anchor.0 = elapsed_ms;
            self.state = PlaybackState::Playing;
        }
    }

    pub fn pause(&mut self, elapsed_ms: i64) {
        if self.state == PlaybackState::Playing {
            self.anchor = (elapsed_ms, self.position(elapsed_ms));
            self.state = PlaybackState::Paused;
        }
    }

    pub fn seek(&mut self, at: DateTime<Utc>, elapsed_ms: i64) {
        if self.state != PlaybackState::Closed {
            self.anchor = (elapsed_ms, at);
        }
    }

    pub fn set_speed(&mut self, speed: i32, elapsed_ms: i64) {
        if Self::SPEEDS.contains(&speed) {
            self.anchor = (elapsed_ms, self.position(elapsed_ms));
            self.speed = speed;
        }
    }

    /// 最後まで再生した。もう一度再生すると、始めに開いた日時に戻る
    pub fn finish(&mut self) {
        if self.state == PlaybackState::Playing {
            self.state = PlaybackState::Ready;
            self.anchor.1 = self.opened_at;
        }
    }

    pub fn close(&mut self) {
        self.state = PlaybackState::Closed;
    }
}

/// その日時を含む区切り。重なっていれば、後から始まったほうを使う
pub fn segment_at(
    segments: &[RecordedSegment],
    kind: SegmentKind,
    monitor: Option<u32>,
    at: DateTime<Utc>,
) -> Option<&RecordedSegment> {
    segments
        .iter()
        .filter(|s| s.kind == kind && s.monitor_number == monitor && s.started_at <= at && at < s.ended_at)
        .max_by_key(|s| s.started_at)
}

/// いちばん近い、記録のある日時
pub fn nearest(segments: &[RecordedSegment], at: DateTime<Utc>) -> Option<DateTime<Utc>> {
    segments
        .iter()
        .map(|s| if at < s.started_at { s.started_at } else { at.min(s.ended_at - Duration::milliseconds(1)) })
        .min_by_key(|t| (*t - at).abs())
}
