use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};

use crate::retrospect::domain::carried_values::{RecordedSegment, SegmentKind};
use crate::retrospect::domain::playback::{Playback, PlaybackState, nearest, segment_at};
use crate::retrospect::domain::ports::{AudioPlayer, RecordingLibrary, SoundState, WallClock};

const AUDIO: [SegmentKind; 2] = [SegmentKind::SystemAudio, SegmentKind::MicrophoneAudio];
/// 音の位置がこれより離れたら、合わせ直す
const MAX_DRIFT_MS: i64 = 500;
/// これより離れたら、間隔を待たずに合わせ直す。1 秒を超えないようにする（INV-0408-SYNC）
const URGENT_DRIFT_MS: i64 = 800;
/// 合わせ直しても機器の都合でまたずれるときに、音が途切れ続けないようにする間隔
const RESYNC_INTERVAL_MS: i64 = 10_000;
/// 準備にこれより長くかかったら、鳴らせないとみなして、画面だけを進める
const PREPARE_LIMIT_MS: i64 = 3_000;
/// 鳴らせなかった音を、やり直す間隔
const SOUND_RETRY_MS: i64 = 5_000;
/// これより短い途切れは、区切りの境目とみなして示さない
const SHORTEST_GAP_MS: i64 = 1_000;
/// 作業の始まりから記録の始まりまでがこれより短ければ、示さない。時刻は分までしか示さないため
const SHORTEST_LATE_START_MS: i64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoRecording {
    /// いちばん近い記録の日時。記録が 1 件も無ければ None
    pub nearest: Option<DateTime<Utc>>,
}

/// 画面に示す画像。画面のファイルと、その中の位置
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub segment: RecordedSegment,
    pub offset_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerView {
    pub state: PlaybackState,
    pub position: DateTime<Utc>,
    pub speed: i32,
    pub picture: Option<Picture>,
    pub monitors: Vec<u32>,
    pub monitor: u32,
    /// この日時に無い記録
    pub missing: Vec<SegmentKind>,
    /// 録音はあるのに、機器の都合で鳴らせない音
    pub failed: Vec<SegmentKind>,
    /// 直前に進んだ、記録の無い時間（分。1 分に満たなければ 1）
    pub skipped_minutes: Option<i64>,
}

/// 作業から再生を始める位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayStart {
    pub at: DateTime<Utc>,
    /// 作業の始まりの記録が無いときの、作業の始まりの日時。ここから `at` までの記録は無い
    pub missing_from: Option<DateTime<Utc>>,
}

/// その時間の中で、記録が残っているいちばん早い日時から始める。
pub fn first_recording(segments: &[RecordedSegment], from: DateTime<Utc>, to: DateTime<Utc>) -> Option<PlayStart> {
    let at = segments.iter().filter(|s| s.ended_at > from && s.started_at < to).map(|s| s.started_at.max(from)).min()?;
    let is_late = (at - from).num_milliseconds() >= SHORTEST_LATE_START_MS;
    Some(PlayStart { at, missing_from: is_late.then_some(from) })
}

/// いちばん新しい記録の始まり。「録画を見る」で開く位置にする
pub fn latest_recording(segments: &[RecordedSegment]) -> Option<DateTime<Utc>> {
    segments.iter().max_by_key(|s| s.ended_at).map(|s| s.started_at)
}

/// 録画と録音を同時に再生する。閉じるときに、借りたものを必ず返す。
pub struct PlayerService {
    library: Arc<dyn RecordingLibrary>,
    audio: Box<dyn AudioPlayer>,
    clock: Arc<dyn WallClock>,
    playback: Playback,
    segments: Vec<RecordedSegment>,
    borrowed: BTreeSet<String>,
    /// 音ごとに、鳴らしている区切りの ID。鳴らせなかったものも含む
    sounding: [Option<String>; 2],
    /// 音ごとに、準備を始めた時点
    prepared_at: [i64; 2],
    /// 音ごとに、その区切りの最初の準備か。やり直しの間は、画面を止めない
    is_first: [bool; 2],
    /// 音の準備を待つ間、止めておく位置
    held: Option<DateTime<Utc>>,
    muted: [bool; 2],
    monitor: u32,
    skipped_minutes: Option<i64>,
}

impl PlayerService {
    pub fn open(
        library: Arc<dyn RecordingLibrary>,
        audio: Box<dyn AudioPlayer>,
        clock: Arc<dyn WallClock>,
        at: DateTime<Utc>,
    ) -> Result<Self, NoRecording> {
        let segments = library.segments();
        if !segments.iter().any(|s| s.started_at <= at && at < s.ended_at) {
            return Err(NoRecording { nearest: nearest(&segments, at) });
        }
        let mut player = Self {
            library,
            audio,
            clock,
            playback: Playback::new(at),
            segments,
            borrowed: BTreeSet::new(),
            sounding: [None, None],
            prepared_at: [0; 2],
            is_first: [false; 2],
            held: None,
            muted: [false; 2],
            monitor: 1,
            skipped_minutes: None,
        };
        player.keep_borrowed(at);
        player.choose_monitor(at);
        Ok(player)
    }

    pub fn play(&mut self) {
        self.playback.play(self.clock.elapsed_ms());
        self.tick();
    }

    pub fn pause(&mut self) {
        self.follow_audio();
        self.playback.pause(self.clock.elapsed_ms());
        self.silence();
    }

    /// 記録の無い日時なら、動かずに、いちばん近い日時を返す
    pub fn seek(&mut self, at: DateTime<Utc>) -> Result<(), NoRecording> {
        self.segments = self.library.segments();
        if !self.has_any(at) {
            return Err(NoRecording { nearest: nearest(&self.segments, at) });
        }
        self.move_to(at);
        self.skipped_minutes = None;
        self.tick();
        Ok(())
    }

    pub fn set_speed(&mut self, speed: i32) {
        self.follow_audio();
        self.playback.set_speed(speed, self.clock.elapsed_ms());
        self.silence();
        self.tick();
    }

    pub fn select_monitor(&mut self, monitor: u32) {
        self.monitor = monitor;
    }

    pub fn is_muted(&self, kind: SegmentKind) -> bool {
        AUDIO.iter().position(|k| *k == kind).is_some_and(|i| self.muted[i])
    }

    pub fn set_muted(&mut self, kind: SegmentKind, muted: bool) {
        if let Some(index) = AUDIO.iter().position(|k| *k == kind) {
            self.muted[index] = muted;
            self.audio.set_muted(kind, muted);
        }
    }

    /// 開いている間、短い間隔で呼ぶ。
    pub fn tick(&mut self) {
        self.follow_audio();
        let mut at = self.position();
        if self.playback.state() == PlaybackState::Playing && !self.has_any(at) {
            self.segments = self.library.segments();
            let next = self.segments.iter().map(|s| s.started_at).filter(|t| *t > at).min();
            match next {
                _ if self.has_any(at) => {}
                Some(next) => {
                    let gap = self.gap_before(next);
                    self.move_to(next);
                    self.skipped_minutes =
                        (gap.num_milliseconds() >= SHORTEST_GAP_MS).then(|| gap.num_minutes().max(1));
                    at = next;
                }
                None => {
                    self.playback.finish();
                    self.silence();
                    at = self.position();
                }
            }
        }
        self.keep_borrowed(at);
        self.choose_monitor(at);
        if self.playback.state() == PlaybackState::Playing && self.playback.speed() == 1 {
            self.sound(at);
        }
    }

    pub fn view(&self) -> PlayerView {
        let at = self.position();
        let screen = segment_at(&self.segments, SegmentKind::ScreenVideo, Some(self.monitor), at);
        let mut missing: Vec<_> =
            AUDIO.into_iter().filter(|k| segment_at(&self.segments, *k, None, at).is_none()).collect();
        if screen.is_none() {
            missing.insert(0, SegmentKind::ScreenVideo);
        }
        PlayerView {
            state: self.playback.state(),
            position: at,
            speed: self.playback.speed(),
            picture: screen.map(|s| Picture { segment: s.clone(), offset_ms: (at - s.started_at).num_milliseconds() }),
            monitors: self.monitors(at),
            monitor: self.monitor,
            missing,
            failed: AUDIO.into_iter().enumerate().filter(|(i, k)| self.is_failed(*i, *k)).map(|(_, k)| k).collect(),
            skipped_minutes: self.skipped_minutes,
        }
    }

    pub fn close(&mut self) {
        self.silence();
        self.playback.close();
        for id in std::mem::take(&mut self.borrowed) {
            self.library.give_back(&id);
        }
    }

    fn position(&self) -> DateTime<Utc> {
        self.playback.position(self.clock.elapsed_ms())
    }

    fn has_any(&self, at: DateTime<Utc>) -> bool {
        self.segments.iter().any(|s| s.started_at <= at && at < s.ended_at)
    }

    /// `next` の前に、記録が無い時間
    fn gap_before(&self, next: DateTime<Utc>) -> Duration {
        let last = self.segments.iter().map(|s| s.ended_at).filter(|t| *t <= next).max();
        last.map_or(Duration::zero(), |last| next - last)
    }

    fn move_to(&mut self, at: DateTime<Utc>) {
        self.playback.seek(at, self.clock.elapsed_ms());
        self.silence();
    }

    fn silence(&mut self) {
        self.held = None;
        for (index, kind) in AUDIO.into_iter().enumerate() {
            if self.sounding[index].take().is_some() {
                self.audio.stop(kind);
            }
        }
    }

    /// 音の位置を基準にして、画面の位置を合わせる（INV-0408-SYNC）。
    fn follow_audio(&mut self) {
        if self.playback.state() != PlaybackState::Playing {
            return;
        }
        if let Some(at) = self.held {
            self.playback.seek(at, self.clock.elapsed_ms());
            return;
        }
        for (index, kind) in AUDIO.into_iter().enumerate() {
            let Some(at) = self.audio_position(index, kind) else { continue };
            self.playback.seek(at, self.clock.elapsed_ms());
            return;
        }
    }

    fn audio_position(&self, index: usize, kind: SegmentKind) -> Option<DateTime<Utc>> {
        let id = self.sounding[index].as_ref()?;
        let segment = self.segments.iter().find(|s| s.segment_id == *id)?;
        let SoundState::Playing(position) = self.audio.state(kind) else { return None };
        Some(segment.started_at + Duration::milliseconds(position))
    }

    fn is_failed(&self, index: usize, kind: SegmentKind) -> bool {
        self.sounding[index].is_some()
            && match self.audio.state(kind) {
                SoundState::Failed => true,
                SoundState::Preparing => self.clock.elapsed_ms() - self.prepared_at[index] >= PREPARE_LIMIT_MS,
                _ => false,
            }
    }

    fn sound(&mut self, at: DateTime<Utc>) {
        let now = self.clock.elapsed_ms();
        for (index, kind) in AUDIO.into_iter().enumerate() {
            let Some(segment) = segment_at(&self.segments, kind, None, at).cloned() else {
                if self.sounding[index].take().is_some() {
                    self.audio.stop(kind);
                }
                continue;
            };
            let waited = now - self.prepared_at[index];
            let limit = if waited >= RESYNC_INTERVAL_MS { MAX_DRIFT_MS } else { URGENT_DRIFT_MS };
            let drifted = self
                .audio_position(index, kind)
                .is_some_and(|heard| (heard - at).num_milliseconds().abs() > limit);
            let is_new = self.sounding[index].as_ref() != Some(&segment.segment_id);
            // 準備が続いている間は待つ。やり直すと、準備の遅い機器では、いつまでも鳴らない
            let retries = waited >= SOUND_RETRY_MS && self.audio.state(kind) == SoundState::Failed;
            if is_new || drifted || retries {
                self.audio.stop(kind);
                self.audio.prepare(&segment);
                self.audio.set_muted(kind, self.muted[index]);
                self.sounding[index] = Some(segment.segment_id);
                self.prepared_at[index] = now;
                self.is_first[index] = is_new;
            }
        }
        self.begin_sounds(at);
    }

    /// 準備の済んだ音を鳴らす。2 つの音がずれないように、両方の準備が済むまで、画面も止めて待つ。
    fn begin_sounds(&mut self, at: DateTime<Utc>) {
        let states = AUDIO.map(|kind| self.audio.state(kind));
        let is_preparing = (0..2).any(|i| {
            self.sounding[i].is_some()
                && self.is_first[i]
                && states[i] == SoundState::Preparing
                && !self.is_failed(i, AUDIO[i])
        });
        let is_heard = states.iter().any(|s| matches!(s, SoundState::Playing(_)));
        self.held = (is_preparing && !is_heard).then_some(at);
        if self.held.is_some() {
            return;
        }
        for (index, kind) in AUDIO.into_iter().enumerate() {
            let Some(id) = self.sounding[index].as_ref().filter(|_| states[index] == SoundState::Ready) else { continue };
            if let Some(segment) = self.segments.iter().find(|s| s.segment_id == *id) {
                self.audio.play(kind, (at - segment.started_at).num_milliseconds());
            }
        }
    }

    /// いま使う区切りだけを借り、使い終わったものを返す。
    fn keep_borrowed(&mut self, at: DateTime<Utc>) {
        if self.playback.state() == PlaybackState::Closed {
            return;
        }
        let needed: BTreeSet<String> = self
            .segments
            .iter()
            .filter(|s| s.started_at <= at && at < s.ended_at)
            .map(|s| s.segment_id.clone())
            .collect();
        for id in self.borrowed.difference(&needed) {
            self.library.give_back(id);
        }
        let mut gone = BTreeSet::new();
        for id in needed.difference(&self.borrowed) {
            if !self.library.borrow(id) {
                gone.insert(id.clone());
            }
        }
        self.segments.retain(|s| !gone.contains(&s.segment_id));
        self.borrowed = needed.difference(&gone).cloned().collect();
    }

    fn monitors(&self, at: DateTime<Utc>) -> Vec<u32> {
        let found: BTreeSet<u32> = self
            .segments
            .iter()
            .filter(|s| s.started_at <= at && at < s.ended_at)
            .filter_map(|s| s.monitor_number)
            .collect();
        found.into_iter().collect()
    }

    /// 選んでいるモニターの録画が無ければ、ある中でいちばん小さい番号にする
    fn choose_monitor(&mut self, at: DateTime<Utc>) {
        let monitors = self.monitors(at);
        if let Some(first) = monitors.first().filter(|_| !monitors.contains(&self.monitor)) {
            self.monitor = *first;
        }
    }
}

impl Drop for PlayerService {
    fn drop(&mut self) {
        self.close();
    }
}
