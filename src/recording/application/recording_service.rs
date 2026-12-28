use chrono::{DateTime, Utc};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use uuid::Uuid;

use super::notice_limiter::NoticeLimiter;
use super::source_track::{OpenSegment, Source};
use crate::recording::domain::capture_source::{CaptureFailure, CaptureSource};
use crate::recording::domain::ports::{
    CaptureDevices, CaptureError, Clock, MonitorDevice, RecorderSettings, RecordingNotice, RecordingNotifier,
    Recovery, SegmentReceiver, SegmentStore,
};
use crate::recording::domain::recorded_segment::SegmentKind;
use crate::recording::domain::recorder::{Recorder, Transition};
use crate::recording::domain::recording_state::{RecordingState, StopReason};
use crate::recording::domain::segment_file::{SegmentFile, SegmentFileState};
use crate::recording::domain::storage_level::StorageLevel;

/// 渡すことと、一時停止の保存に失敗したときに、やり直す間隔
const RETRY_INTERVAL_MS: i64 = 10_000;
/// 前の `tick` からこの長さより空いたら、通知の無いスリープとみなし、その間を記録に含めない
const STALL_MS: i64 = 60_000;
/// 音のデータは少し遅れて届く。区切りの時点を過ぎてから、この時間だけ待って閉じる
const AUDIO_SETTLE_MS: i64 = 300;

/// 記録が使う外の機能。
#[derive(Clone)]
pub struct RecordingPorts {
    pub clock: Arc<dyn Clock>,
    pub devices: Arc<dyn CaptureDevices>,
    pub store: Arc<dyn SegmentStore>,
    pub receiver: Arc<dyn SegmentReceiver>,
    pub settings: Arc<dyn RecorderSettings>,
    pub notifier: Arc<dyn RecordingNotifier>,
}

/// 起動した時点の PC の状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartupConditions {
    /// 調べられなければ None
    pub screen_locked: Option<bool>,
    /// アンインストールのために起動した。書きかけのファイルを閉じるだけで、記録は始めない
    pub preparing_upkeep: bool,
    pub storage: StorageLevel,
}

/// マイクがこの長さだけ続けて無ければ、無いと通知する
const MICROPHONE_MISSING_MS: i64 = 5_000;

/// 閉じたが、送信と保管に渡し終えていない録画と録音の件数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NotHandedOver {
    pub videos: usize,
    pub audios: usize,
}

/// 記録したい機器。`signature` が変わったら、そこで区切って開き直す。
#[derive(Debug, Clone)]
struct Wanted {
    key: CaptureSource,
    /// 機器を調べられなかったときは None
    signature: Option<String>,
    /// 機器を調べられなかった理由
    error: Option<String>,
    monitor: Option<(MonitorDevice, u32)>,
}

impl Wanted {
    fn audio(key: CaptureSource, id: Option<String>, error: Option<String>) -> Option<Self> {
        (id.is_some() || error.is_some()).then_some(Self { key, signature: id, error, monitor: None })
    }

    /// 調べられなかったときは、今の機器のままとみなす
    fn is_same(&self, key: &CaptureSource, signature: Option<&str>) -> bool {
        self.key == *key && (self.signature.is_none() || self.signature.as_deref() == signature)
    }

    fn name(&self) -> String {
        match (&self.key, &self.monitor) {
            (CaptureSource::Screen(_), Some((_, number))) => format!("モニター {number}"),
            (CaptureSource::Screen(_), None) => "画面".into(),
            (CaptureSource::Speaker, _) => "PC の音".into(),
            (CaptureSource::Microphone, _) => "マイクの音".into(),
        }
    }

    fn kind(&self) -> SegmentKind {
        match self.key {
            CaptureSource::Screen(_) => SegmentKind::ScreenVideo,
            CaptureSource::Speaker => SegmentKind::SystemAudio,
            CaptureSource::Microphone => SegmentKind::MicrophoneAudio,
        }
    }
}

struct Track {
    wanted: Wanted,
    source: Source,
    segment: OpenSegment,
}

/// 記録の開始・停止・区切り・復旧を進める。`tick` を短い間隔で呼び出す。
pub struct RecordingService {
    ports: RecordingPorts,
    recorder: Recorder,
    tracks: BTreeMap<CaptureSource, Track>,
    /// 閉じたが、まだ渡し終えていないファイル
    pending: Vec<SegmentFile>,
    /// 書きかけのまま、今は調べられないファイル
    unrecovered: Vec<SegmentFile>,
    limiter: NoticeLimiter,
    storage_notice_due: bool,
    /// マイクが無いと分かった時点と、通知したか
    microphone_missing: Option<(i64, bool)>,
    /// 記録している間の、前の `tick` の時点
    last_tick: Option<i64>,
    next_hand_over: i64,
    /// まだ保存できていない一時停止の状態と、やり直す時点
    unsaved_pause: Option<(bool, i64)>,
    ended: bool,
}

impl RecordingService {
    /// 前回の書きかけを復旧し、停止の理由を調べ終えてから、記録を始めるかを決める。
    pub fn start(ports: RecordingPorts, conditions: StartupConditions) -> Self {
        let mut reasons = BTreeSet::new();
        if ports.settings.paused() {
            reasons.insert(StopReason::PausedByUser);
        }
        // 分からない間は、ロック中の画面を記録しないほうを優先する（POL-0104-STARTUP）
        if conditions.screen_locked.unwrap_or(true) {
            reasons.insert(StopReason::ScreenLocked);
        }
        if conditions.preparing_upkeep {
            reasons.insert(StopReason::PreparingUpkeep);
        }
        if conditions.storage == StorageLevel::Stop {
            reasons.insert(StopReason::StorageShortage);
        }
        let recorder = Recorder::at_startup(reasons, ports.clock.wall_ms(), ports.clock.elapsed_ms());
        let mut service = Self {
            ports,
            recorder,
            tracks: BTreeMap::new(),
            pending: Vec::new(),
            unrecovered: Vec::new(),
            limiter: NoticeLimiter::default(),
            storage_notice_due: conditions.storage == StorageLevel::Stop,
            microphone_missing: None,
            last_tick: None,
            next_hand_over: 0,
            unsaved_pause: None,
            ended: false,
        };
        service.recover_unfinished();
        service.hand_over_pending();
        // 復旧に時間が掛かることがあるので、日時の基準は、記録を始める直前に決める
        if service.recorder.is_recording() {
            let (wall, elapsed) = (service.ports.clock.wall_ms(), service.ports.clock.elapsed_ms());
            service.recorder.rebase(wall, elapsed);
        }
        service.tick();
        service
    }

    pub fn tick(&mut self) {
        if self.ended {
            return;
        }
        let now = self.ports.clock.elapsed_ms();
        if self.recorder.is_recording() {
            self.skip_stall(now);
            self.follow_clock(now);
            self.follow_devices(now);
            self.advance_tracks(now);
            self.cut_if_due(now);
            self.recorder.forget_recovered(now);
            self.retry_failing(now);
        }
        self.notify_storage_stop(now);
        if let Some((paused, _)) = self.unsaved_pause.filter(|(_, at)| *at <= now) {
            self.save_pause(paused);
        }
        if now >= self.next_hand_over {
            self.hand_over_pending();
        }
    }

    pub fn state(&self) -> RecordingState {
        RecordingState {
            stop_reasons: self.recorder.reasons().clone(),
            failing: self
                .recorder
                .failures()
                .values()
                .filter(|f| !f.is_resumed())
                .map(|f| f.name().to_string())
                .collect(),
            active: self.tracks.len(),
        }
    }

    pub fn pause(&mut self) {
        self.save_pause(true);
        self.add_reason(StopReason::PausedByUser);
    }

    pub fn resume(&mut self) {
        self.save_pause(false);
        self.remove_reason(StopReason::PausedByUser);
    }

    /// 保存できないと次の起動で記録が始まってしまうので、できるまでやり直す（INV-0102）。
    fn save_pause(&mut self, paused: bool) {
        self.unsaved_pause = self.ports.settings.set_paused(paused).err().map(|e| {
            self.ports.notifier.log(&format!("一時停止の状態を保存できませんでした。{e}"));
            (paused, self.ports.clock.elapsed_ms() + RETRY_INTERVAL_MS)
        });
    }

    pub fn toggle_pause(&mut self) {
        if self.recorder.reasons().contains(&StopReason::PausedByUser) { self.resume() } else { self.pause() }
    }

    pub fn screen_locked(&mut self) {
        self.add_reason(StopReason::ScreenLocked);
    }

    pub fn screen_unlocked(&mut self) {
        self.remove_reason(StopReason::ScreenLocked);
    }

    pub fn suspending(&mut self) {
        self.add_reason(StopReason::Sleeping);
    }

    pub fn resumed_from_sleep(&mut self) {
        self.remove_reason(StopReason::Sleeping);
    }

    pub fn storage_changed(&mut self, level: StorageLevel) {
        let short = self.recorder.reasons().contains(&StopReason::StorageShortage);
        if level == StorageLevel::Stop && !short {
            self.add_reason(StopReason::StorageShortage);
            self.storage_notice_due = true;
            self.notify_storage_stop(self.ports.clock.elapsed_ms());
        } else if level != StorageLevel::Stop && short {
            self.storage_notice_due = false;
            if self.remove_reason(StopReason::StorageShortage) == Transition::Started
                && self.limiter.allow("storage_resumed", self.ports.clock.elapsed_ms())
            {
                self.ports.notifier.notify(RecordingNotice::ResumedByStorage);
            }
        }
    }

    /// 更新・アンインストール・鍵の切り替えの準備を始める。`is_prepared` が真になるまで待つ。
    pub fn prepare(&mut self, reason: StopReason) {
        self.add_reason(reason);
    }

    /// 書きかけのファイルも、渡し終えていないファイルも無い。
    pub fn is_prepared(&self) -> bool {
        !self.recorder.is_recording() && self.tracks.is_empty() && self.left().next().is_none()
    }

    pub fn not_handed_over(&self) -> NotHandedOver {
        let videos = self.left().filter(|f| f.kind() == SegmentKind::ScreenVideo).count();
        NotHandedOver { videos, audios: self.left().count() - videos }
    }

    fn left(&self) -> impl Iterator<Item = &SegmentFile> {
        self.pending.iter().chain(&self.unrecovered)
    }

    pub fn cancel_preparation(&mut self, reason: StopReason) {
        self.remove_reason(reason);
    }

    /// サインアウト・シャットダウン・終了のとき。
    pub fn end_session(&mut self) {
        self.close_now();
        self.hand_over_pending();
        self.ended = true;
    }

    fn add_reason(&mut self, reason: StopReason) {
        // 停止すると基準が無くなるので、先に閉じる
        self.close_now();
        self.recorder.add_reason(reason);
        self.hand_over_pending();
    }

    fn remove_reason(&mut self, reason: StopReason) -> Transition {
        let (wall, elapsed) = (self.ports.clock.wall_ms(), self.ports.clock.elapsed_ms());
        let transition = self.recorder.remove_reason(reason, wall, elapsed);
        if transition == Transition::Started {
            self.tick();
        }
        transition
    }

    /// 今の時点で、すべてのファイルを閉じる。
    fn close_now(&mut self) {
        let now = self.ports.clock.elapsed_ms();
        // 通知の無いスリープから戻った直後なら、眠る前の時点で閉じる
        let end = self.last_tick.take().filter(|last| now - last > STALL_MS).unwrap_or(now);
        self.cut_until(end);
        self.close_all(end);
        self.recount_missing_microphone();
    }

    fn skip_stall(&mut self, now: i64) {
        if let Some(last) = self.last_tick.filter(|last| now - last > STALL_MS) {
            self.cut_until(last);
            self.close_all(last);
            self.recount_missing_microphone();
            self.recorder.rebase(self.ports.clock.wall_ms(), now);
        }
        self.last_tick = Some(now);
    }

    /// 閉じる前に、過ぎている区切りを先に処理する。1 つのファイルを 10 分より長くしないため。
    fn cut_until(&mut self, end: i64) {
        while let Some(cut) = self.recorder.due_cut(end) {
            self.cut_at(cut);
        }
    }

    /// `cut` で区切る。`cut` より後に始めた記録は、もう次の区切りに入っているので閉じない。
    fn cut_at(&mut self, cut: i64) {
        let (before, after) =
            std::mem::take(&mut self.tracks).into_iter().partition(|(_, t)| t.segment.started_ms < cut);
        self.tracks = before;
        let sources = self.close_segments(cut);
        self.tracks = after;
        self.reopen(sources, cut);
    }

    fn follow_clock(&mut self, now: i64) {
        let wall = self.ports.clock.wall_ms();
        if self.recorder.clock_changed(wall, now) {
            self.cut_until(now);
            let tracks = self.close_segments(now);
            self.recorder.rebase(wall, now);
            self.reopen(tracks, now);
        }
    }

    fn cut_if_due(&mut self, now: i64) {
        while let Some(cut) = self.recorder.due_cut(now - AUDIO_SETTLE_MS) {
            self.cut_at(cut);
            self.advance_tracks(now);
        }
    }

    fn advance_tracks(&mut self, now: i64) {
        let cut = self.recorder.next_cut();
        let keys: Vec<CaptureSource> = self.tracks.keys().cloned().collect();
        for key in keys {
            let Some(track) = self.tracks.get_mut(&key) else { continue };
            if let Err(failure) = track.source.advance(&mut track.segment, now, cut) {
                let reason = format!("{}：{}", track.wanted.name(), failure.reason);
                self.ports.notifier.log(&reason);
                if let Some(track) = self.tracks.remove(&key) {
                    let (wanted, _) = self.close_track(track, failure.ended_ms);
                    self.mark_failing(&wanted, now);
                }
            }
        }
    }

    fn wanted(&mut self) -> Vec<Wanted> {
        let list = self.ports.devices.list();
        let mut out: Vec<Wanted> = Vec::new();
        for m in list.monitors {
            let key = CaptureSource::Screen(m.id.clone());
            out.push(match self.ports.settings.monitor_number(&m.id) {
                Ok(number) => Wanted {
                    key,
                    // 同じモニターでも、つなぎ直して名前が変わったら開き直す
                    signature: Some(format!("{} {}x{}", m.name, m.width, m.height)),
                    error: None,
                    monitor: Some((m, number)),
                },
                Err(e) => Wanted { key, signature: None, error: Some(e), monitor: None },
            });
        }
        if let Some(e) = list.monitors_error {
            self.keep_unknown_screens(&mut out, &e);
        }
        out.extend(Wanted::audio(CaptureSource::Speaker, list.speaker, list.speaker_error));
        if list.microphone.is_some() {
            self.microphone_missing = None;
        } else if list.microphone_error.is_some() {
            self.recount_missing_microphone();
        } else {
            self.notify_missing_microphone();
        }
        out.extend(Wanted::audio(CaptureSource::Microphone, list.microphone, list.microphone_error));
        out
    }

    /// マイクが無い状態がしばらく続いたら、無くなるたびに 1 回だけ通知する。機器の切り替わりの途中では通知しない。
    fn notify_missing_microphone(&mut self) {
        let now = self.ports.clock.elapsed_ms();
        let (since, notified) = *self.microphone_missing.get_or_insert((now, false));
        if !notified && now - since >= MICROPHONE_MISSING_MS {
            self.microphone_missing = Some((since, true));
            self.ports.notifier.notify(RecordingNotice::MicrophoneMissing);
        }
    }

    /// 調べていない間は、マイクが無い時間に数えない。通知した後なら、同じことをもう一度通知しない。
    fn recount_missing_microphone(&mut self) {
        self.microphone_missing = self.microphone_missing.filter(|(_, notified)| *notified);
    }

    /// モニターを調べられなかったときは、今の記録と失敗を、外されたとはみなさずに続ける。
    fn keep_unknown_screens(&self, wanted: &mut Vec<Wanted>, error: &str) {
        let known = self.tracks.keys().chain(self.recorder.failures().keys());
        let mut keys: BTreeSet<CaptureSource> =
            known.filter(|k| matches!(k, CaptureSource::Screen(_))).cloned().collect();
        keys.retain(|key| !wanted.iter().any(|w| w.key == *key));
        if keys.is_empty() && wanted.is_empty() {
            // どのモニターか分からなくても、記録できていないことは示す
            keys.insert(CaptureSource::Screen(String::new()));
        }
        wanted.extend(keys.into_iter().map(|key| Wanted {
            monitor: self.tracks.get(&key).and_then(|t| t.wanted.monitor.clone()),
            key,
            signature: None,
            error: Some(error.into()),
        }));
    }

    /// 変わった機器の記録だけを区切り、新しい構成で続ける（POL-0102-RECONFIGURE）。
    fn follow_devices(&mut self, now: i64) {
        let wanted = self.wanted();
        let changed: Vec<CaptureSource> = self
            .tracks
            .iter()
            .filter(|(key, track)| {
                !wanted.iter().any(|w| w.is_same(key, track.wanted.signature.as_deref()))
            })
            .map(|(key, _)| key.clone())
            .collect();
        if !changed.is_empty() {
            self.cut_until(now);
        }
        for key in changed {
            if let Some(track) = self.tracks.remove(&key) {
                self.close_track(track, now);
            }
        }
        let gone: Vec<CaptureSource> = self
            .recorder
            .failures()
            .iter()
            .filter(|(key, failure)| !wanted.iter().any(|w| w.is_same(key, failure.device())))
            .map(|(key, _)| key.clone())
            .collect();
        // 別の機器に変わったら、やり直す時点を待たずに開く
        for key in gone {
            self.recorder.capture_recovered(&key);
        }
        for w in wanted {
            if !self.tracks.contains_key(&w.key)
                && !self.recorder.failures().contains_key(&w.key)
                && let Err(e) = self.open_track(&w, now)
            {
                self.ports.notifier.log(&format!("{}を記録できません。{}", w.name(), e.0));
                self.mark_failing(&w, now);
            }
        }
    }

    fn retry_failing(&mut self, now: i64) {
        let due: Vec<CaptureSource> =
            self.recorder.failures().iter().filter(|(_, f)| f.is_retry_due(now)).map(|(k, _)| k.clone()).collect();
        if due.is_empty() {
            return;
        }
        for w in self.wanted() {
            if !due.contains(&w.key) {
                continue;
            }
            match self.open_track(&w, now) {
                Ok(()) => self.recorder.capture_resumed(&w.key, now),
                Err(e) => {
                    self.ports.notifier.log(&format!("{}を、やり直しても記録できません。{}", w.name(), e.0));
                    self.mark_failing(&w, now);
                }
            }
        }
    }

    /// 開けてもすぐに失敗することを繰り返すときも、続けて失敗した回数に数える（POL-0103-CAPTURE-FAILURE）。
    fn mark_failing(&mut self, wanted: &Wanted, now: i64) {
        if self.recorder.failures().contains_key(&wanted.key) {
            if let Some(name) = self.recorder.capture_failed_again(&wanted.key, now) {
                self.ports.notifier.notify(RecordingNotice::CaptureFailing { name });
            }
            return;
        }
        let failure = CaptureFailure::new(wanted.name(), wanted.signature.clone(), now);
        self.recorder.capture_failed(wanted.key.clone(), failure);
    }

    fn open_track(&mut self, wanted: &Wanted, now: i64) -> Result<(), CaptureError> {
        let Some(device) = &wanted.signature else {
            return Err(CaptureError(wanted.error.clone().unwrap_or_default()));
        };
        let source = match (&wanted.key, &wanted.monitor) {
            (CaptureSource::Screen(_), Some((monitor, _))) => {
                Source::screen(self.ports.devices.open_screen(monitor)?, now)?
            }
            (CaptureSource::Speaker, _) => Source::audio(self.ports.devices.open_speaker(device)?),
            (CaptureSource::Microphone, _) => {
                Source::audio(self.ports.devices.open_microphone(device)?)
            }
            (CaptureSource::Screen(_), None) => return Err(CaptureError("モニターがありません".into())),
        };
        self.begin(wanted.clone(), source, now)
    }

    fn begin(&mut self, wanted: Wanted, mut source: Source, start: i64) -> Result<(), CaptureError> {
        let base = self.recorder.base().ok_or_else(|| CaptureError("記録していません".into()))?;
        let file = SegmentFile::open(
            Uuid::new_v4().to_string(),
            wanted.kind(),
            wanted.monitor.as_ref().map(|(_, number)| *number),
            base.datetime_at(start),
        );
        let writer = self.ports.store.create(&file, source.format())?;
        source.begin_segment();
        let segment = OpenSegment { file, writer, started_ms: start };
        self.tracks.insert(wanted.key.clone(), Track { wanted, source, segment });
        Ok(())
    }

    fn reopen(&mut self, sources: Vec<(Wanted, Source)>, start: i64) {
        for (wanted, source) in sources {
            if let Err(e) = self.begin(wanted.clone(), source, start) {
                self.ports.notifier.log(&format!("{}の次のファイルを作れません。{}", wanted.name(), e.0));
                self.mark_failing(&wanted, start);
            }
        }
    }

    /// 取得を続けたまま、すべてのファイルを同時に閉じる。
    fn close_segments(&mut self, end: i64) -> Vec<(Wanted, Source)> {
        std::mem::take(&mut self.tracks)
            .into_values()
            .map(|track| self.close_track(track, end))
            .collect()
    }

    fn close_all(&mut self, end: i64) {
        self.close_segments(end);
    }

    fn close_track(&mut self, track: Track, end: i64) -> (Wanted, Source) {
        let Track { wanted, mut source, mut segment } = track;
        let duration = end - segment.started_ms;
        let filled = source.fill_to(&mut segment, end);
        let OpenSegment { mut file, writer, .. } = segment;
        let Some(base) = self.recorder.base().filter(|_| duration > 0) else {
            drop(writer);
            self.ports.store.remove(&file);
            return (wanted, source);
        };
        match filled.and_then(|()| writer.finish(duration)) {
            Ok(()) => self.settle(&mut file, Some(base.datetime_at(end))),
            Err(e) => {
                self.ports.notifier.log(&format!("{}：閉じられませんでした。{}", wanted.name(), e.0));
                self.recover(file);
            }
        }
        (wanted, source)
    }

    /// 閉じて渡す準備をする。再生できるところが無ければ破棄する。
    fn settle(&mut self, file: &mut SegmentFile, ended_at: Option<chrono::DateTime<chrono::Utc>>) {
        match ended_at {
            Some(ended_at) if file.close(ended_at).is_ok() => {
                if let Err(e) = self.ports.store.save(file) {
                    self.ports.notifier.log(&format!("区切りの状態を保存できませんでした。{}", e.0));
                }
                self.pending.push(file.clone());
            }
            _ => self.discard(file),
        }
    }

    fn discard(&mut self, file: &mut SegmentFile) {
        let _ = file.discard();
        let last = file.ended_at().or_else(|| self.ports.store.last_written_at(file)).unwrap_or(file.started_at());
        self.ports.notifier.log(&format!(
            "再生できない記録を破棄しました。種類：{}、開始：{}、終了：{}",
            file.kind().as_str(),
            file.started_at().to_rfc3339(),
            last.to_rfc3339()
        ));
        self.ports.store.remove(file);
    }

    /// 書きかけのファイルを、再生できるところまでで閉じる。今は調べられないだけなら、捨てずにやり直す。
    fn recover(&mut self, mut file: SegmentFile) {
        match self.ports.store.recover(&file) {
            Recovery::Playable(ms) => {
                let ended_at = file.started_at() + chrono::Duration::milliseconds(ms);
                self.settle(&mut file, Some(ended_at));
            }
            Recovery::Unplayable => self.settle(&mut file, None),
            Recovery::Unknown => {
                self.next_hand_over = self.ports.clock.elapsed_ms() + RETRY_INTERVAL_MS;
                self.unrecovered.push(file);
            }
        }
    }

    fn recover_unfinished(&mut self) {
        for file in self.ports.store.unfinished() {
            match file.state() {
                SegmentFileState::Writing => self.recover(file),
                SegmentFileState::Closed => self.pending.push(file),
                SegmentFileState::HandedOver | SegmentFileState::Discarded => {}
            }
        }
    }

    /// 送信と保管が保存し終えたと答えるまで、渡し終えたとみなさない（INV-0107-CLOSED-ONLY）。
    fn hand_over_pending(&mut self) {
        for file in std::mem::take(&mut self.unrecovered) {
            self.recover(file);
        }
        let mut rest = Vec::new();
        let mut lost = Vec::new();
        for mut file in std::mem::take(&mut self.pending) {
            let Some(segment) = file.to_recorded(self.ports.store.path_of(&file)) else { continue };
            match self.ports.receiver.receive(&segment) {
                Ok(()) => {
                    let _ = file.hand_over();
                    if let Err(e) = self.ports.store.save(&file) {
                        self.ports.notifier.log(&format!("渡し終えた記録を保存できませんでした。{}", e.0));
                    }
                }
                // ファイルが無ければ、やり直しても渡せない
                Err(_) if !self.ports.store.exists(&file) => {
                    lost.push((segment.started_at, segment.ended_at));
                    self.discard(&mut file);
                }
                Err(e) => {
                    self.next_hand_over = self.ports.clock.elapsed_ms() + RETRY_INTERVAL_MS;
                    self.ports.notifier.log(&format!("送信と保管に渡せませんでした。後でやり直します。{e}"));
                    rest.push(file);
                }
            }
        }
        self.pending = rest;
        if !lost.is_empty() {
            self.ports.notifier.notify(RecordingNotice::RecordingLost { ranges: joined(lost) });
        }
    }

    fn notify_storage_stop(&mut self, now: i64) {
        if self.storage_notice_due && self.limiter.allow("storage_stopped", now) {
            self.storage_notice_due = false;
            self.ports.notifier.notify(RecordingNotice::StoppedByStorage);
        }
    }
}

/// 重なるか続いている時間帯を 1 つにまとめる。離れているものは、失われていない時間を含めないように分けておく。
fn joined(mut ranges: Vec<(DateTime<Utc>, DateTime<Utc>)>) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
    ranges.sort();
    let mut joined: Vec<(DateTime<Utc>, DateTime<Utc>)> = Vec::new();
    for (from, to) in ranges {
        match joined.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => joined.push((from, to)),
        }
    }
    joined
}
