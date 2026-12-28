//! Windows の機能を使う部分。Windows でだけ動く（CI と実機で実行する）。
#![cfg(windows)]

use std::path::Path;
use std::sync::Arc;

use kenbun::delivery::infrastructure::key_file::Protection;
use kenbun::delivery::infrastructure::windows_protection::UserProtection;
use kenbun::gathering::domain::ports::{CopyFailure, FileSystem};
use kenbun::gathering::domain::watched_folder::AccessProblem;
use kenbun::gathering::infrastructure::folder_disk::{FolderDisk, access_problem};
use kenbun::recording::domain::ports::{CaptureDevices, Frame, FrameUpdate, MediaFormat};
use kenbun::recording::infrastructure::fragmented_mp4::cut_unfinished_part;
use kenbun::recording::infrastructure::media_foundation::MediaFoundationEncoder;
use kenbun::recording::infrastructure::segment_disk::MediaEncoder;
use kenbun::recording::infrastructure::windows_devices::WindowsDevices;
use kenbun::retrospect::domain::carried_values::{RecordedSegment, SegmentKind};
use kenbun::retrospect::domain::ports::{AudioPlayer, PictureDecoder, SoundState};
use kenbun::retrospect::infrastructure::windows_playback::{AudioReader, WindowsAudioPlayer, WindowsPictureDecoder};
use kenbun::upkeep::infrastructure::registration::UserRegistry;
use kenbun::upkeep::infrastructure::windows_registry::CurrentUser;

const SIZE: (u32, u32) = (640, 360);

/// 1 秒ごとに明るくなる、`seconds` 秒の録画
fn write_video(path: &Path, seconds: u32) {
    let format = MediaFormat::Video { width: SIZE.0, height: SIZE.1 };
    let mut writer = MediaFoundationEncoder.open(path, format).unwrap();
    for second in 0..seconds {
        let pixels = Arc::new(vec![(second * 10) as u8; (SIZE.0 * SIZE.1 * 4) as usize]);
        writer.write_frame(&Frame { width: SIZE.0, height: SIZE.1, pixels }).unwrap();
    }
    writer.finish(i64::from(seconds) * 1_000).unwrap();
}

fn brightness(path: &Path, offset_ms: i64) -> u8 {
    let picture = WindowsPictureDecoder::default().decode(path, offset_ms).expect("画像を取り出せる");
    assert_eq!((picture.width, picture.height), (SIZE.0 as usize, SIZE.1 as usize));
    picture.rgba[(picture.width * picture.height / 2 + picture.width / 2) * 4]
}

#[test]
fn video_can_be_read_back() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("video.mp4");
    write_video(&path, 20);
    for second in [0, 7, 19] {
        let actual = brightness(&path, second * 1_000 + 500);
        println!("実際: {second} 秒の明るさ={actual}");
        assert!(actual.abs_diff(second as u8 * 10) <= 6);
    }
    let length = cut_unfinished_part(&path).unwrap();
    println!("実際: 長さ={length}");
    assert!((19_000..=21_000).contains(&length));
}

/// 電源が切れて途中までしか書けていないファイルも、書き終えた断片までは再生できる。
#[test]
fn half_written_video_can_be_recovered() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("video.mp4");
    write_video(&path, 30);
    let content = std::fs::read(&path).unwrap();
    std::fs::write(&path, &content[..content.len() * 2 / 3]).unwrap();
    let length = cut_unfinished_part(&path).unwrap();
    println!("実際: 復旧した長さ={length}");
    assert!((5_000..30_000).contains(&length));
    assert!(brightness(&path, 2_500).abs_diff(20) <= 6);
}

#[test]
fn audio_can_be_written() {
    let folder = tempfile::tempdir().unwrap();
    for channels in [1_u16, 2] {
        let path = folder.path().join(format!("audio-{channels}.mp4"));
        let mut writer = MediaFoundationEncoder.open(&path, MediaFormat::Audio { channels }).unwrap();
        for _ in 0..12 {
            let second: Vec<i16> = (0..48_000 * i32::from(channels)).map(|i| (i % 200 * 100 - 10_000) as i16).collect();
            writer.write_audio(&second).unwrap();
        }
        writer.finish(12_000).unwrap();
        let length = cut_unfinished_part(&path).unwrap();
        println!("実際: {channels} チャンネルの長さ={length}");
        assert!((11_500..=12_500).contains(&length));
    }
}

#[test]
fn key_is_encrypted_for_the_user() {
    let key = b"kbn_test_key_0123456789";
    let protected = UserProtection.protect(key).unwrap();
    assert!(!protected.windows(key.len()).any(|part| part == key), "平文が残っています");
    assert_eq!(UserProtection.unprotect(&protected).unwrap(), key);
    let mut broken = protected;
    *broken.last_mut().unwrap() ^= 0xFF;
    assert!(UserProtection.unprotect(&broken).is_err());
}

#[test]
fn registry_values_can_be_set_and_deleted() {
    let key = r"Software\KenbunTest";
    CurrentUser.set(key, "名前", "値").unwrap();
    CurrentUser.delete_value(key, "名前").unwrap();
    // もう無いものを消しても、エラーにしない
    CurrentUser.delete_value(key, "名前").unwrap();
    CurrentUser.delete_key(key).unwrap();
    CurrentUser.delete_key(key).unwrap();
}

#[test]
fn screens_can_be_captured() {
    let list = WindowsDevices.list();
    println!("実際: モニター={:?}、スピーカー={}、マイク={}", list.monitors, list.speaker.is_some(), list.microphone.is_some());
    assert!(!list.monitors.is_empty() && list.monitors_error.is_none(), "{:?}", list.monitors_error);
    for monitor in &list.monitors {
        let mut screen = WindowsDevices.open_screen(monitor).unwrap();
        let FrameUpdate::New(frame) = screen.grab().unwrap() else { panic!("最初の画像がありません") };
        assert_eq!((frame.width, frame.height), (monitor.width, monitor.height));
        assert_eq!(frame.pixels.len(), (monitor.width * monitor.height * 4) as usize);
    }
}

/// 左が暗く、右が明るい画像。幅と高さが 16 の倍数でないモニターでも、斜めに崩れない
#[test]
fn odd_sized_video_is_not_skewed() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("video.mp4");
    let (width, height) = (1_366_u32, 768_u32);
    let mut writer = MediaFoundationEncoder.open(&path, MediaFormat::Video { width, height }).unwrap();
    let line = (0..width).flat_map(|x| [if x < width / 2 { 40 } else { 200 }; 4]);
    let pixels: Arc<Vec<u8>> = Arc::new(line.collect::<Vec<u8>>().repeat(height as usize));
    for _ in 0..3 {
        writer.write_frame(&Frame { width, height, pixels: pixels.clone() }).unwrap();
    }
    writer.finish(3_000).unwrap();
    let picture = WindowsPictureDecoder::default().decode(&path, 1_500).expect("画像を取り出せる");
    println!("実際: 大きさ={}x{}", picture.width, picture.height);
    assert_eq!((picture.width, picture.height), (width as usize, height as usize));
    for y in [2, 383, 765] {
        for (x, expected) in [(5, 40_u8), (640, 40), (726, 200), (1_360, 200)] {
            let actual = picture.rgba[(y * picture.width + x) * 4];
            assert!(actual.abs_diff(expected) <= 12, "({x}, {y}) の明るさ={actual}");
        }
    }
}

/// 録音の途中へ移っても、その位置の音から始まる（INV-0408-SYNC）
#[test]
fn audio_can_be_read_from_the_middle() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("audio.mp4");
    let mut writer = MediaFoundationEncoder.open(&path, MediaFormat::Audio { channels: 2 }).unwrap();
    for second in 0..12 {
        // 1 秒ごとに大きくなる、1 kHz の音
        let volume = f64::from(second + 1) * 2_000.0;
        let samples = (0..96_000).map(|i| ((f64::from(i / 2) / 48.0 * std::f64::consts::TAU).sin() * volume) as i16);
        writer.write_audio(&samples.collect::<Vec<_>>()).unwrap();
    }
    writer.finish(12_000).unwrap();
    for offset_ms in [0_i64, 4_600, 7_300] {
        let mut reader = AudioReader::open(&path).unwrap();
        reader.seek(offset_ms);
        let mut bytes = Vec::new();
        while let Some(part) = reader.read().unwrap() {
            bytes.extend(part);
        }
        let samples: Vec<i16> = bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect();
        let length_ms = samples.len() as i64 / 96;
        // 次の秒に変わる時点の前後で、音の大きさを調べる
        let next = (offset_ms / 1_000 + 1) * 1_000 - offset_ms;
        let loudest = |from: i64| {
            let part = &samples[(from * 96) as usize..((from + 100) * 96) as usize];
            i32::from(part.iter().map(|s| s.unsigned_abs()).max().unwrap())
        };
        let (before, after) = (loudest(next - 200), loudest(next + 100));
        println!("実際: {offset_ms} ミリ秒から：長さ={length_ms}、大きさ={before} → {after}");
        assert!((length_ms - (12_000 - offset_ms)).abs() <= 150);
        let volume = (offset_ms / 1_000 + 1) as i32 * 2_000;
        assert!((before - volume).abs() < 800 && (after - volume - 2_000).abs() < 800);
    }
}

/// 書いている途中のファイルも読める。異常終了した後に復旧できるだけの内容が、すでに書かれている
#[test]
fn file_being_written_can_be_read_and_recovered() {
    let folder = tempfile::tempdir().unwrap();
    let formats = [MediaFormat::Audio { channels: 1 }, MediaFormat::Video { width: SIZE.0, height: SIZE.1 }];
    for (index, format) in formats.into_iter().enumerate() {
        let path = folder.path().join(format!("{index}.mp4"));
        let mut writer = MediaFoundationEncoder.open(&path, format).unwrap();
        let pixels = Arc::new(vec![100; (SIZE.0 * SIZE.1 * 4) as usize]);
        for _ in 0..60 {
            match format {
                MediaFormat::Audio { .. } => writer.write_audio(&[1_000; 48_000]).unwrap(),
                MediaFormat::Video { width, height } => {
                    writer.write_frame(&Frame { width, height, pixels: pixels.clone() }).unwrap();
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
        let copy = folder.path().join(format!("{index}-copy.mp4"));
        std::fs::write(&copy, std::fs::read(&path).unwrap()).unwrap();
        let length = cut_unfinished_part(&copy).unwrap();
        println!("実際: {format:?} の 60 秒を書いている途中で、復旧できる長さ={length}");
        // 失うのは、最後の 10 秒まで。区切りの細かいずれだけを許す
        assert!(length >= 49_900);
        writer.finish(60_000).unwrap();
    }
}

/// スピーカーやマイクのある PC でだけ、音を取り込めることを確かめる
#[test]
fn sound_can_be_captured() {
    let list = WindowsDevices.list();
    println!("実際: スピーカー={:?}（{:?}）、マイク={:?}（{:?}）", list.speaker, list.speaker_error, list.microphone, list.microphone_error);
    // 無い機器は、開けたことにしない
    assert!(WindowsDevices.open_speaker("無い機器").is_err() && WindowsDevices.open_microphone("無い機器").is_err());
    if let Some(id) = &list.speaker {
        let mut capture = WindowsDevices.open_speaker(id).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(capture.channels(), 2);
        capture.read().unwrap();
    }
    if let Some(id) = &list.microphone {
        let mut capture = WindowsDevices.open_microphone(id).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let samples: usize = capture.read().unwrap().iter().map(|c| c.samples.len()).sum();
        println!("実際: マイクのサンプル={samples}");
        assert!(samples > 0);
    }
}

#[test]
fn locked_and_long_named_files() {
    use std::os::windows::fs::OpenOptionsExt;
    let folder = tempfile::tempdir().unwrap();
    let disk = FolderDisk::new(&folder.path().join("copies")).unwrap();
    // 260 文字を超えるパス
    let deep = (0..6).fold(folder.path().join("work"), |path, _| path.join("長い名前のフォルダー".repeat(5)));
    std::fs::create_dir_all(&deep).unwrap();
    let file = deep.join("資料.txt");
    std::fs::write(&file, "content").unwrap();
    let work = folder.path().join("work").display().to_string();
    let listing = disk.list(&work).unwrap();
    println!("実際: パスの長さ={}、見つけた数={}", listing.files[0].path.encode_utf16().count(), listing.files.len());
    assert!(listing.files[0].path.encode_utf16().count() > 260 && listing.unreadable.is_empty());
    let (copy, _) = disk.copy(&listing.files[0].path).unwrap();
    assert_eq!(std::fs::read(copy).unwrap(), b"content");

    // ほかのアプリが、誰にも読ませない形で開いている
    let held = std::fs::File::options().read(true).write(true).share_mode(0).open(&file).unwrap();
    let locked = disk.copy(&listing.files[0].path);
    println!("実際: 開かれている間のコピー={locked:?}、残ったコピー={}", disk.copies().len());
    assert!(matches!(locked, Err(CopyFailure::CannotOpen(_))));
    assert_eq!(disk.copies().len(), 1);
    drop(held);
    assert!(disk.copy(&listing.files[0].path).is_ok());

    // ドライブ直下は開ける。無いドライブは「見つからない」ではなく「接続できない」
    assert_eq!(access_problem(r"C:\"), None);
    if access_problem(r"Q:\").is_some() {
        assert_eq!(disk.list(r"Q:\work"), Err(AccessProblem::Disconnected));
    }
}

/// 管理者の権限を求めず、モニターごとの拡大率に対応することが、実行ファイルに入っている
#[test]
fn manifest_is_embedded() {
    let program = std::fs::read(env!("CARGO_BIN_EXE_kenbun")).unwrap();
    let has = |text: &str| program.windows(text.len()).any(|part| part == text.as_bytes());
    println!("実際: asInvoker={}、PerMonitorV2={}", has("asInvoker"), has("PerMonitorV2"));
    assert!(has("asInvoker") && has("PerMonitorV2"));
}

/// 録音を、スピーカーから途中の位置で鳴らす。スピーカーの無い PC では、鳴らせないと答える
#[test]
fn sound_is_played_from_the_middle() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("audio.mp4");
    let mut writer = MediaFoundationEncoder.open(&path, MediaFormat::Audio { channels: 2 }).unwrap();
    for _ in 0..5 {
        writer.write_audio(&vec![0; 96_000]).unwrap();
    }
    writer.finish(5_000).unwrap();
    let started_at = chrono::Utc::now();
    let segment = RecordedSegment {
        path,
        segment_id: "s".into(),
        kind: SegmentKind::SystemAudio,
        monitor_number: None,
        started_at,
        ended_at: started_at + chrono::Duration::seconds(5),
    };
    let mut player = WindowsAudioPlayer::default();
    let wait = |player: &WindowsAudioPlayer, done: &dyn Fn(SoundState) -> bool| {
        let started = std::time::Instant::now();
        while !done(player.state(SegmentKind::SystemAudio)) && started.elapsed().as_secs() < 10 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        player.state(SegmentKind::SystemAudio)
    };
    player.prepare(&segment);
    let ready = wait(&player, &|s| s != SoundState::Preparing);
    let has_speaker = WindowsDevices.list().speaker.is_some();
    println!("実際: スピーカー={has_speaker}、準備の結果={ready:?}");
    if !has_speaker {
        assert_eq!(ready, SoundState::Failed);
        return;
    }
    assert_eq!(ready, SoundState::Ready);
    player.play(SegmentKind::SystemAudio, 3_000);
    let playing = wait(&player, &|s| matches!(s, SoundState::Playing(at) if at >= 3_500) || s == SoundState::Failed);
    let end = wait(&player, &|s| matches!(s, SoundState::Finished | SoundState::Failed));
    println!("実際: 途中の状態={playing:?}、終わりの状態={end:?}");
    assert!(matches!(playing, SoundState::Playing(at) if (3_500..5_100).contains(&at)));
    assert_eq!(end, SoundState::Finished);
}
