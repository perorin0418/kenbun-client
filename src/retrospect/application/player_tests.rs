use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Duration, Utc};

use super::player_service::{NoRecording, PlayerService, PlayStart, PlayerView, first_recording};
use crate::delivery::application::fake_world::{Fake, at};
use crate::delivery::application::shipping_service::ShippingService;
use crate::retrospect::domain::carried_values::{RecordedSegment, SegmentKind};
use crate::retrospect::domain::playback::PlaybackState;
use crate::retrospect::domain::ports::{AudioPlayer, RecordingLibrary, SoundState};

const SCREEN: SegmentKind = SegmentKind::ScreenVideo;
const SYSTEM: SegmentKind = SegmentKind::SystemAudio;
const MIC: SegmentKind = SegmentKind::MicrophoneAudio;

#[derive(Debug, Clone)]
struct Sound {
    segment: RecordedSegment,
    offset_ms: i64,
    /// 準備が済む時点
    ready_at: i64,
    /// 鳴らし始めた時点
    since: Option<i64>,
    muted: bool,
}

/// 送信と保管に残っている録画・録音と、音の出力。
#[derive(Clone)]
struct Room {
    fake: Fake,
    shipping: Arc<Mutex<ShippingService>>,
    sounds: Arc<Mutex<BTreeMap<SegmentKind, Sound>>>,
    /// PC の音とマイクの音の、機器の進む速さ（1000 が正しい速さ）
    device_rate: Arc<Mutex<[i64; 2]>>,
    /// PC の音とマイクの音の、準備にかかる時間
    prepare_ms: Arc<Mutex<[i64; 2]>>,
    /// 音の機器が外れている
    unplugged: Arc<Mutex<bool>>,
    prepared: Arc<Mutex<Vec<SegmentKind>>>,
}

fn t(time: &str) -> DateTime<Utc> {
    at(&format!("2026-01-05T{time}+09:00"))
}

impl Room {
    fn new() -> Self {
        let fake = Fake::new();
        let shipping = Arc::new(Mutex::new(fake.open()));
        Self {
            fake,
            shipping,
            sounds: Arc::default(),
            device_rate: Arc::new(Mutex::new([1_000; 2])),
            prepare_ms: Arc::default(),
            unplugged: Arc::default(),
            prepared: Arc::default(),
        }
    }

    fn shipping(&self) -> MutexGuard<'_, ShippingService> {
        self.shipping.lock().unwrap()
    }

    fn sounds(&self) -> MutexGuard<'_, BTreeMap<SegmentKind, Sound>> {
        self.sounds.lock().unwrap()
    }

    fn put(&self, kind: SegmentKind, monitor_number: Option<u32>, from: &str, to: &str) -> RecordedSegment {
        let segment_id = format!("{}-{monitor_number:?}-{from}", kind.as_str());
        let segment = RecordedSegment {
            path: format!("{segment_id}.mp4").into(),
            segment_id: segment_id.clone(),
            kind,
            monitor_number,
            started_at: t(from),
            ended_at: t(to),
        };
        self.fake.world().contents.insert(segment.path.clone(), (1, segment_id));
        self.shipping().accept_recording(&segment).unwrap();
        segment
    }

    /// 録画と、PC の音とマイクの音
    fn put_all(&self, from: &str, to: &str) {
        self.put(SCREEN, Some(1), from, to);
        self.put(SYSTEM, None, from, to);
        self.put(MIC, None, from, to);
    }

    fn try_open(&self, time: &str) -> Result<PlayerService, NoRecording> {
        self.try_open_at(t(time))
    }

    fn try_open_at(&self, at: DateTime<Utc>) -> Result<PlayerService, NoRecording> {
        PlayerService::open(Arc::new(self.clone()), Box::new(self.clone()), Arc::new(self.fake.clone()), at)
    }

    fn play(&self, time: &str) -> PlayerService {
        let mut player = self.try_open(time).ok().unwrap();
        player.play();
        player
    }

    fn pass(&self, player: &mut PlayerService, ms: i64) -> PlayerView {
        for _ in 0..ms / 100 {
            self.fake.pass(100);
            player.tick();
        }
        player.view()
    }

    /// いま聞こえている音の、記録したときの日時
    fn heard(&self) -> BTreeMap<SegmentKind, DateTime<Utc>> {
        let kinds: Vec<_> = self.sounds().iter().filter(|(_, s)| !s.muted).map(|(k, _)| *k).collect();
        kinds
            .into_iter()
            .filter_map(|k| {
                let SoundState::Playing(position) = self.state(k) else { return None };
                Some((k, self.sounds()[&k].segment.started_at + Duration::milliseconds(position)))
            })
            .collect()
    }
}

impl RecordingLibrary for Room {
    fn segments(&self) -> Vec<RecordedSegment> {
        self.shipping().playable()
    }
    fn borrow(&self, segment_id: &str) -> bool {
        self.shipping().lend(segment_id).is_some()
    }
    fn give_back(&self, segment_id: &str) {
        self.shipping().give_back(segment_id);
    }
}

impl AudioPlayer for Room {
    fn prepare(&mut self, segment: &RecordedSegment) {
        let kind = segment.kind;
        self.prepared.lock().unwrap().push(kind);
        let ready_at = self.fake.world().elapsed + self.prepare_ms.lock().unwrap()[usize::from(kind == MIC)];
        self.sounds().insert(kind, Sound { segment: segment.clone(), offset_ms: 0, ready_at, since: None, muted: false });
    }
    fn play(&mut self, kind: SegmentKind, offset_ms: i64) {
        let now = self.fake.world().elapsed;
        if let Some(sound) = self.sounds().get_mut(&kind) {
            (sound.offset_ms, sound.since) = (offset_ms, Some(now));
        }
    }
    fn stop(&mut self, kind: SegmentKind) {
        self.sounds().remove(&kind);
    }
    fn set_muted(&mut self, kind: SegmentKind, muted: bool) {
        if let Some(sound) = self.sounds().get_mut(&kind) {
            sound.muted = muted;
        }
    }
    fn state(&self, kind: SegmentKind) -> SoundState {
        let now = self.fake.world().elapsed;
        let rate = self.device_rate.lock().unwrap()[usize::from(kind == MIC)];
        let Some(sound) = self.sounds().get(&kind).cloned() else { return SoundState::Finished };
        if *self.unplugged.lock().unwrap() {
            return SoundState::Failed;
        }
        let Some(since) = sound.since else {
            return if now >= sound.ready_at { SoundState::Ready } else { SoundState::Preparing };
        };
        let position = sound.offset_ms + (now - since) * rate / 1_000;
        if sound.segment.started_at + Duration::milliseconds(position) < sound.segment.ended_at {
            SoundState::Playing(position)
        } else {
            SoundState::Finished
        }
    }
}

/// 音の機器の準備が遅くても、2 つの音と画面がそろって始まり、始め直しを繰り返さない（AC-0008-01）
#[test]
fn slow_devices_start_together() {
    let room = Room::new();
    room.put_all("09:00:00", "09:10:00");
    *room.prepare_ms.lock().unwrap() = [700, 1_500];
    let mut player = room.play("09:03:00");
    let waiting = room.pass(&mut player, 1_400).position;
    let view = room.pass(&mut player, 20_000);
    let prepared = room.prepared.lock().unwrap().clone();
    println!("実際: 待つ間の位置={waiting}、位置={}、音={:?}、準備={prepared:?}", view.position, room.heard());
    assert_eq!(waiting, t("09:03:00"));
    assert_eq!(prepared, [SYSTEM, MIC]);
    assert_eq!(room.heard().into_values().collect::<Vec<_>>(), [view.position; 2]);
}

/// 再生の途中で音の機器が外れても、画面は進み、つなぎ直したら音が戻る
#[test]
fn unplugged_device_is_shown_and_retried() {
    let room = Room::new();
    room.put_all("09:00:00", "09:10:00");
    let mut player = room.play("09:03:00");
    room.pass(&mut player, 10_000);
    *room.unplugged.lock().unwrap() = true;
    let view = room.pass(&mut player, 10_000);
    assert_eq!((view.position, view.failed), (t("09:03:20"), vec![SYSTEM, MIC]));
    *room.unplugged.lock().unwrap() = false;
    let view = room.pass(&mut player, 6_000);
    assert_eq!((view.failed.len(), room.heard().len()), (0, 2));
}

#[test]
fn ac_0008_01_in_sync() {
    // 両方の機器が 3% 遅いときと、マイクの音だけが 15% 遅いとき・速いとき
    for rate in [[970, 970], [1_000, 850], [1_000, 1_150]] {
        stays_in_sync(rate);
    }
}

fn stays_in_sync(rate: [i64; 2]) {
    let room = Room::new();
    room.put_all("09:00:00", "09:10:00");
    *room.device_rate.lock().unwrap() = rate;
    let mut player = room.play("09:03:00");
    let mut worst = 0;
    for _ in 0..600 {
        let view = room.pass(&mut player, 100);
        // 画像は、次の画像までの 1 秒間を表す。どの時点を示しているかは、再生している位置で比べる
        let picture = view.picture.unwrap();
        let shown = picture.segment.started_at + Duration::milliseconds(picture.offset_ms);
        assert_eq!(shown, view.position);
        for heard in room.heard().values() {
            worst = worst.max((*heard - shown).num_milliseconds().abs());
        }
    }
    println!("実際: 機器の速さ={rate:?}、差の最大={worst} ミリ秒、音の数={}", room.heard().len());
    assert_eq!(room.heard().len(), 2);
    assert!(worst <= 1_000);
}

#[test]
fn ac_0008_02_same_segment() {
    let room = Room::new();
    let recorded = room.put(SCREEN, Some(1), "09:00:00", "09:10:00");
    let content = room.fake.world().contents[&recorded.path].clone();
    let played = room.play("09:03:00").view().picture.unwrap().segment;
    let shown = room.fake.world().contents.get(&played.path).cloned();
    println!("実際: 再生に使うファイル={played:?}、内容={shown:?}");
    assert_eq!((played, shown), (recorded, Some(content)));
}

#[test]
fn ac_0008_03_seek() {
    let room = Room::new();
    room.put_all("09:00:00", "09:10:00");
    let mut player = room.play("09:03:00");
    room.pass(&mut player, 5_000);
    player.seek(t("09:07:00")).unwrap();
    println!("実際: 画面={}、音={:?}", player.view().position, room.heard());
    assert_eq!(player.view().position, t("09:07:00"));
    assert_eq!(room.heard(), BTreeMap::from([(SYSTEM, t("09:07:00")), (MIC, t("09:07:00"))]));
}

#[test]
fn ac_0008_04_next_segment() {
    let room = Room::new();
    room.put_all("09:00:00", "09:10:00");
    room.put_all("09:10:00", "09:20:00");
    let mut player = room.play("09:09:50");
    let view = room.pass(&mut player, 15_000);
    let heard = room.heard();
    println!("実際: 位置={}、音={heard:?}、途切れ={:?}", view.position, view.skipped_minutes);
    assert_eq!((view.position, view.skipped_minutes), (t("09:10:05"), None));
    assert_eq!(view.picture.unwrap().segment.started_at, t("09:10:00"));
    assert_eq!(heard.len(), 2);
}

#[test]
fn ac_0008_05_switch_monitor() {
    let room = Room::new();
    room.put_all("09:00:00", "09:10:00");
    room.put(SCREEN, Some(2), "09:00:00", "09:10:00");
    let mut player = room.play("09:03:00");
    room.pass(&mut player, 5_000);
    let started = room.sounds()[&SYSTEM].since;
    player.select_monitor(2);
    let view = room.pass(&mut player, 100);
    println!("実際: モニター={:?}、位置={}", view.picture, view.position);
    assert_eq!(view.monitors, [1, 2]);
    assert_eq!(view.picture.unwrap().segment.monitor_number, Some(2));
    assert_eq!((view.position, room.sounds()[&SYSTEM].since), (t("09:03:05.100"), started));
}

#[test]
fn ac_0008_06_no_microphone() {
    let room = Room::new();
    room.put(SCREEN, Some(1), "09:00:00", "09:10:00");
    room.put(SYSTEM, None, "09:00:00", "09:10:00");
    let mut player = room.play("09:03:00");
    let view = player.view();
    let heard: Vec<_> = room.heard().into_keys().collect();
    println!("実際: 聞こえる音={heard:?}、無いもの={:?}", view.missing);
    assert!(view.picture.is_some());
    assert_eq!(heard, [SYSTEM]);
    player.close();
    assert_eq!(view.missing, [MIC]);
}

#[test]
fn ac_0008_07_none() {
    let room = Room::new();
    room.put_all("09:00:00", "09:10:00");
    room.put_all("09:40:00", "09:50:00");
    let nearest = room.try_open("09:35:00").err().unwrap().nearest;
    println!("実際: いちばん近い記録={nearest:?}");
    assert_eq!(nearest, Some(t("09:40:00")));
}

#[test]
fn ac_0008_08_skip_gap() {
    let room = Room::new();
    room.put_all("09:00:00", "09:10:00");
    room.put_all("09:40:00", "09:50:00");
    let mut player = room.play("09:09:00");
    let view = room.pass(&mut player, 61_000);
    println!("実際: 位置={}、途切れ={:?} 分", view.position, view.skipped_minutes);
    assert_eq!((view.position, view.skipped_minutes), (t("09:40:01"), Some(30)));
}

#[test]
fn ac_0008_09_fast() {
    let room = Room::new();
    room.put_all("09:00:00", "09:10:00");
    let mut player = room.play("09:00:00");
    player.set_speed(4);
    let view = room.pass(&mut player, 15_000);
    println!("実際: 位置={}、音={:?}", view.position, room.heard());
    assert_eq!((view.position, room.heard().len()), (t("09:01:00"), 0));
}

#[test]
fn ac_0008_10_mute() {
    let room = Room::new();
    room.put_all("09:00:00", "09:10:00");
    room.put_all("09:10:00", "09:20:00");
    let mut player = room.play("09:09:50");
    player.set_muted(MIC, true);
    let before: Vec<_> = room.heard().into_keys().collect();
    room.pass(&mut player, 15_000); // 次の区切りでも、消音のまま
    let after: Vec<_> = room.heard().into_keys().collect();
    println!("実際: 聞こえる音={before:?} → {after:?}");
    assert_eq!((before, after), (vec![SYSTEM], vec![SYSTEM]));
}

#[test]
fn ac_0008_11_from_activity() {
    let room = Room::new();
    room.put_all("14:00:00", "14:10:00");
    let started_at = t("14:05:00");
    let at = first_recording(&room.segments(), started_at, t("14:30:00"));
    let view = room.try_open_at(at.unwrap().at).ok().unwrap().view();
    println!("実際: 再生を始める日時={at:?}、位置={}", view.position);
    assert_eq!(at, Some(PlayStart { at: started_at, missing_from: None }));
    assert_eq!(view.position, started_at);
}

#[test]
fn ac_0008_14_late_recording() {
    let room = Room::new();
    room.put_all("14:40:00", "14:50:00");
    let (started_at, ended_at) = (t("14:05:00"), t("15:00:00"));
    let start = first_recording(&room.segments(), started_at, ended_at);
    println!("実際: 再生の始まり={start:?}");
    assert_eq!(start, Some(PlayStart { at: t("14:40:00"), missing_from: Some(started_at) }));
}

#[test]
fn ac_0008_15_under_a_minute_is_not_shown() {
    let room = Room::new();
    room.put_all("14:40:00", "14:50:00");
    let start = first_recording(&room.segments(), t("14:39:30"), t("15:00:00"));
    println!("実際: 再生の始まり={start:?}");
    assert_eq!(start, Some(PlayStart { at: t("14:40:00"), missing_from: None }));
}

#[test]
fn ac_0008_12_expired_activity() {
    let room = Room::new();
    room.put_all("09:00:00", "09:10:00");
    room.fake.pump(&mut room.shipping());
    room.fake.world().now += Duration::days(8);
    let later = room.fake.world().now;
    room.shipping().server_time_seen(later);
    room.shipping().clean_up();
    let at = first_recording(&room.segments(), t("09:05:00"), t("09:09:00"));
    println!("実際: 再生を始める日時={at:?}");
    assert_eq!(at, None);
}

#[test]
fn ac_0008_13_crash_while_lent() {
    let room = Room::new();
    room.put_all("09:00:00", "09:10:00");
    room.fake.pump(&mut room.shipping());
    let player = room.play("09:03:00");
    let later = room.fake.world().now + Duration::days(8);
    room.fake.world().now = later;
    room.shipping().server_time_seen(later);
    room.shipping().clean_up();
    let while_playing = room.segments().len();
    std::mem::forget(player); // 返さずに終わる
    *room.shipping() = room.fake.open();
    let lent = room.shipping().recordings().iter().filter(|r| r.is_lent()).count();
    room.shipping().clean_up();
    println!("実際: 再生中の件数={while_playing}、貸し出し中={lent}、残り={}", room.segments().len());
    assert_eq!((while_playing, lent, room.segments().len()), (3, 0, 0));
}

#[test]
fn close_gives_everything_back_and_finish_returns_to_start() {
    let room = Room::new();
    room.put_all("09:00:00", "09:10:00");
    let mut player = room.play("09:09:58");
    let view = room.pass(&mut player, 3_000);
    assert_eq!((view.state, view.position, room.heard().len()), (PlaybackState::Ready, t("09:09:58"), 0));
    player.close();
    assert!(room.shipping().recordings().iter().all(|r| !r.is_lent()));
    player.play();
    assert_eq!(player.view().state, PlaybackState::Closed);
}

/// 準備に 6 秒かかる機器でも、画面は 3 秒で進み始め、音は準備をやり直さずに、画面の位置から鳴る
#[test]
fn very_slow_device_is_waited_for() {
    let room = Room::new();
    room.put_all("09:00:00", "09:10:00");
    *room.prepare_ms.lock().unwrap() = [6_000; 2];
    let mut player = room.play("09:03:00");
    let before = room.pass(&mut player, 5_500);
    let after = room.pass(&mut player, 1_500);
    let prepared = room.prepared.lock().unwrap().len();
    println!("実際: 5.5 秒後={}、7 秒後={}、音={:?}、準備={prepared} 回", before.position, after.position, room.heard());
    assert!(before.position > t("09:03:02") && before.failed.len() == 2);
    assert_eq!((after.failed.len(), prepared), (0, 2));
    assert_eq!(room.heard().into_values().collect::<Vec<_>>(), [after.position; 2]);
}

/// 鳴らせなかった音をやり直す間も、画面は止まらない
#[test]
fn retry_does_not_stop_the_picture() {
    let room = Room::new();
    room.put_all("09:00:00", "09:10:00");
    let mut player = room.play("09:03:00");
    room.pass(&mut player, 10_000);
    *room.prepare_ms.lock().unwrap() = [2_000; 2];
    *room.unplugged.lock().unwrap() = true;
    while room.prepared.lock().unwrap().len() < 4 {
        room.pass(&mut player, 100);
    }
    *room.unplugged.lock().unwrap() = false;
    let from = player.view().position;
    let to = room.pass(&mut player, 1_500).position;
    room.pass(&mut player, 1_000);
    println!("実際: 準備の間に進んだ長さ={}、音の数={}", to - from, room.heard().len());
    assert_eq!((to - from, room.heard().len()), (Duration::milliseconds(1_500), 2));
}
