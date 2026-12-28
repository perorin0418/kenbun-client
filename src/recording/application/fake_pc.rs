//! テスト用の PC。時計・機器・保存先・送信と保管を、メモリの中で再現する。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, FixedOffset};

use super::recording_service::{RecordingPorts, RecordingService, StartupConditions};
use crate::recording::domain::ports::*;
use crate::recording::domain::recorded_segment::{RecordedSegment, SegmentKind};
use crate::recording::domain::segment_file::{SegmentFile, SegmentFileState};
use crate::recording::domain::storage_level::StorageLevel;

pub const TICK_MS: i64 = 100;

/// 書いた内容。音は（無音か、サンプルの数）の並びで持つ。
#[derive(Debug, Clone, Default)]
pub struct Written {
    pub frames: Vec<u8>,
    pub audio: Vec<(bool, i64)>,
    pub channels: i64,
    pub duration_ms: Option<i64>,
}

impl Written {
    pub fn audio_ms(&self) -> i64 {
        self.audio.iter().map(|(_, n)| n).sum::<i64>() / self.channels.max(1) / 48
    }

    /// 無音の範囲（ミリ秒）
    pub fn silences(&self) -> Vec<(i64, i64)> {
        let (mut at, mut out) = (0, Vec::new());
        for (silent, n) in &self.audio {
            let end = at + n;
            if *silent {
                out.push((at / self.channels / 48, end / self.channels / 48));
            }
            at = end;
        }
        out
    }
}

#[derive(Default)]
pub struct World {
    pub wall: i64,
    pub elapsed: i64,
    pub devices: DeviceList,
    /// 取得に失敗する機器
    pub broken: BTreeSet<String>,
    /// 開けるが、読めない機器
    pub unreadable: BTreeSet<String>,
    /// 音のファイルを作れるが、書けない
    pub unwritable: bool,
    /// 今は調べられない書きかけのファイル
    pub held: bool,
    /// 画面に変化が無い
    pub static_screen: bool,
    /// PC の音のデータが来ない範囲（経過時間）
    pub quiet: Option<(i64, i64)>,
    pub files: BTreeMap<String, SegmentFile>,
    pub contents: BTreeMap<String, Written>,
    pub unplayable: BTreeSet<String>,
    pub received: Vec<RecordedSegment>,
    pub receiver_down: bool,
    /// 渡した直後に異常終了し、渡し終えたことを保存できない
    pub lose_handed_over: bool,
    pub paused: bool,
    /// 一時停止の状態を保存できない
    pub pause_is_unsaved: bool,
    pub numbers: BTreeMap<String, u32>,
    pub notices: Vec<RecordingNotice>,
    pub logs: Vec<String>,
    pub open_attempts: Vec<(String, i64)>,
}

#[derive(Clone, Default)]
pub struct FakePc(Arc<Mutex<World>>);

pub fn jst(text: &str) -> i64 {
    DateTime::parse_from_rfc3339(&format!("{text}+09:00")).unwrap().timestamp_millis()
}

pub fn jst_text(at: DateTime<chrono::Utc>) -> String {
    at.with_timezone(&FixedOffset::east_opt(9 * 3600).unwrap()).format("%dT%H:%M:%S%.3f").to_string()
}

pub fn monitor(id: &str) -> MonitorDevice {
    MonitorDevice { id: id.into(), name: format!("いまの {id}"), width: 4, height: 2 }
}

impl FakePc {
    pub fn new(now: &str, monitors: usize) -> Self {
        let pc = Self::default();
        {
            let mut w = pc.world();
            w.wall = jst(now);
            w.elapsed = 1_000_000;
            w.devices = DeviceList {
                monitors: (1..=monitors).map(|n| monitor(&format!("M{n}"))).collect(),
                speaker: Some("SPK".into()),
                microphone: Some("MIC".into()),
                ..DeviceList::default()
            };
        }
        pc
    }

    #[track_caller]
    pub fn world(&self) -> MutexGuard<'_, World> {
        // 1 つの文の中で 2 回取ると止まるので、待ち続けずに場所を示して失敗させる
        for _ in 0..500 {
            if let Ok(guard) = self.0.try_lock() {
                return guard;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("ロックを取れません。1 つの文の中で 2 回使っていませんか");
    }

    pub fn ports(&self) -> RecordingPorts {
        let pc = Arc::new(self.clone());
        RecordingPorts {
            clock: pc.clone(),
            devices: pc.clone(),
            store: pc.clone(),
            receiver: pc.clone(),
            settings: pc.clone(),
            notifier: pc,
        }
    }

    pub fn boot(&self) -> RecordingService {
        self.boot_with(false, StorageLevel::Enough)
    }

    pub fn boot_with(&self, screen_locked: bool, storage: StorageLevel) -> RecordingService {
        self.boot_seeing(Some(screen_locked), storage)
    }

    pub fn boot_seeing(&self, screen_locked: Option<bool>, storage: StorageLevel) -> RecordingService {
        RecordingService::start(self.ports(), StartupConditions { screen_locked, preparing_upkeep: false, storage })
    }

    /// アプリを動かさずに時間だけを進める（スリープや、終了している間）
    pub fn pass(&self, ms: i64) {
        let mut w = self.world();
        w.wall += ms;
        w.elapsed += ms;
    }

    /// 最後の時点の `tick` は呼ばずに、`ms` だけ進める
    pub fn run(&self, service: &mut RecordingService, ms: i64) {
        let mut left = ms;
        while left > 0 {
            service.tick();
            let step = left.min(TICK_MS);
            self.pass(step);
            left -= step;
        }
    }

    pub fn received(&self, kind: SegmentKind) -> Vec<RecordedSegment> {
        self.world().received.iter().filter(|s| s.kind == kind).cloned().collect()
    }

    pub fn content(&self, segment: &RecordedSegment) -> Written {
        self.world().contents[&segment.segment_id].clone()
    }

    pub fn writing(&self) -> Vec<SegmentFile> {
        self.world().files.values().filter(|f| f.state() == SegmentFileState::Writing).cloned().collect()
    }
}

/// 種類・開始・終了を、比べやすい文字列にする
pub fn spans(segments: &[RecordedSegment]) -> Vec<String> {
    segments.iter().map(|s| format!("{}〜{}", jst_text(s.started_at), jst_text(s.ended_at))).collect()
}

impl Clock for FakePc {
    fn wall_ms(&self) -> i64 {
        self.world().wall
    }
    fn elapsed_ms(&self) -> i64 {
        self.world().elapsed
    }
}

struct FakeScreen(FakePc, String);

impl ScreenCapture for FakeScreen {
    fn grab(&mut self) -> Result<FrameUpdate, CaptureError> {
        let w = self.0.world();
        if w.broken.contains(&self.1) {
            return Err(CaptureError("画像を取得できません".into()));
        }
        if w.static_screen {
            return Ok(FrameUpdate::Unchanged);
        }
        let color = (w.elapsed / 1000 % 251) as u8;
        Ok(FrameUpdate::New(Frame { width: 4, height: 2, pixels: Arc::new(vec![color; 32]) }))
    }
}

struct FakeAudio {
    pc: FakePc,
    id: String,
    read_to: i64,
}

impl AudioCapture for FakeAudio {
    fn channels(&self) -> u16 {
        2
    }
    fn read(&mut self) -> Result<Vec<AudioChunk>, CaptureError> {
        let w = self.pc.world();
        if w.broken.contains(&self.id) || w.unreadable.contains(&self.id) {
            return Err(CaptureError("音を取得できません".into()));
        }
        let (start, end) = (self.read_to, w.elapsed);
        self.read_to = end;
        let quiet = w.quiet.filter(|_| self.id == "SPK").is_some_and(|(from, to)| start >= from && start < to);
        if quiet || end == start {
            return Ok(Vec::new());
        }
        Ok(vec![AudioChunk { at_elapsed_ms: start, samples: vec![1000; ((end - start) * 96) as usize] }])
    }
}

impl FakePc {
    fn attempt(&self, id: &str) -> Result<(), CaptureError> {
        let mut w = self.world();
        let at = w.elapsed;
        w.open_attempts.push((id.into(), at));
        if w.broken.contains(id) { Err(CaptureError("機器を開けません".into())) } else { Ok(()) }
    }

    fn audio(&self, id: &str) -> Result<Box<dyn AudioCapture>, CaptureError> {
        self.attempt(id)?;
        let read_to = self.world().elapsed;
        Ok(Box::new(FakeAudio { pc: self.clone(), id: id.into(), read_to }))
    }
}

impl CaptureDevices for FakePc {
    fn list(&self) -> DeviceList {
        self.world().devices.clone()
    }
    fn open_screen(&self, monitor: &MonitorDevice) -> Result<Box<dyn ScreenCapture>, CaptureError> {
        self.attempt(&monitor.id)?;
        Ok(Box::new(FakeScreen(self.clone(), monitor.id.clone())))
    }
    fn open_speaker(&self, id: &str) -> Result<Box<dyn AudioCapture>, CaptureError> {
        self.audio(id)
    }
    fn open_microphone(&self, id: &str) -> Result<Box<dyn AudioCapture>, CaptureError> {
        self.audio(id)
    }
}

struct FakeWriter(FakePc, String);

impl SegmentWriter for FakeWriter {
    fn write_frame(&mut self, frame: &Frame) -> Result<(), CaptureError> {
        self.0.world().contents.entry(self.1.clone()).or_default().frames.push(frame.pixels[0]);
        Ok(())
    }
    fn write_audio(&mut self, samples: &[i16]) -> Result<(), CaptureError> {
        let silent = samples[0] == 0;
        assert!(samples.iter().all(|s| (*s == 0) == silent), "無音と音が混ざっています");
        let mut w = self.0.world();
        if w.unwritable {
            return Err(CaptureError("書けません".into()));
        }
        let audio = &mut w.contents.entry(self.1.clone()).or_default().audio;
        match audio.last_mut() {
            Some((last, n)) if *last == silent => *n += samples.len() as i64,
            _ => audio.push((silent, samples.len() as i64)),
        }
        Ok(())
    }
    fn finish(self: Box<Self>, duration_ms: i64) -> Result<(), CaptureError> {
        self.0.world().contents.entry(self.1.clone()).or_default().duration_ms = Some(duration_ms);
        Ok(())
    }
}

impl SegmentStore for FakePc {
    fn create(&self, file: &SegmentFile, format: MediaFormat) -> Result<Box<dyn SegmentWriter>, CaptureError> {
        let id = file.segment_id().to_string();
        let mut w = self.world();
        let channels = if let MediaFormat::Audio { channels } = format { i64::from(channels) } else { 0 };
        w.contents.insert(id.clone(), Written { channels, ..Written::default() });
        w.files.insert(id.clone(), file.clone());
        Ok(Box::new(FakeWriter(self.clone(), id)))
    }
    fn save(&self, file: &SegmentFile) -> Result<(), CaptureError> {
        let mut w = self.world();
        if file.state() == SegmentFileState::HandedOver && w.lose_handed_over {
            return Err(CaptureError("保存する前に終了しました".into()));
        }
        w.files.insert(file.segment_id().into(), file.clone());
        Ok(())
    }
    fn unfinished(&self) -> Vec<SegmentFile> {
        let open = [SegmentFileState::Writing, SegmentFileState::Closed];
        self.world().files.values().filter(|f| open.contains(&f.state())).cloned().collect()
    }
    /// 10 秒ごとに保存先へ書いているものとして、10 秒の単位で復旧する
    fn recover(&self, file: &SegmentFile) -> Recovery {
        let w = self.world();
        if w.held {
            return Recovery::Unknown;
        }
        let Some(content) = w.contents.get(file.segment_id()).filter(|_| !w.unplayable.contains(file.segment_id()))
        else {
            return Recovery::Unplayable;
        };
        let written = if content.channels == 0 { content.frames.len() as i64 * 1000 } else { content.audio_ms() };
        match written / 10_000 * 10_000 {
            0 => Recovery::Unplayable,
            ms => Recovery::Playable(ms),
        }
    }
    fn last_written_at(&self, file: &SegmentFile) -> Option<DateTime<chrono::Utc>> {
        let frames = self.world().contents.get(file.segment_id())?.frames.len() as i64;
        Some(file.started_at() + chrono::Duration::seconds(frames))
    }
    fn exists(&self, file: &SegmentFile) -> bool {
        self.world().contents.contains_key(file.segment_id())
    }
    fn remove(&self, file: &SegmentFile) {
        let mut w = self.world();
        w.files.remove(file.segment_id());
        w.contents.remove(file.segment_id());
    }
    fn path_of(&self, file: &SegmentFile) -> PathBuf {
        PathBuf::from(format!("{}.mp4", file.segment_id()))
    }
}

impl SegmentReceiver for FakePc {
    fn receive(&self, segment: &RecordedSegment) -> Result<(), String> {
        let mut w = self.world();
        if w.receiver_down || !w.contents.contains_key(&segment.segment_id) {
            return Err("保存できません".into());
        }
        if !w.received.iter().any(|s| s.segment_id == segment.segment_id) {
            w.received.push(segment.clone());
        }
        Ok(())
    }
}

impl RecorderSettings for FakePc {
    fn paused(&self) -> bool {
        self.world().paused
    }
    fn set_paused(&self, paused: bool) -> Result<(), String> {
        let mut w = self.world();
        if w.pause_is_unsaved {
            return Err("書き込めません".into());
        }
        w.paused = paused;
        Ok(())
    }
    fn monitor_number(&self, monitor_id: &str) -> Result<u32, String> {
        let mut w = self.world();
        if let Some(n) = w.numbers.get(monitor_id) {
            return Ok(*n);
        }
        let n = (1..).find(|n| !w.numbers.values().any(|used| used == n)).unwrap();
        w.numbers.insert(monitor_id.into(), n);
        Ok(n)
    }
}

impl RecordingNotifier for FakePc {
    fn notify(&self, notice: RecordingNotice) {
        self.world().notices.push(notice);
    }
    fn log(&self, message: &str) {
        self.world().logs.push(message.into());
    }
}
