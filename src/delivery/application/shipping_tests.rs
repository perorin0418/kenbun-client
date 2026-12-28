use chrono::Duration;

use super::fake_world::{Fake, GB, answered, at};
use super::shipping_service::{DeleteError, LinkState, ShippingService};
use crate::delivery::domain::ports::{DeliveryNotice, ServerFailure, UploadSubject};
use crate::delivery::domain::recording_shipment::ShipmentState;
use crate::recording::domain::recorded_segment::SegmentKind::{MicrophoneAudio, ScreenVideo, SystemAudio};

const HOUR: i64 = 3_600_000;

fn ids(service: &ShippingService) -> Vec<String> {
    service.recordings().iter().map(|r| r.segment_id().to_string()).collect()
}

fn state(service: &ShippingService, id: &str) -> ShipmentState {
    service.recordings().iter().find(|r| r.segment_id() == id).unwrap().state()
}

/// 送信済みの録画を 1 件用意する
fn sent(fake: &Fake, service: &mut ShippingService, id: &str, start: &str) {
    service.accept_recording(&fake.video(id, start)).unwrap();
    fake.pump(service);
    assert_eq!(state(service, id), ShipmentState::Sent);
}

/// 送信できない録画を 1 件用意する
fn rejected(fake: &Fake, service: &mut ShippingService, id: &str) {
    fake.world().failures.entry("start").or_default().push_back(answered(400, "invalid_request"));
    service.accept_recording(&fake.video(id, "2026-01-05T09:00:00.000+09:00")).unwrap();
    fake.pump(service);
    assert_eq!(state(service, id), ShipmentState::Rejected);
}

#[test]
fn ac_0002_01_server_receives_same_content() {
    let fake = Fake::new();
    let mut s = fake.open();
    let segments = [
        fake.segment("v", ScreenVideo, "2026-01-05T09:03:20.123+09:00", 6, 300),
        fake.segment("s", SystemAudio, "2026-01-05T09:03:20.123+09:00", 6, 200),
        fake.segment("m", MicrophoneAudio, "2026-01-05T09:03:20.456+09:00", 6, 100),
    ];
    for segment in &segments {
        s.accept_recording(segment).unwrap();
    }
    fake.pump(&mut s);
    let received = fake.world().received.clone();
    println!("実際: 受け取った数={}", received.len());
    assert_eq!(received.len(), 3);
    for segment in &segments {
        let content = format!("{} の内容", segment.segment_id);
        let got = received.iter().find(|r| r.content == content).unwrap();
        println!("実際: {}={:?}", segment.segment_id, got.request.subject);
        assert_eq!(
            got.request.subject,
            UploadSubject::Recording {
                kind: segment.kind,
                started_at: segment.started_at,
                ended_at: segment.ended_at,
                monitor_number: segment.monitor_number,
            }
        );
        assert_eq!(got.request.sha256, format!("sha256({content})"));
    }
}

#[test]
fn ac_0002_02_not_confirmed_is_not_sent() {
    let fake = Fake::new();
    let mut s = fake.open();
    fake.world().failures.entry("complete").or_default().push_back(answered(409, "content_missing"));
    s.accept_recording(&fake.video("v", "2026-01-05T09:00:00+09:00")).unwrap();
    fake.pump(&mut s);
    let before = state(&s, "v");
    fake.pump_for(&mut s, 10_000);
    let calls: Vec<_> = fake.world().calls.iter().map(|c| c.0).collect();
    println!("実際: 答えの後の状態={before:?}、呼び出し={calls:?}、最後の状態={:?}", state(&s, "v"));
    assert_eq!(before, ShipmentState::Waiting);
    assert_eq!(calls, ["start", "put", "complete", "start", "put", "complete"]);
    assert_eq!(state(&s, "v"), ShipmentState::Sent);
}

#[test]
fn ac_0002_03_duplicate_segment() {
    let fake = Fake::new();
    let mut s = fake.open();
    let segment = fake.video("v", "2026-01-05T09:00:00+09:00");
    s.accept_recording(&segment).unwrap();
    s.accept_recording(&segment).unwrap();
    fake.pump(&mut s);
    s.accept_recording(&segment).unwrap();
    fake.pump(&mut s);
    println!("実際: 受け取った数={}", fake.world().received.len());
    assert_eq!(fake.world().received.len(), 1);
}

#[test]
fn ac_0002_04_restart_uses_same_upload_id() {
    let fake = Fake::new();
    let mut s = fake.open();
    s.accept_recording(&fake.video("v", "2026-01-05T09:00:00+09:00")).unwrap();
    let job = s.next_jobs().remove(0);
    let _ = job.run(&fake, &fake); // サーバーは受け取ったが、結果を保存する前に終了した
    drop(s);
    let mut s = fake.open();
    fake.pump(&mut s);
    let starts: Vec<_> = fake.starts().into_iter().map(|(id, _)| id).collect();
    println!("実際: upload_id={starts:?}、受け取った数={}", fake.world().received.len());
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[0], starts[1]);
    assert_eq!((fake.world().received.len(), state(&s, "v")), (1, ShipmentState::Sent));
}

#[test]
fn ac_0002_05_backoff_doubles() {
    let fake = Fake::new();
    let mut s = fake.open();
    fake.world().always.insert("start", answered(500, "server_error"));
    s.accept_recording(&fake.video("v", "2026-01-05T09:00:00+09:00")).unwrap();
    fake.pump_for(&mut s, HOUR);
    let times: Vec<i64> = fake.starts().iter().map(|(_, t)| *t).collect();
    let gaps: Vec<i64> = times.windows(2).map(|w| (w[1] - w[0]) / 1_000).collect();
    println!("実際: 待ち時間（秒）={gaps:?}");
    assert_eq!(gaps[..8], [10, 20, 40, 80, 160, 320, 600, 600]);
    assert_eq!(state(&s, "v"), ShipmentState::Waiting);
}

#[test]
fn ac_0002_06_retry_after() {
    let fake = Fake::new();
    let mut s = fake.open();
    fake.world().failures.entry("start").or_default().push_back(ServerFailure::Answered {
        status: 429,
        code: Some("too_many_requests".into()),
        message: String::new(),
        retry_after_seconds: Some(30),
    });
    s.accept_recording(&fake.video("v", "2026-01-05T09:00:00+09:00")).unwrap();
    fake.pump_for(&mut s, 60_000);
    let times: Vec<i64> = fake.starts().iter().map(|(_, t)| *t).collect();
    println!("実際: 送った時点（ms）={times:?}");
    assert_eq!(times, [0, 30_000]);
}

#[test]
fn ac_0002_07_conflict_uses_new_id() {
    let fake = Fake::new();
    let mut s = fake.open();
    fake.world().failures.entry("start").or_default().push_back(answered(409, "upload_conflict"));
    s.accept_recording(&fake.video("v", "2026-01-05T09:00:00+09:00")).unwrap();
    fake.pump(&mut s);
    let starts = fake.starts();
    println!("実際: upload_id={starts:?}、受け取った数={}", fake.world().received.len());
    assert_ne!(starts[0].0, starts[1].0);
    assert_eq!(fake.world().received.len(), 1);
}

#[test]
fn ac_0002_08_unsent_is_kept() {
    let fake = Fake::new();
    let mut s = fake.open();
    fake.world().offline = true;
    s.accept_recording(&fake.video("old", "2025-12-26T09:00:00+09:00")).unwrap();
    s.server_time_seen(at("2026-01-05T10:00:00+09:00"));
    s.clean_up();
    println!("実際: 残っている録画={:?}", ids(&s));
    assert_eq!(ids(&s), ["old"]);
    assert_eq!(fake.world().contents.len(), 1);
}

#[test]
fn ac_0002_09_oldest_first() {
    let fake = Fake::new();
    let mut s = fake.open();
    fake.world().offline = true;
    for (id, start) in [("c", "09:20"), ("a", "09:00"), ("b", "09:10")] {
        s.accept_recording(&fake.video(id, &format!("2026-01-05T{start}:00+09:00"))).unwrap();
    }
    fake.pump(&mut s);
    fake.world().offline = false;
    fake.pump_for(&mut s, 30_000);
    let order: Vec<_> = fake.world().received.iter().map(|r| r.content.clone()).collect();
    println!("実際: 受け取った順={order:?}");
    assert_eq!(order, ["a の内容", "b の内容", "c の内容"]);
}

#[test]
fn ac_0002_10_skips_waiting_one() {
    let fake = Fake::new();
    let mut s = fake.open();
    fake.world().failures.entry("start").or_default().push_back(answered(500, "server_error"));
    s.accept_recording(&fake.video("a", "2026-01-05T09:00:00+09:00")).unwrap();
    fake.pump(&mut s);
    s.accept_recording(&fake.video("b", "2026-01-05T09:10:00+09:00")).unwrap();
    fake.pump(&mut s);
    println!("実際: a={:?}、b={:?}", state(&s, "a"), state(&s, "b"));
    assert_eq!((state(&s, "a"), state(&s, "b")), (ShipmentState::Waiting, ShipmentState::Sent));
}

#[test]
fn ac_0002_11_rejected_is_listed() {
    let fake = Fake::new();
    let mut s = fake.open();
    rejected(&fake, &mut s, "v");
    let (status, notices) = (s.status(), fake.world().notices.clone());
    let item = &status.rejected[0];
    println!(
        "実際: 通知={notices:?}、一覧=日時 {}・種類 {:?}・理由 {}",
        item.shipment.started_at(), item.shipment.kind(), item.reason
    );
    assert!(matches!(notices[..], [DeliveryNotice::RecordingRejected { .. }]));
    assert_eq!(item.shipment.started_at(), at("2026-01-05T09:00:00+09:00"));
    assert_eq!(item.shipment.kind(), ScreenVideo);
    assert!(item.reason.contains("400"));
}

#[test]
fn ac_0002_12_three_content_failures() {
    let fake = Fake::new();
    let mut s = fake.open();
    {
        let mut w = fake.world();
        w.failures.entry("complete").or_default().push_back(answered(409, "content_mismatch"));
    }
    s.accept_recording(&fake.video("v", "2026-01-05T09:00:00+09:00")).unwrap();
    fake.pump(&mut s);
    let first = state(&s, "v");
    fake.world().failures.entry("put").or_default().extend([
        answered(408, ""),
        answered(429, ""),
        answered(403, ""),
        answered(400, ""),
    ]);
    fake.pump_for(&mut s, 70_000);
    let third = state(&s, "v");
    fake.pump_for(&mut s, HOUR);
    let starts = fake.starts().len();
    println!("実際: 1 回目={first:?}、70 秒後={third:?}、1 時間後の一覧={}、始めた回数={starts}", s.status().rejected.len());
    assert_eq!((first, third), (ShipmentState::Waiting, ShipmentState::Waiting));
    assert_eq!((s.status().rejected.len(), starts), (1, 5));
}

#[test]
fn ac_0002_13_expired_url_is_not_counted() {
    let fake = Fake::new();
    let mut s = fake.open();
    {
        let mut w = fake.world();
        w.url_valid_ms = HOUR;
        w.put_takes_ms = HOUR + 1;
        w.failures.entry("put").or_default().extend(vec![answered(403, ""); 4]);
    }
    s.accept_recording(&fake.video("v", "2026-01-05T09:00:00+09:00")).unwrap();
    for _ in 0..4 {
        let jobs = s.next_jobs();
        assert_eq!(jobs.len(), 1);
        fake.run(&mut s, jobs);
        assert_eq!(state(&s, "v"), ShipmentState::Waiting);
        fake.pass(600_000);
    }
    fake.world().put_takes_ms = 0;
    fake.pump(&mut s);
    println!("実際: 始めた回数={}、状態={:?}", fake.starts().len(), state(&s, "v"));
    assert_eq!((fake.starts().len(), state(&s, "v")), (5, ShipmentState::Sent));
}

#[test]
fn ac_0002_14_resend() {
    let fake = Fake::new();
    let mut s = fake.open();
    fake.world().failures.entry("put").or_default().extend(vec![answered(403, ""); 5]);
    s.accept_recording(&fake.video("v", "2026-01-05T09:00:00+09:00")).unwrap();
    fake.pump_for(&mut s, 60_000);
    assert_eq!(state(&s, "v"), ShipmentState::Rejected);
    s.resend("v");
    let after = state(&s, "v");
    // 回数が 0 に戻っていれば、あと 2 回の失敗では「送信できない」にならない
    fake.pump_for(&mut s, 60_000);
    println!("実際: 選んだ直後={after:?}、その後={:?}", state(&s, "v"));
    assert_eq!((after, state(&s, "v")), (ShipmentState::Waiting, ShipmentState::Sent));
}

#[test]
fn ac_0002_15_discard() {
    let fake = Fake::new();
    let mut s = fake.open();
    rejected(&fake, &mut s, "v");
    let result = s.discard("v");
    let files = fake.world().contents.len();
    let listed = s.status().rejected.len();
    println!("実際: 結果={result:?}、ファイル={files}、一覧={listed}");
    assert_eq!((result, files, listed), (Ok(()), 0, 0));
    assert!(fake.open().recordings().is_empty());
}

#[test]
fn ac_0002_16_discard_while_playing() {
    let fake = Fake::new();
    let mut s = fake.open();
    rejected(&fake, &mut s, "v");
    s.lend("v").unwrap();
    let playing = s.discard("v");
    let left = fake.world().contents.len();
    s.give_back("v");
    let closed = s.discard("v");
    println!("実際: 再生中={playing:?}、残っているファイル={left}、閉じた後={closed:?}");
    assert_eq!((playing, left, closed), (Err(DeleteError::Playing), 1, Ok(())));
}

#[test]
fn ac_0002_17_18_retention_boundary() {
    // AC-0002-17-EXPIRE と AC-0002-18-WITHIN：終わりは 1 月 5 日 09:10
    for (server_now, left) in [("2026-01-12T09:09:59.999+09:00", 1), ("2026-01-12T09:09:00+09:00", 1), ("2026-01-12T09:10:00+09:00", 0)] {
        let fake = Fake::new();
        let mut s = fake.open();
        sent(&fake, &mut s, "v", "2026-01-05T09:00:00+09:00");
        s.server_time_seen(at(server_now));
        s.clean_up();
        println!("実際: サーバーの日時={server_now}、残っている数={}", s.recordings().len());
        assert_eq!((s.recordings().len(), fake.world().contents.len()), (left, left));
    }
}

#[test]
fn ac_0002_19_pc_clock_jump() {
    let fake = Fake::new();
    let mut s = fake.open();
    sent(&fake, &mut s, "v", "2026-01-05T09:00:00+09:00");
    s.server_time_seen(at("2026-01-06T09:00:00+09:00"));
    fake.world().now += Duration::days(30);
    s.clean_up();
    println!("実際: 残っている録画={:?}", ids(&s));
    assert_eq!(ids(&s), ["v"]);
}

#[test]
fn ac_0002_20_expired_while_playing() {
    let fake = Fake::new();
    let mut s = fake.open();
    sent(&fake, &mut s, "v", "2026-01-05T09:00:00+09:00");
    s.server_time_seen(at("2026-01-20T09:00:00+09:00"));
    s.lend("v").unwrap();
    s.clean_up();
    let playing = s.recordings().len();
    s.give_back("v");
    s.clean_up();
    println!("実際: 再生中={playing}、閉じた後={}", s.recordings().len());
    assert_eq!((playing, s.recordings().len()), (1, 0));
}

#[test]
fn ac_0002_21_deletes_oldest_until_enough() {
    let fake = Fake::new();
    let mut s = fake.open();
    for (id, start) in [("b", "09:10"), ("a", "09:00"), ("c", "09:20")] {
        let start = format!("2026-01-05T{start}:00+09:00");
        s.accept_recording(&fake.segment(id, ScreenVideo, &start, 10, GB)).unwrap();
    }
    fake.pump(&mut s);
    fake.world().other_used = (1_000 - 3 - 19) * GB;
    s.clean_up();
    let free = crate::delivery::domain::ports::ShipmentFiles::free_bytes(&fake) / GB;
    println!("実際: 残っている録画={:?}、空き={free} GB", ids(&s));
    assert_eq!((ids(&s), free), (vec!["b".to_string(), "c".to_string()], 20));
}

#[test]
fn ac_0002_22_unsent_is_not_deleted_for_space() {
    let fake = Fake::new();
    let mut s = fake.open();
    fake.world().offline = true;
    s.accept_recording(&fake.segment("v", ScreenVideo, "2026-01-05T09:00:00+09:00", 10, GB)).unwrap();
    fake.world().other_used = (1_000 - 1 - 19) * GB;
    s.clean_up();
    println!("実際: 残っている録画={:?}", ids(&s));
    assert_eq!(ids(&s), ["v"]);
}

#[test]
fn ac_0002_23_low_space_notice_once() {
    let fake = Fake::new();
    let mut s = fake.open();
    s.clean_up();
    for _ in 0..5 {
        fake.world().other_used = 981 * GB;
        s.clean_up();
        fake.pass(60_000);
        fake.world().other_used = 0;
        s.clean_up();
        fake.pass(60_000);
    }
    println!("実際: 通知={:?}", fake.world().notices);
    assert_eq!(fake.world().notices, [DeliveryNotice::LowSpace]);
}

/// 開始から 15 分を過ぎた区切り 2 件と、過ぎていない 1 件（今は 10:00）
fn three_unsent(fake: &Fake, s: &mut ShippingService) {
    for (id, start) in [("a", "09:30"), ("b", "09:44"), ("c", "09:50")] {
        s.accept_recording(&fake.video(id, &format!("2026-01-05T{start}:00+09:00"))).unwrap();
    }
}

#[test]
fn ac_0002_24_delay_is_shown() {
    let fake = Fake::new();
    let mut s = fake.open();
    fake.world().always.insert("start", answered(500, "server_error"));
    three_unsent(&fake, &mut s);
    fake.pump(&mut s);
    let status = s.status();
    println!("実際: 接続={:?}、遅れ={} 件", status.link, status.delayed);
    assert_eq!((status.link, status.delayed), (LinkState::Online, 2));
}

#[test]
fn ac_0002_25_offline_is_not_delay() {
    let fake = Fake::new();
    let mut s = fake.open();
    fake.world().offline = true;
    three_unsent(&fake, &mut s);
    fake.pump(&mut s);
    let status = s.status();
    println!("実際: 接続={:?}、遅れ={}、送信待ち={}", status.link, status.delayed, status.waiting_recordings);
    assert_eq!((status.link, status.delayed, status.waiting_recordings), (LinkState::Offline, 0, 3));
}

#[test]
fn ac_0002_26_key_rejected_is_not_delay() {
    let fake = Fake::new();
    let mut s = fake.open();
    fake.world().always.insert("start", answered(401, "invalid_key"));
    three_unsent(&fake, &mut s);
    fake.pump(&mut s);
    let status = s.status();
    println!("実際: 接続={:?}、遅れ={}、送信待ち={}", status.link, status.delayed, status.waiting_recordings);
    assert_eq!((status.link, status.delayed, status.waiting_recordings), (LinkState::KeyRejected, 0, 3));
}

#[test]
fn ac_0002_27_rejected_is_not_delay() {
    let fake = Fake::new();
    let mut s = fake.open();
    rejected(&fake, &mut s, "v");
    let status = s.status();
    println!("実際: 遅れ={}、送信できない={}", status.delayed, status.rejected.len());
    assert_eq!((status.delayed, status.rejected.len()), (0, 1));
}

/// 長くオフラインだった後も、待ち時間の短い新しい記録が、古い記録を追い越さない
#[test]
fn oldest_goes_first_after_a_long_offline() {
    let fake = Fake::new();
    let mut s = fake.open();
    fake.world().offline = true;
    s.accept_recording(&fake.video("old", "2026-01-05T09:00:00+09:00")).unwrap();
    fake.pump_for(&mut s, HOUR);
    for (id, start) in [("new1", "2026-01-05T09:10:00+09:00"), ("new2", "2026-01-05T09:20:00+09:00")] {
        s.accept_recording(&fake.video(id, start)).unwrap();
    }
    fake.world().offline = false;
    let generation = s.generation();
    s.link_seen(generation, LinkState::Online);
    assert!(s.take_reconnected() && !s.take_reconnected());
    fake.pump(&mut s);
    let order: Vec<_> = fake.world().received.iter().map(|r| r.content.clone()).collect();
    assert_eq!(order, ["old の内容", "new1 の内容", "new2 の内容"]);
}

#[test]
fn recording_without_its_file_cannot_be_sent() {
    let fake = Fake::new();
    let mut s = fake.open();
    let segment = fake.video("v", "2026-01-05T09:00:00+09:00");
    s.accept_recording(&segment).unwrap();
    fake.world().contents.remove(&segment.path);
    fake.pump(&mut s);
    let status = s.status();
    assert_eq!((state(&s, "v"), status.link), (ShipmentState::Rejected, LinkState::Online));
    assert!(status.rejected[0].reason.contains("見つかりません"));
    assert_eq!(s.discard("v"), Ok(()));
}

#[test]
fn clean_up_goes_on_past_a_file_that_cannot_be_deleted() {
    let fake = Fake::new();
    let mut s = fake.open();
    for (id, start) in [("v1", "2026-01-05T09:00:00+09:00"), ("v2", "2026-01-05T09:10:00+09:00")] {
        sent(&fake, &mut s, id, start);
    }
    fake.world().undeletable.push("v1.mp4".into());
    fake.world().other_used = 990 * GB;
    s.clean_up();
    assert_eq!(ids(&s), ["v1"]);
}

/// 新しい内容を保存した直後に終了すると、同じ資料が 2 件残る
#[test]
fn older_content_is_dropped_at_startup() {
    let fake = Fake::new();
    let mut s = fake.open();
    for (n, day) in [(1, "05"), (2, "06")] {
        let copy = std::path::PathBuf::from(format!("copy-{n}"));
        fake.world().contents.insert(copy.clone(), (1, format!("内容 {n}")));
        let time = at(&format!("2026-01-{day}T09:00:00+09:00"));
        let file = crate::gathering::domain::collected_file::CollectedFile {
            source_path: r"C:\work\a.txt".into(),
            modified_at: time,
            observed_at: time,
            size_bytes: 1,
            copy,
        };
        let before = fake.world().documents.clone();
        s.accept_document(&file).unwrap();
        fake.world().documents.extend(before);
    }
    assert_eq!(fake.world().documents.len(), 2);
    let mut s = fake.open();
    fake.pump(&mut s);
    let received: Vec<_> = fake.world().received.iter().map(|r| r.content.clone()).collect();
    assert_eq!(received, ["内容 2"]);
    assert!(fake.world().documents.is_empty());
}

/// サーバーには接続できて、アップロード先だけに接続できないときも、待ち時間を延ばす
#[test]
fn unreachable_storage_backs_off() {
    let fake = Fake::new();
    let mut s = fake.open();
    fake.world().always.insert("put", ServerFailure::Unreachable);
    s.accept_recording(&fake.video("v", "2026-01-05T09:00:00+09:00")).unwrap();
    fake.pump_for(&mut s, 80_000);
    let times: Vec<i64> = fake.starts().iter().map(|(_, t)| *t / 1_000).collect();
    println!("実際: 送り始めた時点（秒）={times:?}、接続={:?}", s.link());
    assert_eq!((times, s.link()), (vec![0, 10, 30, 70], LinkState::Online));
}

/// 接続が戻ったらすぐに送るが、また切れたときの待ち時間は短くならない
#[test]
fn failures_are_remembered_across_reconnections() {
    let fake = Fake::new();
    let mut s = fake.open();
    fake.world().offline = true;
    s.accept_recording(&fake.video("v", "2026-01-05T09:00:00+09:00")).unwrap();
    fake.pump_for(&mut s, 35_000);
    let generation = s.generation();
    s.link_seen(generation, LinkState::Online);
    fake.pump_for(&mut s, 80_000);
    let times: Vec<i64> = fake.starts().iter().map(|(_, t)| *t / 1_000).collect();
    println!("実際: 送り始めた時点（秒）={times:?}");
    assert_eq!(times, [0, 10, 30, 35, 115]);
}

/// サーバーの時計が進みすぎていて直ったら、直った日時で「7 日間」を数える
#[test]
fn latest_server_time_is_used_even_if_it_went_back() {
    let fake = Fake::new();
    let mut s = fake.open();
    sent(&fake, &mut s, "v", "2026-01-05T09:00:00+09:00");
    s.server_time_seen(at("2027-01-05T10:00:00+09:00"));
    s.server_time_seen(at("2026-01-05T10:00:00+09:00"));
    s.clean_up();
    assert_eq!(fake.world().server_time, Some(at("2026-01-05T10:00:00+09:00")));
    assert_eq!(ids(&s), ["v"]);
}
