use chrono::{DateTime, Utc};

use super::recording_service::RecordingService;
use super::fake_pc::{FakePc, World, jst, jst_text, monitor, spans};
use crate::recording::domain::ports::RecordingNotice;
use crate::recording::domain::recorded_segment::SegmentKind::{MicrophoneAudio, ScreenVideo, SystemAudio};
use crate::recording::domain::recording_state::{Indicator, StopReason};
use crate::recording::domain::segment_file::SegmentFileState;
use crate::recording::domain::storage_level::StorageLevel;

const SEC: i64 = 1_000;
const MIN: i64 = 60_000;
const GB: u64 = StorageLevel::GB;

#[test]
fn ac_0001_01_start_records_all_sources() {
    let pc = FakePc::new("2026-01-05T09:00:00", 2);
    let _service = pc.boot();
    let mut kinds: Vec<_> = pc.writing().iter().map(|f| (f.kind(), f.monitor_number())).collect();
    kinds.sort();
    println!("実際: 記録={kinds:?}");
    assert_eq!(
        kinds,
        [(ScreenVideo, Some(1)), (ScreenVideo, Some(2)), (SystemAudio, None), (MicrophoneAudio, None)]
    );
}

#[test]
fn ac_0001_02_rate_is_one_frame_per_second() {
    let pc = FakePc::new("2026-01-05T09:00:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 60 * SEC);
    s.pause();
    let video = pc.content(&pc.received(ScreenVideo)[0]);
    println!("実際: 画像={} 枚、長さ={:?} ms", video.frames.len(), video.duration_ms);
    assert_eq!((video.frames.len(), video.duration_ms), (60, Some(60 * SEC)));
}

#[test]
fn ac_0001_03_ten_minute_cut() {
    let pc = FakePc::new("2026-01-05T09:03:20", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 7 * MIN);
    for kind in [ScreenVideo, SystemAudio, MicrophoneAudio] {
        let got = spans(&pc.received(kind));
        println!("実際: {kind:?}={got:?}");
        assert_eq!(got, ["05T09:03:20.000〜05T09:10:00.000"]);
    }
    let next: Vec<_> = pc.writing().iter().map(|f| jst_text(f.started_at())).collect();
    println!("実際: 次の区切りの開始={next:?}");
    assert_eq!(next, vec!["05T09:10:00.000"; 3]);
    let sound = pc.content(&pc.received(SystemAudio)[0]);
    assert_eq!((sound.audio_ms(), sound.silences()), (400 * SEC, vec![]));
    assert_eq!(pc.content(&pc.received(ScreenVideo)[0]).frames.len(), 400);
}

#[test]
fn ac_0001_04_midnight_cut() {
    let pc = FakePc::new("2026-01-05T23:55:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 10 * MIN);
    s.pause();
    let got = spans(&pc.received(ScreenVideo));
    println!("実際: 区切り={got:?}");
    assert_eq!(got, ["05T23:55:00.000〜06T00:00:00.000", "06T00:00:00.000〜06T00:05:00.000"]);
}

#[test]
fn ac_0001_05_clock_change_cuts() {
    let pc = FakePc::new("2026-01-05T09:03:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 3 * MIN);
    pc.world().wall += 5 * MIN;
    pc.run(&mut s, 30 * SEC);
    s.pause();
    for kind in [ScreenVideo, SystemAudio, MicrophoneAudio] {
        let got = spans(&pc.received(kind));
        println!("実際: {kind:?}={got:?}");
        assert_eq!(got, ["05T09:03:00.000〜05T09:06:00.000", "05T09:11:00.000〜05T09:11:30.000"]);
    }
    // 差が 2 秒ちょうどなら区切り、1 ミリ秒でも小さければ区切らない
    for (shift, segments) in [(1_999, 1), (2_000, 2)] {
        let pc = FakePc::new("2026-01-05T09:03:00", 1);
        let mut s = pc.boot();
        pc.run(&mut s, MIN);
        pc.world().wall += shift;
        pc.run(&mut s, MIN);
        s.pause();
        let count = pc.received(ScreenVideo).len();
        println!("実際: ずれ {shift} ms の区切り={count}");
        assert_eq!(count, segments);
    }
}

#[test]
fn ac_0001_06_small_clock_change_does_not_cut() {
    let pc = FakePc::new("2026-01-05T09:03:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, MIN);
    pc.world().wall += SEC;
    pc.run(&mut s, 7 * MIN);
    let got = spans(&pc.received(ScreenVideo));
    println!("実際: 区切り={got:?}");
    assert_eq!(got, ["05T09:03:00.000〜05T09:10:00.000"]);
}

#[test]
fn ac_0001_07_same_base_for_new_file() {
    let pc = FakePc::new("2026-01-05T09:03:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, MIN);
    pc.world().wall += 1_500;
    pc.run(&mut s, MIN);
    pc.world().devices.microphone = Some("MIC2".into());
    s.tick();
    let started = pc.writing().iter().find(|f| f.kind() == MicrophoneAudio).unwrap().started_at();
    // 録画の基準（09:03:00 に始まり、実際には 2 分が過ぎた）での、同じ瞬間の日時
    let on_video_base = jst("2026-01-05T09:05:00");
    let gap = (started.timestamp_millis() - on_video_base).abs();
    println!("実際: 新しい録音の開始={}、録画の基準との差={gap} ms", jst_text(started));
    assert!(gap <= 100);
    assert!(pc.received(ScreenVideo).is_empty());
}

#[test]
fn ac_0001_08_clock_back_keeps_ten_minutes() {
    let pc = FakePc::new("2026-01-05T09:00:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 5 * MIN);
    pc.world().wall -= SEC;
    pc.run(&mut s, 6 * MIN);
    let segments = pc.received(ScreenVideo);
    let got = spans(&segments);
    let duration = pc.content(&segments[0]).duration_ms;
    let next = jst_text(pc.writing()[0].started_at());
    println!("実際: 区切り={got:?}、長さ={duration:?} ms、次の開始={next}");
    assert_eq!(got, ["05T09:00:00.000〜05T09:10:00.000"]);
    assert_eq!(duration, Some(10 * MIN));
    assert_eq!(next, "05T09:10:00.000");
}

#[test]
fn ac_0001_09_pause_closes_and_captures_nothing() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 30 * SEC);
    s.pause();
    let before = pc.world().contents.len();
    pc.run(&mut s, MIN);
    let after = pc.world().contents.len();
    let writing = pc.writing().len();
    println!("実際: 書きかけ={writing}、停止した時点のファイル={before}、1 分後のファイル={after}");
    assert_eq!((writing, before, after), (0, 3, 3));
    assert_eq!(spans(&pc.received(ScreenVideo)), ["05T09:01:00.000〜05T09:01:30.000"]);
    assert_eq!(pc.content(&pc.received(ScreenVideo)[0]).frames.len(), 30);
    assert_eq!(pc.content(&pc.received(MicrophoneAudio)[0]).audio_ms(), 30 * SEC);
}

#[test]
fn ac_0001_10_pause_survives_restart() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    s.pause();
    s.end_session();
    pc.pass(MIN);
    let mut s = pc.boot();
    pc.run(&mut s, 10 * SEC);
    let state = s.state();
    println!("実際: 書きかけ={}、理由={:?}", pc.writing().len(), state.explanations());
    assert!(pc.writing().is_empty());
    assert_eq!(state.explanations(), ["一時停止しています"]);
}

#[test]
fn ac_0001_11_resume_starts() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    s.pause();
    pc.run(&mut s, 10 * SEC);
    s.resume();
    println!("実際: 書きかけ={}、アイコン={:?}", pc.writing().len(), s.state().indicator());
    assert_eq!((pc.writing().len(), s.state().indicator()), (3, Indicator::Recording));
}

#[test]
fn ac_0001_12_lock_and_unlock() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, MIN);
    s.screen_locked();
    let closed = spans(&pc.received(ScreenVideo));
    pc.run(&mut s, 5 * MIN);
    let while_locked = pc.writing().len();
    s.screen_unlocked();
    let restarted = jst_text(pc.writing()[0].started_at());
    println!("実際: 閉じた区切り={closed:?}、ロック中の書きかけ={while_locked}、再開={restarted}");
    assert_eq!(closed, ["05T09:01:00.000〜05T09:02:00.000"]);
    assert_eq!((while_locked, restarted.as_str()), (0, "05T09:07:00.000"));
}

#[test]
fn ac_0001_13_unlock_while_paused() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    s.pause();
    s.screen_locked();
    s.screen_unlocked();
    pc.run(&mut s, 5 * SEC);
    println!("実際: 書きかけ={}、理由={:?}", pc.writing().len(), s.state().stop_reasons);
    assert!(pc.writing().is_empty());
}

#[test]
fn ac_0001_14_sleep_and_wake() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, MIN);
    s.suspending();
    pc.pass(30 * MIN);
    s.resumed_from_sleep();
    pc.run(&mut s, 10 * SEC);
    s.pause();
    let got = spans(&pc.received(ScreenVideo));
    println!("実際: 区切り={got:?}");
    assert_eq!(got, ["05T09:01:00.000〜05T09:02:00.000", "05T09:32:00.000〜05T09:32:10.000"]);
}

#[test]
fn ac_0001_15_boot_while_locked() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    // 調べられないときも、分かるまでは記録しない（POL-0104-STARTUP）
    let mut unknown = pc.boot_seeing(None, StorageLevel::Enough);
    pc.run(&mut unknown, 10 * SEC);
    assert!(pc.writing().is_empty());
    drop(unknown);
    let mut s = pc.boot_with(true, StorageLevel::Enough);
    pc.run(&mut s, 10 * SEC);
    let (locked, opened) = (pc.writing().len(), pc.world().open_attempts.len());
    s.screen_unlocked();
    println!("実際: ロック中の書きかけ={locked}、開いた機器={opened}、解除した後={}", pc.writing().len());
    assert_eq!((locked, opened, pc.writing().len()), (0, 0, 3));
}

#[test]
fn ac_0001_16_shutdown_hands_over() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 20 * SEC);
    s.end_session();
    let received = pc.world().received.len();
    println!("実際: 書きかけ={}、渡した数={received}", pc.writing().len());
    assert_eq!((pc.writing().len(), received), (0, 3));
}

#[test]
fn ac_0001_17_shows_every_reason() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    s.pause();
    s.screen_locked();
    let state = s.state();
    println!("実際: アイコン={:?}、理由={:?}", state.indicator(), state.explanations());
    assert_eq!(state.indicator(), Indicator::Stopped);
    assert_eq!(state.explanations(), ["一時停止しています", "画面がロックされています"]);
}

#[test]
fn ac_0001_18_partial_failure() {
    let pc = FakePc::new("2026-01-05T09:01:00", 2);
    let mut s = pc.boot();
    pc.world().broken.insert("M2".into());
    pc.run(&mut s, MIN);
    let state = s.state();
    println!("実際: アイコン={:?}、説明={:?}", state.indicator(), state.explanations());
    assert_eq!(state.indicator(), Indicator::PartiallyRecording);
    assert_eq!(state.explanations(), ["モニター 2を記録できていません"]);
}

#[test]
fn ac_0001_19_all_failed() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.world().broken.extend(["M1", "SPK", "MIC"].map(String::from));
    pc.run(&mut s, 10 * SEC);
    let state = s.state();
    println!("実際: アイコン={:?}、説明={:?}", state.indicator(), state.explanations());
    assert_eq!(state.indicator(), Indicator::Stopped);
    assert_eq!(state.explanations()[0], "画面と音のすべてを記録できていません");
}

#[test]
fn ac_0001_20_no_microphone() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    pc.world().devices.microphone = None;
    let mut s = pc.boot();
    pc.run(&mut s, MIN);
    let kinds: Vec<_> = pc.writing().iter().map(|f| f.kind()).collect();
    let notices = pc.world().notices.clone();
    println!("実際: 記録={kinds:?}、アイコン={:?}、通知={notices:?}", s.state().indicator());
    assert_eq!(kinds.len(), 2);
    assert!(!kinds.contains(&MicrophoneAudio));
    assert_eq!(s.state().indicator(), Indicator::Recording);
    assert_eq!(notices, [RecordingNotice::MicrophoneMissing]);
}

/// 停止していた間と、調べられなかった間は、マイクが無い時間に数えない
#[test]
fn missing_microphone_is_counted_only_while_it_is_seen() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 10 * SEC);
    let lock_for_an_hour = |s: &mut RecordingService| {
        s.screen_locked();
        pc.pass(60 * MIN);
        s.screen_unlocked();
    };
    pc.world().devices.microphone = None;
    pc.run(&mut s, 2 * SEC);
    lock_for_an_hour(&mut s);
    pc.run(&mut s, 2 * SEC);
    assert!(pc.world().notices.is_empty());
    pc.world().devices.microphone_error = Some("応答なし".into());
    pc.run(&mut s, 8 * SEC);
    pc.world().devices.microphone_error = None;
    pc.run(&mut s, 2 * SEC);
    let missing = || pc.world().notices.iter().filter(|n| **n == RecordingNotice::MicrophoneMissing).count();
    assert_eq!(missing(), 0);
    pc.run(&mut s, 5 * SEC);
    assert_eq!(missing(), 1);
    lock_for_an_hour(&mut s);
    pc.run(&mut s, MIN);
    assert_eq!(missing(), 1);
}

#[test]
fn ac_0001_45_microphone_is_removed() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 10 * SEC);
    // 機器の切り替わりで、短い間だけ見えなくなる
    pc.world().devices.microphone = None;
    pc.run(&mut s, 2 * SEC);
    pc.world().devices.microphone = Some("MIC".into());
    pc.run(&mut s, 10 * SEC);
    assert!(pc.world().notices.is_empty());
    let mut seen = Vec::new();
    for _ in 0..2 {
        pc.world().devices.microphone = None;
        pc.run(&mut s, MIN);
        seen.push((pc.writing().len(), s.state().indicator(), pc.world().notices.len()));
        pc.world().devices.microphone = Some("MIC".into());
        pc.run(&mut s, 10 * SEC);
    }
    println!("実際: 外した後の（書いているもの、アイコン、通知の数）={seen:?}、付け直した後={}", pc.writing().len());
    assert_eq!(seen, [(2, Indicator::Recording, 1), (2, Indicator::Recording, 2)]);
    assert_eq!(pc.writing().len(), 3);
}

#[test]
fn ac_0001_21_added_monitor() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, MIN);
    pc.world().devices.monitors.push(monitor("M2"));
    pc.run(&mut s, MIN);
    let mut screens: Vec<_> = pc
        .writing()
        .iter()
        .filter(|f| f.kind() == ScreenVideo)
        .map(|f| (f.monitor_number(), jst_text(f.started_at())))
        .collect();
    screens.sort();
    println!("実際: 録画={screens:?}、閉じた録画={}", pc.received(ScreenVideo).len());
    assert_eq!(screens, [(Some(1), "05T09:01:00.000".into()), (Some(2), "05T09:02:00.000".into())]);
    assert!(pc.received(ScreenVideo).is_empty());
}

#[test]
fn ac_0001_22_monitor_number_is_kept() {
    let pc = FakePc::new("2026-01-05T09:01:00", 2);
    let mut s = pc.boot();
    pc.run(&mut s, 10 * SEC);
    let second = pc.world().devices.monitors.pop().unwrap();
    pc.run(&mut s, 10 * SEC);
    pc.world().devices.monitors.insert(0, second);
    pc.run(&mut s, 10 * SEC);
    s.pause();
    let numbers: Vec<_> = pc
        .received(ScreenVideo)
        .iter()
        .filter(|v| v.started_at.timestamp_millis() == jst("2026-01-05T09:01:20"))
        .map(|v| v.monitor_number)
        .collect();
    println!("実際: 再び接続した録画の番号={numbers:?}");
    assert_eq!(numbers, [Some(2)]);
}

#[test]
fn ac_0001_23_microphone_change() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 20 * SEC);
    pc.world().devices.microphone = Some("MIC2".into());
    pc.run(&mut s, 10 * SEC);
    let last_opened = pc.world().open_attempts.last().cloned().unwrap().0;
    println!(
        "実際: マイク={:?}、続きの機器={last_opened}、閉じた録画={}、閉じた PC の音={}",
        spans(&pc.received(MicrophoneAudio)),
        pc.received(ScreenVideo).len(),
        pc.received(SystemAudio).len()
    );
    assert_eq!(spans(&pc.received(MicrophoneAudio)), ["05T09:01:00.000〜05T09:01:20.000"]);
    assert_eq!(last_opened, "MIC2");
    assert_eq!((pc.received(ScreenVideo).len(), pc.received(SystemAudio).len()), (0, 0));
}

#[test]
fn ac_0001_24_other_sources_continue() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 20 * SEC);
    pc.world().broken.insert("MIC".into());
    pc.run(&mut s, 20 * SEC);
    let mic = pc.received(MicrophoneAudio).len();
    s.pause();
    let video = pc.content(&pc.received(ScreenVideo)[0]).frames.len();
    let sound = pc.content(&pc.received(SystemAudio)[0]);
    println!("実際: 閉じたマイク={mic}、録画={video} 枚、PC の音={} ms、無音={:?}", sound.audio_ms(), sound.silences());
    assert_eq!((mic, video, sound.audio_ms()), (1, 40, 40 * SEC));
    // 停止した時点の直前（取得の間隔の 0.1 秒）だけは、新しく取得せずに無音で埋める（INV-0103）
    assert!(sound.silences().iter().all(|(from, _)| *from >= 40 * SEC - 100));
}

#[test]
fn ac_0001_25_notice_after_three_attempts() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, SEC);
    pc.world().broken.insert("MIC".into());
    pc.world().open_attempts.clear();
    pc.run(&mut s, 25 * SEC);
    let early = pc.world().notices.len();
    pc.run(&mut s, 40 * SEC);
    let w = pc.world();
    let times: Vec<i64> = w.open_attempts.iter().map(|(_, at)| *at).collect();
    let gaps: Vec<i64> = times.windows(2).map(|p| p[1] - p[0]).collect();
    println!("実際: 2 回目までの通知={early}、通知={:?}、試みた間隔={gaps:?}", w.notices);
    assert_eq!(early, 0);
    assert_eq!(w.notices, [RecordingNotice::CaptureFailing { name: "マイクの音".into() }]);
    assert!(times.len() >= 5 && gaps.iter().all(|g| *g == 10 * SEC));
}

#[test]
fn ac_0001_26_recovers() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.world().broken.insert("MIC".into());
    pc.run(&mut s, 15 * SEC);
    pc.world().broken.clear();
    pc.run(&mut s, 10 * SEC);
    let mic = pc.writing().iter().filter(|f| f.kind() == MicrophoneAudio).count();
    println!("実際: 書いているマイク={mic}、アイコン={:?}", s.state().indicator());
    assert_eq!((mic, s.state().indicator()), (1, Indicator::Recording));
}

#[test]
fn ac_0001_27_silence_is_filled() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let start = pc.world().elapsed;
    pc.world().quiet = Some((start + 20 * SEC, start + 50 * SEC));
    let mut s = pc.boot();
    pc.run(&mut s, 60 * SEC);
    s.tick();
    s.pause();
    let sound = pc.content(&pc.received(SystemAudio)[0]);
    println!("実際: 長さ={} ms、無音={:?}", sound.audio_ms(), sound.silences());
    assert_eq!(sound.audio_ms(), 60 * SEC);
    assert_eq!(sound.silences(), [(20 * SEC, 50 * SEC)]);
}

#[test]
fn ac_0001_28_short_frame_error() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 10 * SEC);
    pc.world().broken.insert("M1".into());
    pc.run(&mut s, 3 * SEC);
    pc.world().broken.clear();
    pc.run(&mut s, 7 * SEC);
    s.pause();
    let segments = pc.received(ScreenVideo);
    let video = pc.content(&segments[0]);
    println!("実際: 区切り={}、画像={:?}、長さ={:?}", segments.len(), video.frames, video.duration_ms);
    assert_eq!((segments.len(), video.frames.len(), video.duration_ms), (1, 20, Some(20 * SEC)));
    let last_good = video.frames[9];
    assert_eq!(video.frames[10..13], [last_good; 3]);
    assert_ne!(video.frames[13], last_good);
}

#[test]
fn ac_0001_29_long_frame_error() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 10 * SEC);
    pc.world().broken.insert("M1".into());
    pc.run(&mut s, 8 * SEC);
    let got = spans(&pc.received(ScreenVideo));
    println!("実際: 区切り={got:?}、記録できていないもの={:?}", s.state().failing);
    // 最後に画像を取得できたのは 09:01:09
    assert_eq!(got, ["05T09:01:00.000〜05T09:01:14.000"]);
    assert_eq!(s.state().failing, ["モニター 1"]);
}

#[test]
fn ac_0001_30_static_screen() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.world().static_screen = true;
    pc.run(&mut s, 60 * SEC);
    let (closed, state) = (pc.received(ScreenVideo).len(), s.state());
    s.pause();
    let video = pc.content(&pc.received(ScreenVideo)[0]);
    println!("実際: 途中の区切り={closed}、失敗={:?}、画像={} 枚", state.failing, video.frames.len());
    assert_eq!((closed, state.failing.len(), video.frames.len()), (0, 0, 60));
    assert!(video.frames.iter().all(|f| *f == video.frames[0]));
}

#[test]
fn ac_0001_31_recovers_after_crash() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    let from = pc.world().elapsed;
    pc.world().quiet = Some((from, from + 6 * MIN)); // PC の音は、ずっと出ていない
    pc.run(&mut s, 6 * MIN);
    drop(s); // 閉じる処理をしないまま終了する
    pc.pass(MIN);
    let _s = pc.boot();
    assert_eq!(pc.world().received.len(), 3);
    for kind in [ScreenVideo, SystemAudio, MicrophoneAudio] {
        let recovered = pc.received(kind);
        let length = (recovered[0].ended_at - recovered[0].started_at).num_milliseconds();
        println!("実際: {kind:?}={:?}、長さ={length} ms", spans(&recovered));
        assert!((350 * SEC..=360 * SEC).contains(&length));
    }
}

#[test]
fn ac_0001_32_handed_over_once() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    pc.world().lose_handed_over = true;
    let mut s = pc.boot();
    pc.run(&mut s, 10 * SEC);
    s.pause();
    drop(s);
    let closed = pc.world().files.values().filter(|f| f.state() == SegmentFileState::Closed).count();
    pc.world().lose_handed_over = false;
    let _s = pc.boot();
    let count = pc.received(ScreenVideo).len();
    let handed = pc.world().files.values().filter(|f| f.state() == SegmentFileState::HandedOver).count();
    println!("実際: 終了した時点で渡し終えていない数={closed}、登録された録画={count}、渡し終えた数={handed}");
    assert_eq!((closed, count, handed), (3, 1, 3));
}

#[test]
fn ac_0001_33_discards_unplayable() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 30 * SEC);
    drop(s);
    let broken = pc.writing().iter().find(|f| f.kind() == ScreenVideo).unwrap().segment_id().to_string();
    pc.world().unplayable.insert(broken.clone());
    pc.world().paused = true;
    let _s = pc.boot();
    let w = pc.world();
    let log = w.logs.iter().find(|l| l.contains("破棄")).cloned().unwrap_or_default();
    println!("実際: 残っている={}、ログ={log}", w.files.contains_key(&broken));
    assert!(!w.files.contains_key(&broken));
    assert!(log.contains("開始：2026-01-05T00:01:00") && log.contains("終了：2026-01-05T00:01:30"));
}

#[test]
fn ac_0001_34_storage_stop() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    s.storage_changed(StorageLevel::from_free_bytes(5 * GB));
    let at_limit = s.state().indicator();
    s.storage_changed(StorageLevel::from_free_bytes(5 * GB - 1));
    let (state, notices) = (s.state(), pc.world().notices.clone());
    println!("実際: 5 GB={at_limit:?}、1 バイト下={:?}、理由={:?}、通知={notices:?}", state.indicator(), state.explanations());
    assert_eq!((at_limit, state.indicator()), (Indicator::Recording, Indicator::Stopped));
    assert!(state.stop_reasons.contains(&StopReason::StorageShortage));
    assert_eq!(notices, [RecordingNotice::StoppedByStorage]);
}

#[test]
fn ac_0001_35_storage_resume() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    s.storage_changed(StorageLevel::from_free_bytes(5 * GB - 1));
    pc.run(&mut s, MIN);
    s.storage_changed(StorageLevel::from_free_bytes(5 * GB));
    let notices = pc.world().notices.clone();
    println!("実際: 書きかけ={}、通知={notices:?}", pc.writing().len());
    assert_eq!(pc.writing().len(), 3);
    assert_eq!(notices, [RecordingNotice::StoppedByStorage, RecordingNotice::ResumedByStorage]);
}

#[test]
fn ac_0001_36_storage_resume_while_paused() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    s.pause();
    s.storage_changed(StorageLevel::Stop);
    s.storage_changed(StorageLevel::from_free_bytes(5 * GB));
    pc.run(&mut s, 5 * SEC);
    let notices = pc.world().notices.clone();
    println!("実際: 書きかけ={}、通知={notices:?}", pc.writing().len());
    assert!(pc.writing().is_empty());
    assert!(!notices.contains(&RecordingNotice::ResumedByStorage));
}

#[test]
fn ac_0001_37_storage_repeats() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    let mut states = Vec::new();
    for _ in 0..5 {
        s.storage_changed(StorageLevel::from_free_bytes(5 * GB - 1));
        states.push(s.state().indicator());
        pc.run(&mut s, MIN);
        s.storage_changed(StorageLevel::from_free_bytes(5 * GB));
        states.push(s.state().indicator());
        pc.run(&mut s, MIN);
    }
    let notices = pc.world().notices.clone();
    println!("実際: 状態={states:?}、通知={notices:?}");
    assert_eq!(states, [Indicator::Stopped, Indicator::Recording].repeat(5));
    assert_eq!(notices, [RecordingNotice::StoppedByStorage, RecordingNotice::ResumedByStorage]);
}

#[test]
fn preparation_waits_for_hand_over() {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 10 * SEC);
    pc.world().receiver_down = true;
    s.prepare(StopReason::PreparingUpkeep);
    let before = s.is_prepared();
    pc.world().receiver_down = false;
    pc.run(&mut s, 11 * SEC); // 10 秒ごとにやり直す
    println!("実際: 渡す前={before}、渡した後={}", s.is_prepared());
    assert_eq!((before, s.is_prepared()), (false, true));
    s.cancel_preparation(StopReason::PreparingUpkeep);
    assert_eq!(pc.writing().len(), 3);
}

/// 区切りの直後に停止しても、1 つのファイルは 10 分を超えない（INV-0106・INV-0109）
#[test]
fn stop_right_after_a_cut_does_not_make_a_longer_file() {
    type Stop = fn(&FakePc, &mut super::recording_service::RecordingService);
    let stops: [(&str, Stop); 4] = [
        ("一時停止", |_, s| s.pause()),
        ("終了", |_, s| s.end_session()),
        ("時計の変更", |pc, s| {
            pc.world().wall += 5 * MIN;
            s.tick();
        }),
        ("機器の変更", |pc, s| {
            pc.world().devices.microphone = Some("MIC2".into());
            s.tick();
        }),
    ];
    for (name, stop) in stops {
        let pc = FakePc::new("2026-01-05T09:00:00", 1);
        let mut s = pc.boot();
        pc.run(&mut s, 10 * MIN + 200);
        stop(&pc, &mut s);
        for kind in [ScreenVideo, SystemAudio, MicrophoneAudio] {
            let got = spans(&pc.received(kind));
            println!("実際: {name}：{kind:?}={got:?}");
            assert_eq!(got[0], "05T09:00:00.000〜05T09:10:00.000");
        }
    }
}

/// 渡す前にファイルが無くなった記録は、破棄して時間帯をログに残す。準備も終わる
#[test]
fn ac_0001_41_lost_file_is_discarded_instead_of_retried_forever() {
    let pc = FakePc::new("2026-01-05T09:00:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 20 * SEC);
    pc.world().receiver_down = true;
    s.prepare(StopReason::PreparingUpkeep);
    assert_eq!(s.not_handed_over().videos, 1);
    let logs = pc.world().logs.len();
    pc.run(&mut s, 9 * SEC);
    assert_eq!(pc.world().logs.len(), logs, "間隔を空けずにやり直しています");
    pc.world().contents.clear();
    pc.run(&mut s, 2 * SEC);
    assert!(s.is_prepared());
    assert!(pc.world().logs.iter().any(|l| l.contains("破棄しました") && l.contains("screen_video")));
    // 録画と 2 つの録音が無くなっても、同じ時間帯の通知は 1 回
    let notices = pc.world().notices.clone();
    println!("実際: 通知={notices:?}");
    let [RecordingNotice::RecordingLost { ranges }] = &notices[..] else { panic!("通知が 1 件ではありません") };
    assert_eq!(lost_text(ranges), ["05T09:00:00.000〜05T09:00:20.000"]);
}

fn lost_text(ranges: &[(DateTime<Utc>, DateTime<Utc>)]) -> Vec<String> {
    ranges.iter().map(|(from, to)| format!("{}〜{}", jst_text(*from), jst_text(*to))).collect()
}

/// 離れた時間帯の記録が一度に無くなったら、間の時間を含めずに、分けて通知する
#[test]
fn separate_lost_recordings_are_not_joined() {
    let pc = FakePc::new("2026-01-05T09:00:00", 1);
    let mut s = pc.boot();
    pc.world().receiver_down = true;
    pc.run(&mut s, 20 * SEC);
    s.pause();
    pc.pass(60 * MIN);
    s.resume();
    pc.run(&mut s, 20 * SEC);
    s.pause();
    pc.world().contents.clear();
    pc.run(&mut s, 11 * SEC);
    let notices = pc.world().notices.clone();
    let [RecordingNotice::RecordingLost { ranges }] = &notices[..] else { panic!("通知が 1 件ではありません：{notices:?}") };
    assert_eq!(
        lost_text(ranges),
        ["05T09:00:00.000〜05T09:00:20.000", "05T10:00:20.000〜05T10:00:40.000"]
    );
}

/// 音の機器を調べられないときは、機器が無いとはみなさない
#[test]
fn unknown_audio_device_keeps_recording_and_is_shown() {
    let pc = FakePc::new("2026-01-05T09:00:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 5 * SEC);
    {
        let mut w = pc.world();
        w.devices.speaker = None;
        w.devices.speaker_error = Some("音のサービスが停止しています".into());
    }
    pc.run(&mut s, 5 * SEC);
    assert_eq!((s.state().active, s.state().indicator()), (3, Indicator::Recording));
    pc.world().broken.insert("SPK".into()); // 録音も読めなくなった
    pc.run(&mut s, 5 * SEC);
    assert_eq!((s.state().failing, s.state().active), (vec!["PC の音".to_string()], 2));
    assert!(!pc.world().notices.contains(&RecordingNotice::MicrophoneMissing));
}

#[test]
fn nothing_to_record_is_shown_as_stopped() {
    let pc = FakePc::new("2026-01-05T09:00:00", 0);
    pc.world().devices = Default::default();
    let s = pc.boot();
    assert_eq!(s.state().indicator(), Indicator::Stopped);
    assert!(!s.state().explanations().is_empty());
}

/// 使っていたマイクを抜いて読み取りに失敗しても、既定の機器が変わったら待たずに移る（AC-0001-23）
#[test]
fn failing_microphone_moves_to_the_new_device_at_once() {
    let pc = FakePc::new("2026-01-05T09:00:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 5 * SEC);
    pc.world().broken.insert("MIC".into());
    pc.run(&mut s, 500);
    assert_eq!(s.state().failing, ["マイクの音"]);
    pc.world().devices.microphone = Some("MIC2".into());
    s.tick();
    assert_eq!((s.state().failing.len(), s.state().active), (0, 3));
}

/// スリープの通知が来なくても、眠っていた間を記録に含めない（AC-0001-14）
#[test]
fn ac_0001_42_sleep_without_a_notice_is_not_recorded() {
    for (sleep, resumed) in [(90 * SEC, ["05T09:03:30.000", "05T09:03:40.000"]), (30 * MIN, ["05T09:32:00.000", "05T09:32:10.000"])] {
        sleeps_without_a_notice(sleep, &resumed.join("〜"));
    }
}

fn sleeps_without_a_notice(sleep: i64, resumed: &str) {
    let pc = FakePc::new("2026-01-05T09:01:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, MIN);
    s.tick();
    pc.pass(sleep);
    pc.run(&mut s, 10 * SEC);
    s.pause();
    for kind in [ScreenVideo, SystemAudio] {
        let got = spans(&pc.received(kind));
        println!("実際: {kind:?}={got:?}");
        assert_eq!(got, ["05T09:01:00.000〜05T09:02:00.000", resumed]);
    }
}

#[test]
fn pause_is_saved_again_until_it_succeeds() {
    let pc = FakePc::new("2026-01-05T09:00:00", 1);
    let mut s = pc.boot();
    pc.world().pause_is_unsaved = true;
    s.pause();
    pc.run(&mut s, 5 * SEC);
    assert!(!pc.world().paused);
    pc.world().pause_is_unsaved = false;
    pc.run(&mut s, 6 * SEC);
    assert!(pc.world().paused);
}

/// ほかのアプリが開いていて調べられない書きかけのファイルは、破棄せず、調べられるまでやり直す
#[test]
fn ac_0001_43_held_file_is_recovered_later() {
    let pc = FakePc::new("2026-01-05T09:00:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 30 * SEC);
    drop(s);
    pc.world().held = true;
    pc.world().paused = true;
    let mut s = pc.boot();
    let left = s.not_handed_over();
    println!("実際: 残り={left:?}、準備の完了={}", s.is_prepared());
    assert_eq!((left.videos, left.audios, s.is_prepared()), (1, 2, false));
    pc.world().held = false;
    pc.run(&mut s, 11 * SEC);
    assert!(s.is_prepared());
    assert_eq!(spans(&pc.received(ScreenVideo)), ["05T09:00:00.000〜05T09:00:30.000"]);
}

/// 開けるのに読めない・書けないことが続くときも、3 回続けて失敗したら通知する（AC-0001-25）
#[test]
fn ac_0001_44_failing_right_after_opening_is_noticed() {
    for (name, break_it) in [
        ("読めない", (|w| w.unreadable.extend(["MIC".into()])) as fn(&mut World)),
        ("書けない", |w| w.unwritable = true),
    ] {
        let pc = FakePc::new("2026-01-05T09:01:00", 1);
        pc.world().devices.speaker = None;
        let mut s = pc.boot();
        break_it(&mut pc.world());
        pc.run(&mut s, 25 * SEC);
        assert_eq!(pc.world().notices, [], "{name}");
        pc.run(&mut s, 60 * SEC);
        println!("実際: {name}：通知={:?}、アイコン={:?}", pc.world().notices, s.state().indicator());
        assert_eq!(pc.world().notices, [RecordingNotice::CaptureFailing { name: "マイクの音".into() }]);
        assert_eq!(s.state().indicator(), Indicator::PartiallyRecording);
    }
}

/// モニターを調べられないときは、外されたとはみなさない。どれも分からなければ、記録できないと示す
#[test]
fn unknown_monitors_keep_recording_and_are_shown() {
    let pc = FakePc::new("2026-01-05T09:00:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 5 * SEC);
    {
        let mut w = pc.world();
        w.devices.monitors.clear();
        w.devices.monitors_error = Some("調べられません".into());
    }
    pc.run(&mut s, 5 * SEC);
    assert_eq!((s.state().active, pc.received(ScreenVideo).len()), (3, 0));
    s.end_session();
    let s = pc.boot();
    assert_eq!((s.state().failing, s.state().active), (vec!["画面".to_string()], 2));
}

/// 大きさが同じでも、接続での名前が変わったモニターは開き直す
#[test]
fn renamed_monitor_is_reopened() {
    let pc = FakePc::new("2026-01-05T09:00:00", 1);
    let mut s = pc.boot();
    pc.run(&mut s, 5 * SEC);
    pc.world().devices.monitors[0].name = "別の名前".into();
    s.tick();
    let numbers: Vec<_> = pc.writing().iter().filter_map(|f| f.monitor_number()).collect();
    assert_eq!((spans(&pc.received(ScreenVideo)), numbers), (vec!["05T09:00:00.000〜05T09:00:05.000".into()], vec![1]));
}

/// 区切りの直後に始めた記録は、その区切りでは閉じない
#[test]
fn recording_started_right_after_a_cut_is_kept() {
    let pc = FakePc::new("2026-01-05T09:09:50", 1);
    pc.world().devices.microphone = None;
    let mut s = pc.boot();
    pc.run(&mut s, 10 * SEC + 100);
    pc.world().devices.microphone = Some("MIC".into());
    pc.run(&mut s, 5 * SEC);
    s.pause();
    let got = spans(&pc.received(MicrophoneAudio));
    println!("実際: マイク={got:?}");
    assert_eq!(got, ["05T09:10:00.100〜05T09:10:05.100"]);
}
